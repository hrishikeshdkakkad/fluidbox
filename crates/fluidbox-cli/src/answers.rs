//! Lines typed in answer to an approval prompt, read only while one is open.
//!
//! The reader has to be withdrawable. An approval can be settled from another
//! terminal while this one waits, and a thread left blocked in `read` would
//! swallow whatever is typed next, which in the interactive session is the next
//! message. So it polls, and dropping it stops it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::mpsc::UnboundedReceiver;

pub struct Answers {
    lines: UnboundedReceiver<String>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Answers {
    /// Discards anything typed before now: it cannot have been an answer to a
    /// question that was not on screen yet.
    pub fn open() -> Self {
        let (tx, lines) = tokio::sync::mpsc::unbounded_channel();
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        discard_typed_ahead();
        let thread = std::thread::spawn(move || read_lines(&flag, &|l| tx.send(l).is_ok()));
        Self {
            lines,
            stop,
            thread: Some(thread),
        }
    }

    /// `None` once stdin has closed.
    pub async fn next(&mut self) -> Option<String> {
        self.lines.recv().await
    }
}

impl Drop for Answers {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Bounded by one poll interval, and worth it: once this returns, stdin
        // belongs to whoever reads it next.
        #[cfg(unix)]
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // Without a pollable stdin the thread may be blocked; leave it.
        #[cfg(not(unix))]
        drop(self.thread.take());
    }
}

#[cfg(unix)]
fn discard_typed_ahead() {
    use rustix::termios::{tcflush, QueueSelector};
    let _ = tcflush(rustix::stdio::stdin(), QueueSelector::IFlush);
}

#[cfg(not(unix))]
fn discard_typed_ahead() {}

#[cfg(unix)]
fn read_lines(stop: &AtomicBool, send: &dyn Fn(String) -> bool) {
    use rustix::event::{poll, PollFd, PollFlags, Timespec};
    let stdin = rustix::stdio::stdin();
    let tick = Timespec {
        tv_sec: 0,
        tv_nsec: 50_000_000,
    };
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 1024];
    while !stop.load(Ordering::Relaxed) {
        let mut fds = [PollFd::new(&stdin, PollFlags::IN)];
        match poll(&mut fds, Some(&tick)) {
            Ok(0) | Err(rustix::io::Errno::INTR) => continue,
            Ok(_) => {}
            Err(_) => return,
        }
        // Unbuffered: `std::io::stdin` would keep bytes the next reader needs.
        match rustix::io::read(stdin, &mut chunk) {
            Ok(0) => return,
            Ok(n) => pending.extend_from_slice(&chunk[..n]),
            Err(rustix::io::Errno::INTR) => continue,
            Err(_) => return,
        }
        while let Some(end) = pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = pending.drain(..=end).collect();
            if !send(String::from_utf8_lossy(&line).trim().to_string()) {
                return;
            }
        }
    }
}

#[cfg(not(unix))]
fn read_lines(stop: &AtomicBool, send: &dyn Fn(String) -> bool) {
    let mut line = String::new();
    while !stop.load(Ordering::Relaxed) {
        line.clear();
        match std::io::stdin().read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) if !send(line.trim().to_string()) => return,
            Ok(_) => {}
        }
    }
}
