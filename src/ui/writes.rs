//! Files being written off the UI thread, such as a notebook being saved,
//! which jake finishes writing before it quits.

use gpui::{App, Global};

/// The writes under way. Each lasts until every sender of its channel is
/// dropped, which closes it.
#[derive(Default)]
struct Writes(Vec<async_channel::Receiver<()>>);

impl Global for Writes {}

impl Writes {
    /// Holds a write until `done` closes.
    fn hold(&mut self, done: async_channel::Receiver<()>) {
        self.0.retain(|write| !write.is_closed());
        self.0.push(done);
    }

    /// Lets go of the writes still under way, to wait for.
    fn take_pending(&mut self) -> Vec<async_channel::Receiver<()>> {
        let mut pending = std::mem::take(&mut self.0);
        pending.retain(|write| !write.is_closed());
        pending
    }
}

/// Starts a write that [`after`] waits for.
///
/// # Arguments
///
/// * `cx` - The app.
///
/// # Returns
///
/// The write's sender: drop it when the write ends, however it ends.
pub fn start(cx: &mut App) -> async_channel::Sender<()> {
    let (done, waiting) = async_channel::bounded(1);
    hold(waiting, cx);
    done
}

/// Has [`after`] wait until `done` closes, for a write that keeps the
/// other end of the channel itself.
///
/// # Arguments
///
/// * `done` - Closes when every sender of its channel is dropped.
/// * `cx` - The app.
pub fn hold(done: async_channel::Receiver<()>, cx: &mut App) {
    cx.default_global::<Writes>().hold(done);
}

/// Runs `then`, such as quitting, once every write under way has ended, or
/// at once when none is.
///
/// # Arguments
///
/// * `cx` - The app.
/// * `then` - What to do.
pub fn after(cx: &mut App, then: impl FnOnce(&mut App) + 'static) {
    let pending = cx.default_global::<Writes>().take_pending();
    if pending.is_empty() {
        then(cx);
        return;
    }
    cx.spawn(async move |cx| {
        for write in pending {
            // Nothing is sent: the wait ends when the write drops its end.
            let _ = write.recv().await;
        }
        cx.update(then);
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_writes_under_way_are_waited_for() {
        let mut writes = Writes::default();
        let (first, first_done) = async_channel::bounded::<()>(1);
        let (second, second_done) = async_channel::bounded::<()>(1);
        writes.hold(first_done);
        writes.hold(second_done);

        drop(first);
        let pending = writes.take_pending();

        assert_eq!(pending.len(), 1);
        drop(second);
        assert!(pending.iter().all(async_channel::Receiver::is_closed));
        assert!(writes.take_pending().is_empty());
    }

    #[test]
    fn ended_writes_are_let_go_as_others_start() {
        let mut writes = Writes::default();
        for _ in 0..3 {
            let (write, done) = async_channel::bounded::<()>(1);
            writes.hold(done);
            drop(write);
        }

        assert_eq!(writes.0.len(), 1);
    }
}

#[cfg(all(test, feature = "snapshot"))]
mod app_tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use gpui::TestAppContext;

    use super::*;

    #[gpui::test]
    fn waits_for_a_write_under_way(cx: &mut TestAppContext) {
        let ran = Rc::new(Cell::new(false));
        let write = cx.update(start);

        let then = ran.clone();
        cx.update(|cx| after(cx, move |_| then.set(true)));
        cx.run_until_parked();
        assert!(!ran.get());

        drop(write);
        cx.run_until_parked();
        assert!(ran.get());
    }

    #[gpui::test]
    fn runs_at_once_with_no_write(cx: &mut TestAppContext) {
        let ran = Rc::new(Cell::new(false));

        let then = ran.clone();
        cx.update(|cx| after(cx, move |_| then.set(true)));

        assert!(ran.get());
    }
}
