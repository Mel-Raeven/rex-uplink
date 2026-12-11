//! Data connections (`/api/data`), used here with `rex.data.terminal.v1`.
//!
//! Handshake, as observed on API revision 31:
//! - client → binary HELLO: `0x01` followed by the ticket's 16 raw bytes (the ticket is
//!   unpadded URL-safe base64).
//! - server → binary frame starting `0x81` on accept; anything else is a REJECT whose
//!   second byte is the reason (0x01 unknown ticket, 0x07 subprotocol mismatch, ...).
//! - server → one binary `GHOSTSNP` frame: libghostty's internal terminal snapshot. Its
//!   format is private, so we skip it and rebuild the screen from `format` with `vt`.
//! - server → raw VT output bytes from then on, as the program writes them.

use std::path::Path;

use anyhow::{Context, Result, bail};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{Bytes, Message};

use super::{control::TERMINAL_SUBPROTOCOL, socket};

const HELLO: u8 = 0x01;
const ACCEPT: u8 = 0x81;
const SNAPSHOT_MAGIC: &[u8] = b"GHOSTSNP";

#[derive(Debug)]
pub enum TermData {
    /// VT output to feed the emulator.
    Output(Bytes),
    /// The stream ended, such as when the block closed. Carries the close reason if any.
    Closed(Option<String>),
}

fn reject_reason(code: u8) -> &'static str {
    match code {
        0x01 => "unknown or already-used ticket",
        0x07 => "subprotocol mismatch",
        _ => "rejected",
    }
}

/// Open a terminal stream with a ticket from `data.connect` or `session.bootstrap`.
/// Returns once the server has accepted; output then flows on the receiver.
pub async fn open_terminal(socket_path: &Path, ticket: &str) -> Result<mpsc::UnboundedReceiver<TermData>> {
    let raw = URL_SAFE_NO_PAD
        .decode(ticket.trim_end_matches('='))
        .context("decoding data ticket")?;
    let ws = socket::websocket(socket_path, "/api/data", TERMINAL_SUBPROTOCOL).await?;
    let (mut sink, mut stream) = ws.split();

    let mut hello = Vec::with_capacity(1 + raw.len());
    hello.push(HELLO);
    hello.extend_from_slice(&raw);
    sink.send(Message::binary(hello)).await?;

    match stream.next().await {
        Some(Ok(Message::Binary(b))) if b.first() == Some(&ACCEPT) => {}
        Some(Ok(Message::Binary(b))) => {
            let code = b.get(1).copied().unwrap_or(0);
            bail!("data connection refused: {} (0x{code:02x})", reject_reason(code));
        }
        Some(Ok(Message::Close(c))) => bail!("data connection closed during handshake: {c:?}"),
        Some(Ok(other)) => bail!("unexpected handshake frame: {other:?}"),
        Some(Err(e)) => return Err(e.into()),
        None => bail!("data connection closed during handshake"),
    }

    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        // Keep the sink alive for the stream's lifetime: dropping it would close our half.
        let _sink = sink;
        let mut first = true;
        while let Some(msg) = stream.next().await {
            match msg {
                Ok(Message::Binary(b)) => {
                    if std::mem::take(&mut first) && b.starts_with(SNAPSHOT_MAGIC) {
                        continue;
                    }
                    if tx.send(TermData::Output(b)).is_err() {
                        return;
                    }
                }
                Ok(Message::Close(c)) => {
                    let _ = tx.send(TermData::Closed(c.map(|c| c.reason.to_string())));
                    return;
                }
                Ok(_) => {}
                Err(e) => {
                    let _ = tx.send(TermData::Closed(Some(e.to_string())));
                    return;
                }
            }
        }
        let _ = tx.send(TermData::Closed(None));
    });
    Ok(rx)
}
