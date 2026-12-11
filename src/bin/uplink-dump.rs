//! Headless check of the protocol layer: list sessions, print a session's layout, mirror its
//! focused terminal, optionally type into it, and print the mirrored screen.
//!
//!   uplink-dump [SESSION_ID] [--type TEXT] [--follow SECS]

use std::time::Duration;

use anyhow::Result;
use uplink::{
    rex::{Control, TermData, socket},
    term::RemoteTerminal,
};

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();

    let mut args = std::env::args().skip(1);
    let (mut session_arg, mut type_text, mut follow) = (None, None, 1.0f64);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--type" => type_text = args.next(),
            "--follow" => follow = args.next().and_then(|s| s.parse().ok()).unwrap_or(1.0),
            _ => session_arg = Some(a),
        }
    }

    let (ctl, mut events) = Control::connect(&socket::default_socket()).await?;
    println!("connected as {}", ctl.client_id);

    let attach = session_arg.clone().map(|s| vec![s]);
    let boot = ctl.bootstrap(attach.as_deref()).await?;
    println!("sessions:");
    for s in &boot.attach_all.sessions {
        println!("  {}  {}", s.session_id, s.label);
    }
    let Some(att) = boot.attached_sessions.first() else {
        println!("no session to attach to (create one with `rex new`)");
        return Ok(());
    };
    let view = &att.view;
    let sid = att.session.session_id.clone();
    println!("attached to {} ({}) rev {}", att.session.label, sid, view.revision);
    for w in &view.windows {
        let active = w.window_id == view.active_window_id;
        println!("  window {} {:?}{}", w.label, w.window_id, if active { "  [active]" } else { "" });
        for layer in &w.layers {
            if let Some(layout) = &layer.layout {
                for (b, r) in layout.leaves() {
                    let f = if Some(&b) == w.focused_block_id.as_ref() { " *" } else { "" };
                    println!("    {:>5} {b} @ {r:?}{f}", layer.kind);
                }
            }
        }
    }

    let win = view
        .windows
        .iter()
        .find(|w| w.window_id == view.active_window_id)
        .or(view.windows.first());
    let Some(block) = win.and_then(|w| w.focused_block_id.clone()) else {
        println!("no focused block");
        return Ok(());
    };
    let ticket = boot
        .data_tickets
        .iter()
        .find(|t| t.block_id == block)
        .map(|t| t.ticket.clone());

    let (mut term, mut rx) = RemoteTerminal::attach(&ctl, &sid, &block, ticket).await?;
    println!("mirroring {block} at {}x{}", term.size.cols, term.size.rows);

    if let Some(t) = type_text {
        // Clear whatever is at the prompt (ctrl+u), paste, then press Enter as a real key.
        let key = |name: &str, mods: &str, cp: i32| uplink::rex::KeyEvent {
            key: name.into(),
            mods: mods.into(),
            consumed_mods: String::new(),
            text: String::new(),
            unshifted_codepoint: cp,
            composing: false,
            action: "press",
        };
        ctl.key(&sid, &block, &key("key_u", "ctrl", 'u' as i32)).await?;
        ctl.paste(&sid, &block, &t).await?;
        let mut enter = key("enter", "", 13);
        enter.text = "\r".into();
        ctl.key(&sid, &block, &enter).await?;
    }

    let deadline = tokio::time::sleep(Duration::from_secs_f64(follow));
    tokio::pin!(deadline);
    let mut n_events = 0;
    loop {
        tokio::select! {
            _ = &mut deadline => break,
            Some(d) = rx.recv() => match d {
                TermData::Output(b) => term.feed(&b),
                TermData::Closed(r) => { println!("stream closed: {r:?}"); break }
            },
            Some(ev) = events.recv() => {
                n_events += 1;
                if let Some((b, name, p)) = ev.block_event() {
                    tracing::info!("block event {name} on {b}: {p}");
                } else {
                    tracing::info!("event {} / {}", ev.kind, ev.event);
                }
            }
        }
    }

    println!("---- screen ({n_events} events) ----");
    let lines = term.screen_text();
    let last = lines.iter().rposition(|l| !l.is_empty()).map_or(0, |i| i + 1);
    for l in &lines[..last] {
        println!("|{l}");
    }
    Ok(())
}
