//! The Nushell session: one `EngineState` and `Stack`, owned by a dedicated
//! thread so evaluation never blocks the UI.
//!
//! The UI sends requests through an [`EngineHandle`] and receives
//! [`EngineEvent`]s on an async channel. Output streams to the UI as it is
//! produced, one block at a time.

mod ask;
mod boot;
mod commands;
mod compare;
mod prompt;
mod run;
mod terminal;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Mutex, PoisonError, Weak};
use std::thread;
use std::time::Duration;

use nu_protocol::engine::{EngineState, Stack};

use crate::model::{Block, BlockId, Body, Column, EntryId, Line, Row};

pub use ask::Reply;
pub(crate) use ask::wraps_nushell;
pub use boot::BootOptions;
pub(crate) use commands::{show_values, table_lines};
pub(crate) use run::Detached;
pub use run::Ending;
pub(crate) use run::first_error;
pub(crate) use terminal::to_screen;

/// Stack size for the engine thread. Deeply recursive nushell code needs more
/// than a spawned thread's default 2 MiB; `nu` runs on an 8 MiB main thread.
pub(crate) const ENGINE_STACK_BYTES: usize = 64 * 1024 * 1024;

/// A request from the UI.
#[derive(Debug)]
pub(crate) enum Request {
    /// Run one pipeline: a submitted one, kept as history, or an Entry's
    /// run again or a keybinding's host command, which are not.
    Eval {
        entry: EntryId,
        source: String,
        history: bool,
        /// The prompt's text and caret for `commandline`, for a host
        /// command; `None` for a pipeline run from the prompt, which
        /// `commandline` reads as empty.
        commandline: Option<Commandline>,
    },
    /// Make a Session kept from before the Session again.
    Restore(Snapshot),
    /// Stop the thread.
    Shutdown,
}

/// How an Entry ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// It finished, whatever its exit code.
    Done,
    /// It failed with an error.
    Failed,
    /// Ctrl+C or the Stop button ended it.
    Interrupted,
}

/// The prompt, as the user's `$env.config.prompt` draws it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prompt {
    /// `$env.config.prompt.left`: usually the directory.
    pub left: Vec<Line>,
    /// `$env.config.prompt.right`: usually the time.
    pub right: Vec<Line>,
    /// The last line of `$env.config.prompt.indicator`, such as `> `, which
    /// the input follows.
    pub indicator: Line,
    /// What stands in for `indicator` while `edit_mode` is vi or helix:
    /// `$env.config.prompt.vi_insert`, `vi_normal` and `vi_visual`, by
    /// default `> `, `: ` and `+ ` as in `nu`.
    pub modal: ModalIndicators,
}

/// The last line of each indicator vi and helix show, one for each state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ModalIndicators {
    /// While typing inserts text.
    pub insert: Line,
    /// While keys are commands.
    pub normal: Line,
    /// For vi's visual and helix's select state.
    pub visual: Line,
}

/// A read-only copy of the session after an Entry, for work the UI does
/// without waiting on the engine thread: completions, highlighting,
/// expanding nested values, and copying a table as `table` prints it.
#[derive(Clone)]
pub struct Snapshot {
    /// The engine, cheap to clone because its tables are shared.
    pub engine_state: Arc<EngineState>,
    /// The stack, with `$env` and variables.
    pub stack: Arc<Stack>,
}

impl std::fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshot").finish_non_exhaustive()
    }
}

/// The end of an Entry.
#[derive(Clone, Debug)]
pub struct Finished {
    /// Which Entry.
    pub entry: EntryId,
    /// How it ended.
    pub status: Status,
    /// `$env.LAST_EXIT_CODE` afterwards.
    pub exit_code: i64,
    /// How long it ran.
    pub duration: Duration,
    /// The working directory afterwards.
    pub cwd: String,
    /// The next prompt.
    pub prompt: Prompt,
    /// The session afterwards.
    pub snapshot: Snapshot,
    /// The Block that shows the Entry's result, when it has one.
    pub result: Option<BlockId>,
    /// Where the Entry's source sits among the Session's spans, so a value's
    /// span can be traced back to the code that made it; `None` when it
    /// didn't parse.
    pub source: Option<std::ops::Range<usize>>,
    /// What `commandline edit` and its kin left for the next prompt, or
    /// `None` when nothing changed the line.
    pub commandline: Option<Commandline>,
}

/// The prompt's line as `commandline` reads it while a keybinding's host
/// command runs, and as `commandline` commands leave it for the next
/// prompt, which `nu` puts in its line editor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commandline {
    /// The text.
    pub text: String,
    /// Where the caret goes, as a byte offset into `text`.
    pub caret: usize,
    /// Whether to run it at once, as `commandline edit --accept` asks.
    pub accept: bool,
}

/// The session finished starting.
#[derive(Clone, Debug)]
pub struct Ready {
    /// The first prompt.
    pub prompt: Prompt,
    /// The session.
    pub snapshot: Snapshot,
    /// The working directory.
    pub cwd: String,
    /// The nushell version jake embeds.
    pub nu_version: String,
}

/// The Session is one kept from before again.
#[derive(Clone, Debug)]
pub struct Restored {
    /// The prompt, drawn again for it.
    pub prompt: Prompt,
    /// The session.
    pub snapshot: Snapshot,
    /// The working directory.
    pub cwd: String,
}

/// What the engine tells the UI.
#[derive(Debug)]
pub enum EngineEvent {
    /// Startup finished; config, env and plugins are loaded.
    Ready(Box<Ready>),
    /// What the history file holds, oldest first, read just after Ready and
    /// before anything runs.
    History(Vec<crate::history::Record>),
    /// A Session kept from before is the Session again.
    Restored(Box<Restored>),
    /// A new output block for an Entry. With `merge`, text joins the Entry's
    /// last text block instead, as consecutive `print`s do in a terminal.
    Block {
        /// The Entry it belongs to.
        entry: EntryId,
        /// The block.
        block: Block,
        /// Join the previous text block if there is one.
        merge: bool,
    },
    /// More rows for a streaming table.
    AppendRows {
        /// The Entry.
        entry: EntryId,
        /// The table block.
        block: BlockId,
        /// All columns so far, when new ones appeared.
        columns: Option<Vec<Column>>,
        /// The new rows.
        rows: Vec<Row>,
    },
    /// More lines for a streaming text block.
    AppendLines {
        /// The Entry.
        entry: EntryId,
        /// The text block.
        block: BlockId,
        /// The new lines.
        lines: Vec<Line>,
    },
    /// The whole value of a block that streamed, for Copy As and Export.
    BlockValue {
        /// The Entry.
        entry: EntryId,
        /// The block.
        block: BlockId,
        /// The value.
        value: Arc<nu_protocol::Value>,
    },
    /// `table`'s text for a table block that streamed and opens as Text.
    BlockText {
        /// The Entry.
        entry: EntryId,
        /// The block.
        block: BlockId,
        /// The text.
        lines: Vec<crate::model::Line>,
    },
    /// A terminal program's screen changed.
    TerminalChanged {
        /// The Entry.
        entry: EntryId,
        /// The terminal block.
        block: BlockId,
    },
    /// A terminal program exited; its block freezes to these lines.
    TerminalExited {
        /// The Entry.
        entry: EntryId,
        /// The terminal block.
        block: BlockId,
        /// Its final text.
        lines: Vec<Line>,
    },
    /// An Entry finished.
    Finished(Box<Finished>),
    /// A background job changed the prompt with `commandline set-prompt`.
    Prompt(Box<Prompt>),
    /// `input` or `input list` asks a question and waits for its answer.
    Ask {
        /// The Entry that asks.
        entry: EntryId,
        /// The Ask Block's id.
        block: BlockId,
        /// The question.
        question: Box<crate::ask::Question>,
        /// Where the answer goes.
        reply: Reply,
    },
    /// `clear` ran: the transcript empties.
    Clear,
    /// `exit` ran.
    Quit(i32),
    /// Startup failed beyond repair.
    Failed(String),
}

thread_local! {
    /// Set on a thread while a Probe runs there, so jake's own commands
    /// send nothing to the Transcript.
    static MUTED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` with everything this thread would send the UI dropped, for a
/// Probe that runs commands such as `print` again.
pub(crate) fn muted<T>(f: impl FnOnce() -> T) -> T {
    /// Puts the flag back as it was, even if `f` panics.
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            MUTED.set(self.0);
        }
    }
    let _restore = Restore(MUTED.replace(true));
    f()
}

/// State the engine thread and jake's own commands share: where output goes.
pub(crate) struct Bridge {
    events: async_channel::Sender<EngineEvent>,
    current: AtomicU64,
    next_block: AtomicU64,
    /// The terminal grid an external program gets, packed as cols << 16 | rows.
    grid: AtomicU32,
    /// The Table Width setting: columns `table` gets when not given
    /// `--width`, or 0 for no limit.
    table_width: AtomicU32,
    /// Whether table Blocks open as Text rather than Drawn.
    text_tables: AtomicBool,
    /// Whether `rm` moves to the Trash whatever the config says.
    always_trash: AtomicBool,
}

/// The Bridges of Sessions started from another Session's snapshot, by
/// [`jobs_key`]. Every copy of a Session shares its job table, the copies
/// each `par-each` closure and background job run on included, so a
/// branch's copies find its Bridge here.
static BRANCHES: Mutex<Vec<(usize, Weak<Bridge>)>> = Mutex::new(Vec::new());

/// What names the Session `engine_state` is a copy of: its job table, which
/// copies share and a branch gets one of its own of.
fn jobs_key(engine_state: &EngineState) -> usize {
    Arc::as_ptr(&engine_state.jobs) as usize
}

impl Bridge {
    /// The Bridge of the Session `engine_state` belongs to. jake's commands
    /// are made with the first Session's Bridge, `fallback`, and a Session
    /// started from its snapshot shares them, so they look up the branch's
    /// own here.
    pub(crate) fn of(engine_state: &EngineState, fallback: &Arc<Bridge>) -> Arc<Bridge> {
        let key = jobs_key(engine_state);
        BRANCHES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|(branch, _)| *branch == key)
            .find_map(|(_, bridge)| bridge.upgrade())
            .unwrap_or_else(|| fallback.clone())
    }

    /// Makes `bridge` the one [`Bridge::of`] finds for a branch's Session,
    /// forgetting branches that are gone.
    fn register_branch(engine_state: &EngineState, bridge: &Arc<Bridge>) {
        let mut branches = BRANCHES.lock().unwrap_or_else(PoisonError::into_inner);
        branches.retain(|(_, bridge)| bridge.strong_count() > 0);
        branches.push((jobs_key(engine_state), Arc::downgrade(bridge)));
    }

    fn new(events: async_channel::Sender<EngineEvent>) -> Self {
        Self {
            events,
            current: AtomicU64::new(0),
            next_block: AtomicU64::new(1),
            grid: AtomicU32::new(pack_grid(120, 40)),
            table_width: AtomicU32::new(0),
            text_tables: AtomicBool::new(false),
            always_trash: AtomicBool::new(false),
        }
    }

    /// Sends an event. A closed channel means the UI is gone, so there is
    /// nobody left to tell; the engine thread ends at its next request.
    pub(crate) fn send(&self, event: EngineEvent) {
        if MUTED.get() {
            return;
        }
        let _ = self.events.send_blocking(event);
    }

    /// The Entry being evaluated, or `EntryId(0)` during startup.
    pub(crate) fn entry(&self) -> EntryId {
        EntryId(self.current.load(Ordering::Relaxed))
    }

    fn set_entry(&self, entry: EntryId) {
        self.current.store(entry.0, Ordering::Relaxed);
    }

    /// A fresh block id.
    pub(crate) fn block_id(&self) -> BlockId {
        BlockId(self.next_block.fetch_add(1, Ordering::Relaxed))
    }

    /// Sends a new block for the current Entry.
    pub(crate) fn emit(&self, block: Block, merge: bool) {
        self.send(EngineEvent::Block {
            entry: self.entry(),
            block,
            merge,
        });
    }

    /// The terminal grid size as `(cols, rows)`.
    pub(crate) fn grid(&self) -> (u16, u16) {
        let packed = self.grid.load(Ordering::Relaxed);
        ((packed >> 16) as u16, (packed & 0xffff) as u16)
    }

    /// The width `table` gets when its call names none.
    pub(crate) fn table_width(&self) -> i64 {
        table_width(self.table_width.load(Ordering::Relaxed))
    }

    /// Whether table Blocks open as Text unless their flags say otherwise.
    pub(crate) fn text_tables(&self) -> bool {
        self.text_tables.load(Ordering::Relaxed)
    }

    /// Whether `rm` moves to the Trash whatever the config says.
    pub(crate) fn always_trash(&self) -> bool {
        self.always_trash.load(Ordering::Relaxed)
    }
}

/// The width `table` gets for the Table Width setting `columns`, where 0
/// means as wide as the content.
pub fn table_width(columns: u32) -> i64 {
    match columns {
        0 => commands::UNLIMITED_WIDTH,
        columns => i64::from(columns),
    }
}

fn pack_grid(cols: u16, rows: u16) -> u32 {
    (u32::from(cols) << 16) | u32::from(rows)
}

/// The UI's handle on the engine thread.
#[derive(Clone)]
pub struct EngineHandle {
    requests: mpsc::Sender<Request>,
    interrupt: Arc<AtomicBool>,
    bridge: Arc<Bridge>,
}

impl EngineHandle {
    /// Queues one pipeline to run as `entry`.
    ///
    /// # Arguments
    ///
    /// * `entry` - The id the UI gave the new Entry.
    /// * `source` - The pipeline text.
    pub fn eval(&self, entry: EntryId, source: impl Into<String>) {
        let _ = self.requests.send(Request::Eval {
            entry,
            source: source.into(),
            history: true,
            commandline: None,
        });
    }

    /// Queues a pipeline the person didn't type at the prompt, such as an
    /// Entry running again in its place or an agent's call, which unlike
    /// [`EngineHandle::eval`] adds nothing to history.
    ///
    /// # Arguments
    ///
    /// * `entry` - The Entry, new or with its Blocks cleared.
    /// * `source` - Its pipeline.
    pub fn eval_unrecorded(&self, entry: EntryId, source: impl Into<String>) {
        let _ = self.requests.send(Request::Eval {
            entry,
            source: source.into(),
            history: false,
            commandline: None,
        });
    }

    /// Queues a keybinding's `executehostcommand`, which runs as `nu` runs
    /// one: like a pipeline, but kept out of history, and with the prompt's
    /// text and caret in `commandline`.
    ///
    /// # Arguments
    ///
    /// * `entry` - The id the UI gave the command, whose Entry it adds only
    ///   if the command prints something.
    /// * `command` - The command.
    /// * `commandline` - The prompt's text and caret.
    pub fn eval_host_command(&self, entry: EntryId, command: String, commandline: Commandline) {
        let _ = self.requests.send(Request::Eval {
            entry,
            source: command,
            history: false,
            commandline: Some(commandline),
        });
    }

    /// Queues making a kept Session the Session again, with its variables,
    /// `$env`, working directory, definitions and overlays. Files, `stor`,
    /// background jobs and plugin processes stay as they are.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The Session as it was, such as before an Entry ran.
    pub fn restore(&self, snapshot: Snapshot) {
        let _ = self.requests.send(Request::Restore(snapshot));
    }

    /// Interrupts whatever is running, as Ctrl+C does in a terminal.
    pub fn interrupt(&self) {
        self.interrupt.store(true, Ordering::SeqCst);
    }

    /// Tells the engine how big a terminal grid the viewport has room for,
    /// which external programs and `term size` see.
    ///
    /// # Arguments
    ///
    /// * `cols` - Character columns that fit the viewport's width.
    /// * `rows` - Lines that fit the viewport's height.
    pub fn set_grid(&self, cols: u16, rows: u16) {
        self.bridge
            .grid
            .store(pack_grid(cols, rows), Ordering::Relaxed);
    }

    /// Sets how table Blocks open and how wide `table` draws text, from
    /// jake's settings. Takes effect from the next `table` run.
    ///
    /// # Arguments
    ///
    /// * `width` - The Table Width setting: columns, or 0 for no limit.
    /// * `text` - Whether table Blocks open as Text rather than Drawn.
    pub fn set_table_display(&self, width: u32, text: bool) {
        self.bridge.table_width.store(width, Ordering::Relaxed);
        self.bridge.text_tables.store(text, Ordering::Relaxed);
    }

    /// Sets whether `rm` moves to the Trash whatever `rm.always_trash` says,
    /// from jake's settings. Takes effect from the next Entry.
    ///
    /// # Arguments
    ///
    /// * `on` - Whether it does; off leaves `rm.always_trash` to the config.
    pub fn set_always_trash(&self, on: bool) {
        self.bridge.always_trash.store(on, Ordering::Relaxed);
    }

    /// Asks the engine thread to stop after the current Entry.
    pub fn shutdown(&self) {
        let _ = self.requests.send(Request::Shutdown);
    }
}

/// Starts the engine thread.
///
/// # Arguments
///
/// * `options` - What to load at startup.
/// * `takes_stdout` - Whether text written straight to the process's stdout
///   joins this Session's Entries. The process has one stdout, which the
///   first window keeps.
/// * `start_in` - The folder to start in, such as the one another window is
///   in, or `None` for the process's working directory.
///
/// # Returns
///
/// The handle for requests, and the channel events arrive on.
///
/// # Errors
///
/// Returns an error if the operating system cannot start the thread.
pub fn spawn(
    options: BootOptions,
    takes_stdout: bool,
    start_in: Option<PathBuf>,
) -> std::io::Result<(EngineHandle, async_channel::Receiver<EngineEvent>)> {
    start_thread(takes_stdout, move |interrupt, bridge| {
        run::Session::boot(options, start_in.as_deref(), interrupt, bridge)
    })
}

/// Starts an engine thread on a copy of another Session's snapshot, for a
/// second window that branches from it.
///
/// # Arguments
///
/// * `snapshot` - The Session to start from, such as before an Entry ran.
/// * `use_history` - Whether to read and write `nu`'s history file.
///
/// # Returns
///
/// The handle for requests, and the channel events arrive on.
///
/// # Errors
///
/// Returns an error if the operating system cannot start the thread.
pub fn spawn_branch(
    snapshot: Snapshot,
    use_history: bool,
) -> std::io::Result<(EngineHandle, async_channel::Receiver<EngineEvent>)> {
    start_thread(false, move |interrupt, bridge| {
        Ok(run::Session::branch(
            &snapshot,
            interrupt,
            bridge,
            use_history,
        ))
    })
}

/// Starts the engine thread on the Session `start` makes. With
/// `takes_stdout`, text written straight to the process's stdout joins this
/// Session's Entries; the process has one stdout, which the first window
/// keeps.
fn start_thread(
    takes_stdout: bool,
    start: impl FnOnce(Arc<AtomicBool>, Arc<Bridge>) -> anyhow::Result<run::Session> + Send + 'static,
) -> std::io::Result<(EngineHandle, async_channel::Receiver<EngineEvent>)> {
    let (request_tx, request_rx) = mpsc::channel();
    let (event_tx, event_rx) = async_channel::unbounded();
    let interrupt = Arc::new(AtomicBool::new(false));
    let bridge = Arc::new(Bridge::new(event_tx));
    let handle = EngineHandle {
        requests: request_tx,
        interrupt: interrupt.clone(),
        bridge: bridge.clone(),
    };

    if takes_stdout {
        // Text written straight to the process's stdout or stderr, by a plugin
        // or a nushell warning, joins the running Entry's output.
        let sink = Arc::downgrade(&bridge);
        crate::stdio::set_sink(move |text| {
            if let Some(bridge) = sink.upgrade() {
                bridge.emit(
                    Block {
                        id: bridge.block_id(),
                        body: Body::Text(crate::ansi::parse(&text)),
                        value: None,
                    },
                    true,
                );
            }
        });
    }

    thread::Builder::new()
        .name("jake-engine".into())
        .stack_size(ENGINE_STACK_BYTES)
        .spawn(move || {
            let mut session = match start(interrupt, bridge.clone()) {
                Ok(session) => session,
                Err(err) => {
                    log::error!("nushell failed to start: {err:#}");
                    bridge.send(EngineEvent::Failed(format!("{err:#}")));
                    return;
                }
            };
            while let Ok(request) = request_rx.recv() {
                match request {
                    Request::Eval {
                        entry,
                        source,
                        history,
                        commandline,
                    } => session.evaluate(entry, &source, history, commandline.as_ref()),
                    Request::Restore(snapshot) => session.restore(&snapshot),
                    Request::Shutdown => break,
                }
            }
        })?;

    Ok((handle, event_rx))
}

/// A Session without the user's config, and the channel it sends events on,
/// emptied of its startup events.
#[cfg(test)]
fn test_session(
    load_std_lib: bool,
    interrupt: Arc<AtomicBool>,
) -> (run::Session, async_channel::Receiver<EngineEvent>) {
    let (sender, receiver) = async_channel::unbounded();
    let session = run::Session::boot(
        BootOptions {
            load_user_config: false,
            load_std_lib,
            use_history: false,
        },
        None,
        interrupt,
        Arc::new(Bridge::new(sender)),
    )
    .expect("boot without user config");
    while receiver.try_recv().is_ok() {}
    (session, receiver)
}

/// As [`test_session`], for tests that start from its snapshot.
#[cfg(test)]
pub(crate) fn test_snapshot_with_events() -> (Snapshot, async_channel::Receiver<EngineEvent>) {
    let (session, receiver) = test_session(true, Arc::default());
    (session.snapshot(), receiver)
}

/// A Session without the user's config.
#[cfg(test)]
pub(crate) fn test_snapshot() -> Snapshot {
    test_snapshot_with_events().0
}

/// The Table `nuon` (a NUON literal) is drawn as.
#[cfg(test)]
pub(crate) fn test_table(nuon: &str) -> crate::model::Table {
    let snapshot = test_snapshot();
    let value = nuon::from_nuon(nuon, None).expect("nuon parses");
    match crate::format::Formatter::new(&snapshot.engine_state, &snapshot.stack, None).body(&value)
    {
        Some(crate::model::Body::Table(table)) => table,
        Some(_) | None => panic!("`{nuon}` is not a table"),
    }
}

/// The Session without the user's config after each of `sources` ran as
/// an Entry, and as it was before the last one.
#[cfg(test)]
pub(crate) fn test_snapshots_after(sources: &[&str]) -> (Snapshot, Snapshot) {
    let (mut session, _receiver) = test_session(true, Arc::default());
    let mut before = session.snapshot();
    for (index, source) in sources.iter().enumerate() {
        before = session.snapshot();
        session.run_entry(EntryId(index as u64 + 1), source);
    }
    (session.snapshot(), before)
}
