//! How many answers the server writes at once (`settings.maxRunningAnswers`). An answer past the
//! limit isn't refused: it waits in line, in the order the answers were asked for, and starts when
//! a place is free. While it waits it is an answer like any other (it shows in the chat, can be
//! stopped, and is followed by every tab), only nothing is written yet.
//!
//! An answer that only waits for its agents gives its place up for that time (see `agents`), so
//! that a limit of one doesn't leave an answer and its agent waiting for each other; it takes
//! the place back without waiting in line, so for a moment there can be a few more than the limit.
//! The count is per server process.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::Duration;

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::app::AppState;

#[derive(Default)]
pub struct Gate {
    inner: Mutex<Inner>,
    freed: Notify,
}

#[derive(Default)]
struct Inner {
    running: usize,
    /// the answers that wait, first come first
    line: VecDeque<u64>,
    next: u64,
}

impl Gate {
    /// Waits for a place. `told` hears how many are ahead, whenever that changes (never, when
    /// there is a place at once). `false`: the answer was stopped while it waited.
    pub async fn enter(&self, state: &AppState, cancel: &CancellationToken, mut told: impl FnMut(usize)) -> bool {
        let ticket = {
            let mut g = self.inner.lock().expect("gate");
            g.next += 1;
            let t = g.next;
            g.line.push_back(t);
            t
        };
        let mut shown = None;
        loop {
            // (read every time: the limit may be changed while answers wait)
            let limit = crate::settings::load(state).await.ok().and_then(|s| s.max_running_answers).filter(|n| *n > 0).map(|n| n as usize);
            let ahead = {
                let mut g = self.inner.lock().expect("gate");
                let ahead = g.line.iter().position(|t| *t == ticket).unwrap_or(0);
                // those ahead take their places first
                if limit.is_none_or(|l| g.running + ahead < l) {
                    g.line.retain(|t| *t != ticket);
                    g.running += 1;
                    return true;
                }
                ahead
            };
            if shown != Some(ahead) {
                shown = Some(ahead);
                told(ahead);
            }
            tokio::select! {
                _ = cancel.cancelled() => {
                    self.inner.lock().expect("gate").line.retain(|t| *t != ticket);
                    self.freed.notify_waiters();
                    return false;
                }
                _ = self.freed.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(2)) => {}
            }
        }
    }

    /// An answer ended (or only waits for its agents now): its place is free.
    pub fn leave(&self) {
        {
            let mut g = self.inner.lock().expect("gate");
            g.running = g.running.saturating_sub(1);
        }
        self.freed.notify_waiters();
    }

    /// An answer that gave its place up while it waited for its agents goes on.
    pub fn rejoin(&self) {
        self.inner.lock().expect("gate").running += 1;
    }
}
