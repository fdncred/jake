//! The thread that owns the terminal emulator.
//!
//! libghostty's terminal is not thread-safe, so `ghostty_vt::Terminal` is neither `Send` nor
//! `Sync` (Rust's markers for values that may move to, or be shared with, another thread): it is
//! created, used and dropped on one thread. The reader thread hands that thread the program's
//! output, and [`crate::Session`] its resizes and snapshot requests, through one queue, so every
//! request sees exactly the output read before it.

use std::io;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

use ghostty_vt::screen::Screen as ActiveScreen;
use ghostty_vt::terminal::{Event, Mode};
use ghostty_vt::{Error as GhosttyError, Terminal, TerminalOptions};
use memchr::memmem;

use crate::screen::{Modes, Screen, Snapshot};
use crate::session::{State, lock};
use crate::{Size, TermError};

/// Lines of history kept above the screen. libghostty prunes whole pages, so a few more stay.
const SCROLLBACK_LINES: usize = 100_000;
/// How long a synchronized update (mode 2026) may hold the screen back before it is drawn anyway.
const SYNC_TIMEOUT: Duration = Duration::from_millis(150);
/// Output chunks the reader can queue ahead of the emulator. Once they are queued the reader
/// waits, and so does the program's next write, so output never piles up faster than it is
/// parsed.
const QUEUE: usize = 8;
/// Clear the whole screen (ED 2). Ghostty erases the screen's content.
const CLEAR: &[u8] = b"\x1b[2J";
/// Scroll the screen's content into the history, then clear the screen (ED 22, from kitty).
/// Nothing scrolls from a screen that was never drawn on.
const SCROLL_CLEAR: &[u8] = b"\x1b[22J";

/// Work for the emulator thread.
pub(crate) enum Request {
    /// Output the program wrote, in order.
    Output(Vec<u8>),
    /// A new terminal size.
    Resize(Size),
    /// A snapshot, answered on the sender.
    Snapshot(Sender<Snapshot>),
    /// The program has exited and all of its output was sent. Its exit is recorded.
    Finish,
}

/// Start the emulator thread.
///
/// # Arguments
///
/// * `size` - The terminal size.
/// * `replies` - The writer thread's queue, for the emulator's answers to the program's queries.
/// * `state` - Where the thread publishes the change counter, the modes and the end of the
///   program's output.
/// * `notify` - Called whenever the screen changed or the program finished.
///
/// # Returns
///
/// The queue for the thread's work. The thread ends once every sender is dropped.
///
/// # Errors
///
/// * `TermError::Thread` - the thread could not be started.
/// * `TermError::Pty` - the emulator could not be created.
pub(crate) fn start(
    size: Size,
    replies: Sender<Vec<u8>>,
    state: Arc<State>,
    notify: impl Fn() + Send + 'static,
) -> Result<SyncSender<Request>, TermError> {
    let (requests, queue) = mpsc::sync_channel(QUEUE);
    let (ready, started) = mpsc::channel();
    thread::Builder::new()
        .name("jake-term emulator".to_owned())
        .spawn(move || {
            // The terminal can't cross threads, so it is made on the thread that owns it.
            match Emulator::new(size, replies, state, Box::new(notify)) {
                Ok(emulator) => {
                    let _ = ready.send(Ok(()));
                    emulator.run(&queue);
                }
                Err(error) => {
                    let _ = ready.send(Err(error));
                }
            }
        })
        .map_err(TermError::Thread)?;
    match started.recv() {
        Ok(Ok(())) => Ok(requests),
        Ok(Err(error)) => Err(TermError::Pty(io::Error::other(error))),
        Err(_) => Err(TermError::Pty(io::Error::other(
            "the terminal emulator stopped while starting",
        ))),
    }
}

/// The terminal emulator and what its thread keeps between requests.
pub(crate) struct Emulator {
    terminal: Terminal,
    screen: Screen,
    /// Output held back because it ends with the start of [`CLEAR`], which the next output may
    /// complete.
    partial: Vec<u8>,
    /// When the synchronized update in progress must be drawn, if one is.
    hold_until: Option<Instant>,
    /// The change counter, published through `state`.
    generation: u64,
    /// Whether the program has exited and all of its output is in the terminal.
    finished: bool,
    state: Arc<State>,
    replies: Sender<Vec<u8>>,
    notify: Box<dyn Fn()>,
}

impl Emulator {
    /// A blank terminal of `size`.
    ///
    /// # Arguments
    ///
    /// * `size` - The terminal size.
    /// * `replies` - Where the terminal's answers to queries go.
    /// * `state` - Where the change counter, modes and end of output are published.
    /// * `notify` - Called whenever the screen changed or the program finished.
    ///
    /// # Errors
    ///
    /// `GhosttyError::OutOfMemory` if libghostty can't allocate the terminal.
    pub(crate) fn new(
        size: Size,
        replies: Sender<Vec<u8>>,
        state: Arc<State>,
        notify: Box<dyn Fn()>,
    ) -> Result<Self, GhosttyError> {
        let mut terminal = Terminal::new(TerminalOptions {
            cols: size.cols,
            rows: size.rows,
            // No limit on the bytes, which libghostty sets at 10 MB; the line limit applies.
            max_scrollback: usize::MAX,
        })?;
        terminal.set_scrollback_max_lines(Some(SCROLLBACK_LINES))?;
        // Size reports (CSI 18 t) begin once a size is set. Cells have no pixel size here.
        terminal.resize(size.cols, size.rows, 0, 0)?;
        let mut screen = Screen::new()?;
        screen.capture(&mut terminal, 0, false);
        Ok(Self {
            terminal,
            screen,
            partial: Vec::new(),
            hold_until: None,
            generation: 0,
            finished: false,
            state,
            replies,
            notify,
        })
    }

    /// Serve requests until every sender is gone, drawing synchronized updates that time out.
    fn run(mut self, queue: &Receiver<Request>) {
        loop {
            let request = match self.hold_until {
                None => queue.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(until) => queue.recv_timeout(until.saturating_duration_since(Instant::now())),
            };
            match request {
                Ok(request) => self.handle(request),
                Err(RecvTimeoutError::Timeout) => self.end_hold(),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }

    /// Carry out one request.
    pub(crate) fn handle(&mut self, request: Request) {
        match request {
            Request::Output(bytes) => self.feed(&bytes),
            Request::Resize(size) => self.resize(size),
            Request::Snapshot(answer) => {
                // The asker may have stopped waiting; then nobody needs the answer.
                let _ = answer.send(self.snapshot());
            }
            Request::Finish => self.finish(),
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        self.write(bytes);
        self.take_events();
        // During a synchronized update the screen is half drawn: it changes when the update ends.
        if self.hold_until.is_none() {
            self.changed();
        }
    }

    /// Write output to the terminal. A clear on the primary screen scrolls its content into the
    /// history first, as a transcript wants and as alacritty did; Ghostty's `ESC [ 2 J` erases
    /// it.
    fn write(&mut self, bytes: &[u8]) {
        let joined;
        let mut bytes = if self.partial.is_empty() {
            bytes
        } else {
            self.partial.extend_from_slice(bytes);
            joined = std::mem::take(&mut self.partial);
            &joined[..]
        };
        while let Some(at) = memmem::find(bytes, CLEAR) {
            self.terminal.vt_write(&bytes[..at]);
            let primary = matches!(self.terminal.active_screen(), Ok(ActiveScreen::Primary));
            self.terminal
                .vt_write(if primary { SCROLL_CLEAR } else { CLEAR });
            bytes = &bytes[at + CLEAR.len()..];
        }
        let (now, later) = bytes.split_at(bytes.len() - unfinished_clear(bytes));
        self.terminal.vt_write(now);
        self.partial.extend_from_slice(later);
    }

    /// Act on what the terminal queued while it changed: answers to the program's queries go to
    /// the writer thread, synchronized updates begin and end, and the modes are published.
    fn take_events(&mut self) {
        for event in self.terminal.events() {
            match event {
                Event::PtyWrite(reply) => {
                    // A closed queue means the session is shutting down; nobody needs the reply.
                    let _ = self.replies.send(reply);
                }
                Event::RenderHold(true) => {
                    self.hold_until
                        .get_or_insert_with(|| Instant::now() + SYNC_TIMEOUT);
                }
                Event::RenderHold(false) => self.hold_until = None,
                Event::Bell
                | Event::TitleChanged(_)
                | Event::PwdChanged(_)
                | Event::ClipboardWrite(_)
                | Event::DesktopNotification { .. }
                | Event::ProgressReport { .. } => {}
            }
        }
        if let Ok(modes) = Modes::of(&self.terminal) {
            self.state.modes.store(modes.to_bits(), Ordering::Release);
        }
    }

    /// Resize the terminal. Ghostty reflows the primary screen, which changes the history, and
    /// ends a synchronized update so the result shows at once.
    fn resize(&mut self, size: Size) {
        let (cols, rows) = (self.terminal.cols(), self.terminal.rows());
        if (cols, rows) == (Ok(size.cols), Ok(size.rows)) {
            return;
        }
        // Resizing only fails when libghostty is out of memory, and then the old size stays.
        let _ = self.terminal.resize(size.cols, size.rows, 0, 0);
        // Only a change of width reflows the history; a change of height moves rows between
        // the history and the screen, which the next capture follows.
        if cols != Ok(size.cols) {
            self.screen.forget();
        }
        self.take_events();
        self.hold_until = None;
        // The program redraws for its new size, and that output notifies.
        self.bump();
    }

    /// Draw a synchronized update the program began and never ended.
    fn end_hold(&mut self) {
        // Only fails for a mode libghostty doesn't know, and it knows this one.
        let _ = self.terminal.set_mode(Mode::SYNC_OUTPUT, false);
        self.take_events();
        self.hold_until = None;
        self.changed();
    }

    /// Mark the session finished: the program has exited and all of its output is in the
    /// terminal.
    fn finish(&mut self) {
        let rest = std::mem::take(&mut self.partial);
        self.terminal.vt_write(&rest);
        if self.hold_until.is_some() {
            let _ = self.terminal.set_mode(Mode::SYNC_OUTPUT, false);
        }
        self.take_events();
        self.hold_until = None;
        self.finished = true;
        self.bump();
        lock(&self.state.status).finished = true;
        self.state.status_changed.notify_all();
        (self.notify)();
    }

    /// The screen for painting. During a synchronized update it is the screen as last read
    /// before the update began, never a half-drawn one.
    pub(crate) fn snapshot(&mut self) -> Snapshot {
        if self.hold_until.is_none() {
            self.screen
                .capture(&mut self.terminal, self.generation, self.finished);
        }
        self.screen.snapshot()
    }

    /// Count a change to the screen without telling the UI.
    fn bump(&mut self) {
        self.generation += 1;
        self.state
            .generation
            .store(self.generation, Ordering::Release);
    }

    /// Count a change to the screen and tell the UI.
    fn changed(&mut self) {
        self.bump();
        (self.notify)();
    }
}

/// How many bytes at the end of `bytes` begin [`CLEAR`] without completing it.
fn unfinished_clear(bytes: &[u8]) -> usize {
    (1..CLEAR.len())
        .rev()
        .find(|&len| bytes.ends_with(&CLEAR[..len]))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::AtomicUsize;

    use crate::plain_text;

    /// An emulator, the queue its replies go to, its published state, and its notification count.
    fn emulator(
        cols: u16,
        rows: u16,
    ) -> (Emulator, Receiver<Vec<u8>>, Arc<State>, Arc<AtomicUsize>) {
        let (replies, queue) = mpsc::channel();
        let state = Arc::new(State::default());
        let notified = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&notified);
        let notify = Box::new(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        let emulator = Emulator::new(Size { cols, rows }, replies, Arc::clone(&state), notify)
            .expect("emulator");
        (emulator, queue, state, notified)
    }

    fn lines(snapshot: &Snapshot) -> Vec<String> {
        snapshot
            .lines
            .iter()
            .map(|line| line.spans.iter().map(|span| span.text.as_str()).collect())
            .collect()
    }

    /// Feed each of `chunks` in turn, finish, and read the screen.
    fn finished_text(cols: u16, rows: u16, chunks: &[&[u8]]) -> Vec<String> {
        let (mut emulator, ..) = emulator(cols, rows);
        chunks
            .iter()
            .for_each(|chunk| emulator.handle(Request::Output(chunk.to_vec())));
        emulator.handle(Request::Finish);
        lines(&emulator.snapshot())
    }

    #[test]
    fn clearing_an_untouched_screen_leaves_no_blank_history() {
        let lines = finished_text(10, 3, &[b"\x1b[2J\x1b[m\x1b[Hfirst\r\n"]);

        assert_eq!(lines, ["first"]);
    }

    #[test]
    fn clearing_a_used_screen_still_scrolls_it_into_history() {
        let lines = finished_text(10, 3, &[b"one\r\n\x1b[2J\x1b[Htwo"]);

        assert_eq!(lines, ["one", "two"]);
    }

    #[test]
    fn a_clear_split_between_outputs_still_scrolls_into_history() {
        let lines = finished_text(10, 3, &[b"one\r\n\x1b[", b"2J\x1b[Htwo"]);

        assert_eq!(lines, ["one", "two"]);
    }

    #[test]
    fn output_ending_like_a_clear_waits_for_more_or_the_finish() {
        let (mut emulator, ..) = emulator(10, 3);

        emulator.handle(Request::Output(b"one\x1b[2".to_vec()));
        let held = emulator.partial.clone();
        emulator.handle(Request::Finish);

        assert_eq!(held, b"\x1b[2");
        assert!(emulator.partial.is_empty());
        assert_eq!(lines(&emulator.snapshot()), ["one"]);
        assert_eq!(unfinished_clear(b"one\x1b[2J"), 0);
        assert_eq!(unfinished_clear(b"one"), 0);
    }

    #[test]
    fn clearing_the_alternate_screen_leaves_no_history() {
        let (mut emulator, ..) = emulator(10, 3);

        emulator.handle(Request::Output(
            b"\x1b[?1049hone\r\n\x1b[2J\x1b[Htwo".to_vec(),
        ));
        let snapshot = emulator.snapshot();

        assert!(snapshot.alt_screen);
        assert_eq!(lines(&snapshot), ["two", "", ""]);
    }

    #[test]
    fn answers_go_to_the_writer_and_modes_are_published() {
        let (mut emulator, replies, state, _) = emulator(10, 3);

        emulator.handle(Request::Output(b"\x1b[?1h\x1b[?2004h\x1b[6n".to_vec()));

        assert_eq!(replies.try_recv().expect("a reply"), b"\x1b[1;1R");
        let modes = Modes::from_bits(state.modes.load(Ordering::Acquire));
        assert!(modes.app_cursor && modes.bracketed_paste && !modes.alt_screen);
    }

    #[test]
    fn a_synchronized_update_shows_the_screen_before_it_until_it_ends() {
        let (mut emulator, _, state, notified) = emulator(10, 3);
        emulator.handle(Request::Output(b"one".to_vec()));
        let before = emulator.snapshot();

        emulator.handle(Request::Output(b"\x1b[?2026h\x1b[2K\rtwo".to_vec()));
        let during = emulator.snapshot();
        let generation_during = state.generation.load(Ordering::Acquire);
        emulator.handle(Request::Output(b"\x1b[?2026l".to_vec()));
        let after = emulator.snapshot();

        assert_eq!(during, before);
        assert_eq!(generation_during, before.generation);
        assert_eq!(lines(&after), ["two"]);
        assert!(after.generation > before.generation);
        assert_eq!(notified.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn resizing_ends_a_synchronized_update_and_reflows_the_history() {
        let (mut emulator, ..) = emulator(10, 2);
        emulator.handle(Request::Output(b"0123456789abcdef\r\nx\r\ny\r\n".to_vec()));
        let narrow = emulator.snapshot();

        emulator.handle(Request::Output(b"\x1b[?2026hz".to_vec()));
        emulator.handle(Request::Resize(Size { cols: 20, rows: 2 }));
        let wide = emulator.snapshot();

        assert_eq!(lines(&narrow), ["0123456789", "abcdef", "x", "y", ""]);
        assert_eq!(lines(&wide), ["0123456789abcdef", "x", "y", "z"]);
        assert_eq!(wide.size, Size { cols: 20, rows: 2 });
    }

    #[test]
    fn finishing_marks_the_status_and_hides_the_cursor() {
        let (mut emulator, _, state, notified) = emulator(10, 2);
        emulator.handle(Request::Output(b"done".to_vec()));

        emulator.handle(Request::Finish);
        let snapshot = emulator.snapshot();

        assert!(lock(&state.status).finished);
        assert_eq!(snapshot.cursor, None);
        assert_eq!(plain_text(&snapshot), "done");
        assert_eq!(notified.load(Ordering::Relaxed), 2);
    }

    /// Start an emulator thread with nothing listening for its replies.
    fn started(notify: impl Fn() + Send + 'static) -> SyncSender<Request> {
        let (replies, _) = mpsc::channel();
        start(
            Size { cols: 10, rows: 2 },
            replies,
            Arc::new(State::default()),
            notify,
        )
        .expect("emulator thread")
    }

    fn ask(requests: &SyncSender<Request>) -> Snapshot {
        let (answer, answered) = mpsc::channel();
        requests
            .send(Request::Snapshot(answer))
            .expect("emulator running");
        answered.recv().expect("an answer")
    }

    #[test]
    fn a_synchronized_update_that_never_ends_is_drawn_after_the_timeout() {
        let requests = started(|| {});
        requests
            .send(Request::Output(b"one\x1b[?2026h two".to_vec()))
            .expect("emulator running");
        let during = ask(&requests);

        thread::sleep(SYNC_TIMEOUT * 2);
        let after = ask(&requests);

        assert_eq!(lines(&during), [""]);
        assert_eq!(lines(&after), ["one two"]);
    }

    #[test]
    fn the_thread_ends_when_its_queue_is_dropped() {
        let token = Arc::new(());
        let held = Arc::clone(&token);
        let requests = started(move || {
            let _ = &held;
        });

        drop(requests);

        let deadline = Instant::now() + Duration::from_secs(5);
        while Arc::strong_count(&token) > 1 {
            assert!(
                Instant::now() < deadline,
                "the emulator thread kept running"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }
}
