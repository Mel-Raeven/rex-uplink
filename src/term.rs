//! A local mirror of a remote Rex terminal, kept in an alacritty_terminal emulator.
//!
//! The server runs the real terminal (libghostty) and answers the program's queries
//! itself, so our emulator only ever renders: responses it would write back (`PtyWrite`)
//! are dropped.

use alacritty_terminal::{
    event::{Event, EventListener},
    grid::Dimensions,
    index::{Column, Line},
    term::{Config, Term},
    vte::ansi::{Processor, StdSyncHandler},
};
use anyhow::Result;
use tokio::sync::mpsc;

use crate::rex::{Control, TermData, data};

#[derive(Clone, Copy, Debug)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.cols as usize
    }
}

#[derive(Clone, Copy)]
pub struct Quiet;

impl EventListener for Quiet {
    fn send_event(&self, _event: Event) {}
}

pub struct RemoteTerminal {
    pub session_id: String,
    pub block_id: String,
    pub term: Term<Quiet>,
    parser: Processor<StdSyncHandler>,
    pub size: Size,
}

impl RemoteTerminal {
    fn new(session_id: String, block_id: String, size: Size) -> Self {
        let config = Config { scrolling_history: 10_000, ..Config::default() };
        RemoteTerminal {
            session_id,
            block_id,
            term: Term::new(config, &size, Quiet),
            parser: Processor::new(),
            size,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.term, bytes);
    }

    pub fn resize(&mut self, size: Size) {
        if size.cols != self.size.cols || size.rows != self.size.rows {
            self.size = size;
            self.term.resize(size);
        }
    }

    /// The visible screen as plain text, one string per row, trailing spaces trimmed.
    pub fn screen_text(&self) -> Vec<String> {
        let grid = self.term.grid();
        (0..grid.screen_lines() as i32)
            .map(|y| {
                let row = &grid[Line(y)];
                let s: String = (0..grid.columns()).map(|x| row[Column(x)].c).collect();
                s.trim_end().to_string()
            })
            .collect()
    }

    /// Attach to a terminal block: open its stream, rebuild the screen from a `vt` dump,
    /// and return the live output receiver.
    ///
    /// Ordering: the stream opens first so no output after the dump is missed. The dump and
    /// the stream travel on different sockets, so output written while the dump is being
    /// taken can't be placed: it may or may not be in the dump. So the dump only counts if
    /// no output arrived around it; otherwise we take it again once the terminal is quiet,
    /// as a freshly started shell soon is. A terminal that never goes quiet, such as `top`,
    /// redraws itself anyway, so after a few tries we accept the dump.
    pub async fn attach(
        ctl: &Control,
        session_id: &str,
        block_id: &str,
        ticket: Option<String>,
    ) -> Result<(RemoteTerminal, mpsc::UnboundedReceiver<TermData>)> {
        let ticket = match ticket {
            Some(t) => t,
            None => ctl.data_ticket(session_id, block_id).await?,
        };
        let mut rx = data::open_terminal(&ctl.socket, &ticket).await?;
        let size = ctl.terminal_size(session_id, block_id).await?;
        let drain = |rx: &mut mpsc::UnboundedReceiver<TermData>| {
            let mut n = 0;
            while let Ok(TermData::Output(_)) = rx.try_recv() {
                n += 1;
            }
            n
        };
        let mut vt = String::new();
        for attempt in 0..6u64 {
            drain(&mut rx);
            vt = ctl.terminal_vt(session_id, block_id).await?;
            // Let output that was in flight when the dump was taken land.
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            if drain(&mut rx) == 0 {
                break;
            }
            tracing::debug!("{block_id}: output raced the screen dump, retrying");
            tokio::time::sleep(std::time::Duration::from_millis(40 * (attempt + 1))).await;
        }

        let size = Size { cols: size.columns.max(1) as u16, rows: size.rows.max(1) as u16 };
        let mut t = RemoteTerminal::new(session_id.into(), block_id.into(), size);
        t.feed(vt.as_bytes());
        Ok((t, rx))
    }
}
