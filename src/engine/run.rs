//! Running Entries: parse, hooks, evaluation, `$ans`, and streaming the
//! output to the UI as blocks.

use std::io::BufRead;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use anyhow::Result;
use nu_cmd_base::hook;
use nu_engine::command_prelude::*;
use nu_engine::eval_block_with_early_return;
use nu_parser::parse;
use nu_protocol::debugger::WithoutDebug;
use nu_protocol::engine::{PromptContents, StateWorkingSet};
use nu_protocol::{
    ByteStream, ByteStreamType, HistoryFileFormat, ListStream, OutDest, PipelineMetadata, Signals,
    format_cli_error,
};
use reedline::{
    FileBackedHistory, History, HistoryItem, HistoryItemId, HistoryTimestamp, SearchDirection,
    SearchQuery, SqliteBackedHistory,
};

use super::boot::{self, BootOptions};
use super::commands::{add_table_text, opens_as_text, table_lines};
use super::{
    Bridge, Commandline, EngineEvent, Finished, Prompt, Ready, Restored, Snapshot, Status, prompt,
    terminal, wraps_nushell,
};
use crate::ansi;
use crate::format::{ColumnSet, Formatter};
use crate::frame;
use crate::model::{Block, BlockId, Body, EntryId, TableRequest};

/// Items a streaming table collects before it shows them.
const BATCH_ITEMS: usize = 1000;
/// The longest a streaming block waits before it shows what it has.
const BATCH_INTERVAL: Duration = Duration::from_millis(50);

/// One window's nushell session, owned by the engine thread.
pub(crate) struct Session {
    engine_state: EngineState,
    stack: Stack,
    bridge: Arc<Bridge>,
    history: Option<Box<dyn History>>,
    /// The machine's name, which history entries record.
    hostname: Option<String>,
    /// The Block that shows the running Entry's result, once there is one.
    result: Option<BlockId>,
    /// Whether jake turned `rm.always_trash` on over the config's `false`,
    /// so turning the setting off gives the config its own value back.
    forced_trash: bool,
    /// What the current prompt shows for the parts nothing sets.
    fallback_prompt: PromptContents,
}

impl Session {
    /// Starts the session and tells the UI it is ready.
    ///
    /// # Errors
    ///
    /// Fails when the engine cannot be built; see [`boot::boot`].
    pub(crate) fn boot(
        options: BootOptions,
        start_in: Option<&Path>,
        interrupt: Arc<AtomicBool>,
        bridge: Arc<Bridge>,
    ) -> Result<Self> {
        let mut stack = Stack::new();
        let engine_state = boot::boot(&options, start_in, interrupt, bridge.clone(), &mut stack)?;
        Ok(Self::new(engine_state, stack, bridge).start(options.use_history))
    }

    /// Starts a session on a copy of another's snapshot, as it was then,
    /// and tells the UI it is ready. It gets its own interrupt flag and job
    /// table, so Stop and `job list` are its own, and jake's commands find
    /// its Bridge through the job table. `stor`, plugin processes and
    /// files are the same ones the first session has.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The session to start from.
    /// * `interrupt` - Set to stop what this session runs.
    /// * `bridge` - Where this session's events go.
    /// * `use_history` - Whether to read and write `nu`'s history file.
    pub(crate) fn branch(
        snapshot: &Snapshot,
        interrupt: Arc<AtomicBool>,
        bridge: Arc<Bridge>,
        use_history: bool,
    ) -> Self {
        Self::copy(snapshot, interrupt, bridge).start(use_history)
    }

    /// A copy of `snapshot`'s session with its own interrupt flag and job
    /// table, through which jake's commands find `bridge`.
    fn copy(snapshot: &Snapshot, interrupt: Arc<AtomicBool>, bridge: Arc<Bridge>) -> Self {
        let mut engine_state = snapshot.engine_state.as_ref().clone();
        engine_state.set_signals(Signals::new(interrupt));
        engine_state.jobs = Arc::default();
        Bridge::register_branch(&engine_state, &bridge);
        Self::new(engine_state, snapshot.stack.as_ref().clone(), bridge)
    }

    /// The session around a built engine.
    fn new(engine_state: EngineState, stack: Stack, bridge: Arc<Bridge>) -> Self {
        Self {
            engine_state,
            stack,
            bridge,
            history: None,
            hostname: None,
            result: None,
            forced_trash: false,
            fallback_prompt: PromptContents::default(),
        }
    }

    /// Tells the UI the session is ready, then reads history for it. The
    /// UI can draw the prompt meanwhile, and the history arrives before
    /// anything runs.
    fn start(mut self, use_history: bool) -> Self {
        self.announce(|prompt, snapshot, cwd| {
            EngineEvent::Ready(Box::new(Ready {
                prompt,
                snapshot,
                cwd,
                nu_version: boot::nu_version(),
            }))
        });
        if use_history {
            self.hostname = sysinfo::System::host_name().ok();
            let history = self.open_history();
            self.bridge.send(EngineEvent::History(history));
        }
        self
    }

    /// Draws the prompt for the session as it now is and sends the event
    /// `event` makes of it, the session and the working directory.
    fn announce(&mut self, event: impl FnOnce(Prompt, Snapshot, String) -> EngineEvent) {
        let prompt = self.prepare_prompt();
        let sent = event(prompt.clone(), self.snapshot(), self.cwd());
        self.bridge.send(sent);
        self.send_newer_prompt(&prompt);
    }

    /// Runs one Entry as typing it at the prompt does.
    #[cfg(test)]
    pub(crate) fn run_entry(&mut self, entry: EntryId, source: &str) {
        self.evaluate(entry, source, true, None);
    }

    /// Makes a kept Session the Session again and draws the prompt for it.
    /// What lives outside the Session, such as files, `stor`, background
    /// jobs and plugin processes, stays as it is.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The Session as it was, such as before an Entry ran.
    pub(crate) fn restore(&mut self, snapshot: &Snapshot) {
        self.engine_state = snapshot.engine_state.as_ref().clone();
        self.stack = snapshot.stack.as_ref().clone();
        self.result = None;
        self.engine_state.reset_signals();
        self.announce(|prompt, snapshot, cwd| {
            EngineEvent::Restored(Box::new(Restored {
                prompt,
                snapshot,
                cwd,
            }))
        });
    }

    /// Runs one Entry from start to finish, as one turn of `nu`'s REPL loop.
    ///
    /// # Arguments
    ///
    /// * `entry` - The id the UI gave it.
    /// * `source` - The pipeline text.
    /// * `history` - Whether it joins the history, which an Entry run again
    ///   in its place does not.
    /// * `handed` - The prompt's text and caret for `commandline`, when a
    ///   keybinding runs `source` as a host command. `None` hands an empty
    ///   line, as `nu` does for a line typed at its prompt.
    pub(super) fn evaluate(
        &mut self,
        entry: EntryId,
        source: &str,
        history: bool,
        handed: Option<&Commandline>,
    ) {
        self.bridge.set_entry(entry);
        self.result = None;
        self.apply_trash();
        self.engine_state.reset_signals();
        let saved = if history {
            self.save_history(source)
        } else {
            None
        };
        if let Err(err) =
            hook::eval_pre_execution_hooks(&mut self.engine_state, &mut self.stack, source)
        {
            self.report(&err);
        }
        let empty = Commandline {
            text: String::new(),
            caret: 0,
            accept: false,
        };
        let handed = handed.unwrap_or(&empty);
        self.hand_commandline(handed);

        let started = Instant::now();
        self.engine_state.capture_repl_last_result = true;
        let outcome = self.eval(source);
        let source_span = crate::origin::entry_span(&self.engine_state, source);
        self.engine_state.capture_repl_last_result = false;
        let status = match outcome {
            Ok(Parsed::Ran) => {
                self.stack.set_last_exit_code(0, Span::unknown());
                Status::Done
            }
            Ok(Parsed::Invalid) => {
                self.stack.set_last_exit_code(1, Span::unknown());
                Status::Failed
            }
            Err(ShellError::Exit { code, .. }) => {
                self.bridge.send(EngineEvent::Quit(code));
                Status::Done
            }
            Err(err) => {
                let interrupted = matches!(err, ShellError::Interrupted { .. });
                self.report(&err);
                self.stack.set_last_error(&err);
                if interrupted {
                    Status::Interrupted
                } else if matches!(err, ShellError::NonZeroExitCode { .. }) {
                    Status::Done
                } else {
                    Status::Failed
                }
            }
        };
        let duration = started.elapsed();
        self.stack.add_env_var(
            "CMD_DURATION_MS".into(),
            Value::string(duration.as_millis().to_string(), Span::unknown()),
        );
        self.stack
            .snapshot_ans_repl_metadata(&self.engine_state, duration, source);

        // What the next turn of `nu`'s loop does first: keep `cd` and `$env`
        // changes, then run the hooks that draw the next prompt.
        if let Err(err) = self.engine_state.merge_env(&mut self.stack) {
            self.report(&err);
        }
        self.engine_state.reset_signals();
        let prompt = self.prepare_prompt();
        let commandline = self.take_commandline(handed);

        let exit_code = self
            .stack
            .get_env_var(&self.engine_state, "LAST_EXIT_CODE")
            .and_then(|value| value.as_int().ok())
            .unwrap_or(0);
        if let Some(id) = saved {
            self.finish_history(id, duration, exit_code);
        }
        let finished = Finished {
            entry,
            status,
            exit_code,
            duration,
            cwd: self.cwd(),
            prompt: prompt.clone(),
            snapshot: self.snapshot(),
            result: self.result.take(),
            source: source_span,
            commandline,
        };
        self.bridge.send(EngineEvent::Finished(Box::new(finished)));
        self.send_newer_prompt(&prompt);
    }

    /// Puts `handed` in the line `commandline` reads. `nu` hands a typed
    /// line an empty one, since its line editor clears on Enter, and a host
    /// command the prompt as it stands.
    fn hand_commandline(&self, handed: &Commandline) {
        // A lock poisoned by a command that panicked holding it is left as
        // it is: nothing jake does here needs it.
        if let Ok(mut repl) = self.engine_state.repl_state.lock() {
            repl.buffer.clone_from(&handed.text);
            repl.cursor_pos = handed.caret;
            repl.selection = None;
            repl.accept = false;
        }
    }

    /// What `commandline edit` and its kin, run by the Entry or the hooks
    /// that drew the next prompt, made of the line `handed` was. Empties
    /// the line, as `nu` does before its next prompt.
    ///
    /// # Returns
    ///
    /// `None` when they left `handed` as it was.
    fn take_commandline(&self, handed: &Commandline) -> Option<Commandline> {
        let mut repl = self.engine_state.repl_state.lock().ok()?;
        let changed = repl.buffer != handed.text
            || repl.cursor_pos != handed.caret
            || repl.selection.is_some()
            || repl.accept;
        let commandline = changed.then(|| Commandline {
            text: std::mem::take(&mut repl.buffer),
            caret: repl.cursor_pos,
            accept: repl.accept,
        });
        repl.buffer.clear();
        repl.cursor_pos = 0;
        repl.selection = None;
        repl.accept = false;
        commandline
    }

    /// Sends the prompt again if a background job changed it since `sent`
    /// was drawn. Its own repaint may have reached the UI before `sent`
    /// did, and been replaced by it.
    fn send_newer_prompt(&self, sent: &Prompt) {
        let latest = prompt::latest(&self.engine_state, &self.fallback_prompt);
        if latest != *sent {
            self.bridge.send(EngineEvent::Prompt(Box::new(latest)));
        }
    }

    /// Parses and evaluates `source`, sending its output as it comes.
    fn eval(&mut self, source: &str) -> Result<Parsed, ShellError> {
        let (block, delta) = {
            let mut working_set = StateWorkingSet::new(&self.engine_state);
            let block = parse(
                &mut working_set,
                Some(crate::origin::ENTRY_FILE),
                source.as_bytes(),
                false,
            );
            if let Some(report) = first_error(Some(&self.stack), &working_set) {
                self.emit_error(&report);
                return Ok(Parsed::Invalid);
            }
            (block, working_set.render())
        };
        self.engine_state.merge_delta(delta)?;

        let data = eval_block_with_early_return::<WithoutDebug>(
            &self.engine_state,
            &mut self.stack,
            &block,
            PipelineData::empty(),
        )?;
        self.engine_state.merge_deletions(&mut self.stack);

        // `$ans` itself must not overwrite `$ans.last`.
        let engine_state = &self.engine_state;
        let bare_ans = nu_protocol::block_is_bare_last_result_with(&block, &mut |id| {
            engine_state.get_block(id).as_ref()
        });
        self.display(data.body, !bare_ans)?;
        Ok(Parsed::Ran)
    }

    /// Sends a pipeline's result to the UI, as `nu` prints it.
    fn display(&mut self, data: PipelineData, store_ans: bool) -> Result<(), ShellError> {
        match data {
            PipelineData::Empty => Ok(()),
            PipelineData::Value(value, metadata) => {
                if let Value::Error { error, .. } = value {
                    return Err(*error);
                }
                // The Block shows a custom value's base value, or a
                // dataframe's first rows, while `$ans` keeps the custom
                // value, so `$ans | query db` still works.
                let (shown, custom, frame) =
                    match frame::shown(&self.engine_state, &mut self.stack, &value)? {
                        Some((base, frame)) => (Arc::new(base), Some(value), frame),
                        None => (Arc::new(value), None, None),
                    };
                let body = Formatter::new(&self.engine_state, &self.stack, metadata.as_ref())
                    .result(&shown);
                if let Some(mut body) = body {
                    frame::attach(&mut body, frame);
                    add_table_text(
                        &self.bridge,
                        &self.engine_state,
                        &mut self.stack,
                        &mut body,
                        &shown,
                    )?;
                    let id = self.bridge.block_id();
                    self.result = Some(id);
                    self.bridge.emit(
                        Block {
                            id,
                            body,
                            value: Some(shown.clone()),
                        },
                        false,
                    );
                }
                if store_ans {
                    let ans = custom.unwrap_or_else(|| Value::clone(&shown));
                    self.store_ans(ans, metadata);
                }
                Ok(())
            }
            PipelineData::ListStream(stream, metadata) => {
                let value = self.stream_list(stream, metadata.as_ref())?;
                if store_ans {
                    self.store_ans(value, metadata);
                }
                Ok(())
            }
            PipelineData::ByteStream(stream, metadata)
                if stream.type_() == ByteStreamType::Binary =>
            {
                let span = stream.span();
                let value = Value::binary(stream.into_bytes()?, span);
                self.display(PipelineData::value(value, metadata), false)
            }
            PipelineData::ByteStream(stream, metadata) => {
                self.result = self.stream_bytes(stream, metadata)?;
                Ok(())
            }
        }
    }

    /// Shows a list as it streams: the first rows right away, then more in
    /// batches. A list that opens as Text shows once it is whole, unless it
    /// takes long enough that its rows are worth seeing first. Returns the
    /// whole list.
    fn stream_list(
        &mut self,
        stream: ListStream,
        metadata: Option<&PipelineMetadata>,
    ) -> Result<Value, ShellError> {
        let span = stream.span();
        let request = TableRequest::from_metadata(metadata);
        let text = opens_as_text(&self.bridge, &request);
        let formatter = Formatter::new(&self.engine_state, &self.stack, metadata);
        let block = self.bridge.block_id();
        let mut columns = ColumnSet::default();
        let mut shown_columns = 0;
        let mut all = Vec::new();
        let mut batch = Vec::new();
        // A `Cell` so the loop can read it while `flush` holds it to set.
        let started = std::cell::Cell::new(false);
        let mut last_flush = Instant::now();

        let mut flush = |batch: &mut Vec<Value>, all: &mut Vec<Value>, columns: &mut ColumnSet| {
            if batch.is_empty() {
                return;
            }
            let rows = formatter.rows(batch, columns, all.len());
            if started.get() {
                let new_columns = (columns.len() != shown_columns).then(|| columns.columns());
                self.bridge.send(EngineEvent::AppendRows {
                    entry: self.bridge.entry(),
                    block,
                    columns: new_columns,
                    rows,
                });
            } else {
                let table = formatter.list_table(columns.clone(), rows);
                self.bridge.emit(
                    Block {
                        id: block,
                        body: Body::Table(table),
                        value: None,
                    },
                    false,
                );
                started.set(true);
            }
            shown_columns = columns.len();
            all.append(batch);
        };

        for value in stream {
            if let Value::Error { error, .. } = value {
                flush(&mut batch, &mut all, &mut columns);
                return Err(*error);
            }
            batch.push(value);
            // Text needs the whole list, so a list that opens as Text only
            // streams its rows when it is slow.
            if last_flush.elapsed() >= BATCH_INTERVAL || !text && batch.len() >= BATCH_ITEMS {
                flush(&mut batch, &mut all, &mut columns);
                last_flush = Instant::now();
            }
        }
        if started.get() {
            flush(&mut batch, &mut all, &mut columns);
        } else {
            all.append(&mut batch);
        }
        drop(flush);
        let started = started.get();

        let table = (!started && !all.is_empty()).then(|| {
            let rows = formatter.rows(&all, &mut columns, 0);
            formatter.list_table(columns, rows)
        });
        drop(formatter);
        if started || table.is_some() {
            self.result = Some(block);
        }
        let value = Value::list(all, span);
        let lines = if text && !value.is_empty() {
            let width = self.bridge.table_width();
            Some(table_lines(
                &self.engine_state,
                &mut self.stack,
                &request,
                width,
                PipelineData::value(value.clone(), metadata.cloned()),
            )?)
        } else {
            None
        };
        match table {
            Some(mut table) => {
                table.text = lines;
                self.bridge.emit(
                    Block {
                        id: block,
                        body: Body::Table(table),
                        value: Some(Arc::new(value.clone())),
                    },
                    false,
                );
            }
            None if started => {
                let entry = self.bridge.entry();
                self.bridge.send(EngineEvent::BlockValue {
                    entry,
                    block,
                    value: Arc::new(value.clone()),
                });
                if let Some(lines) = lines {
                    self.bridge.send(EngineEvent::BlockText {
                        entry,
                        block,
                        lines,
                    });
                }
            }
            None => {}
        }
        Ok(value)
    }

    /// Shows a byte stream of text line by line as it arrives. Returns the
    /// Block that shows it, if any.
    fn stream_bytes(
        &self,
        stream: ByteStream,
        metadata: Option<PipelineMetadata>,
    ) -> Result<Option<BlockId>, ShellError> {
        let span = stream.span();
        let markdown = crate::model::is_markdown(metadata.as_ref());
        let Some(reader) = stream.reader() else {
            return Ok(None);
        };
        let mut reader = std::io::BufReader::new(reader);
        let block = self.bridge.block_id();
        let mut started = false;
        let mut pending = String::new();
        let mut last_flush = Instant::now();
        let mut line = Vec::new();
        let mut send = |pending: &mut String| {
            if pending.is_empty() {
                return;
            }
            let lines = ansi::parse(pending);
            pending.clear();
            if started {
                self.bridge.send(EngineEvent::AppendLines {
                    entry: self.bridge.entry(),
                    block,
                    lines,
                });
            } else {
                let body = match markdown {
                    true => Body::Markdown(lines),
                    false => Body::Text(lines),
                };
                self.bridge.emit(
                    Block {
                        id: block,
                        body,
                        value: None,
                    },
                    false,
                );
                started = true;
            }
        };
        loop {
            line.clear();
            let read = reader.read_until(b'\n', &mut line).map_err(|err| {
                ShellError::Io(nu_protocol::shell_error::io::IoError::new(err, span, None))
            })?;
            if read == 0 {
                break;
            }
            pending.push_str(&String::from_utf8_lossy(&line));
            if last_flush.elapsed() >= BATCH_INTERVAL {
                send(&mut pending);
                last_flush = Instant::now();
            }
        }
        send(&mut pending);
        Ok(started.then_some(block))
    }

    /// Keeps the result as `$ans`, without the `table` flags it was drawn
    /// with: `$ans` shows as a plain value.
    fn store_ans(&mut self, value: Value, mut metadata: Option<PipelineMetadata>) {
        if let Some(metadata) = metadata.as_mut() {
            metadata.custom.remove(TableRequest::METADATA_KEY);
            metadata
                .custom
                .remove(crate::chart::ChartRequest::METADATA_KEY);
            metadata
                .custom
                .remove(crate::model::ExploreRequest::METADATA_KEY);
        }
        let budget = self
            .stack
            .get_config(&self.engine_state)
            .max_last_result_size_bytes();
        self.stack.set_last_result(value, metadata, budget);
    }

    /// Shows an error as `nu` reports it, unless `display_errors` hides it.
    fn report(&self, error: &ShellError) {
        let config = self.stack.get_config(&self.engine_state);
        if !config.display_errors.should_show(error) {
            return;
        }
        let working_set = StateWorkingSet::new(&self.engine_state);
        let report = format_cli_error(
            Some(&self.stack),
            &working_set,
            error,
            Some("nu::shell::error"),
        );
        self.emit_error(&report);
    }

    fn emit_error(&self, report: &str) {
        self.bridge.emit(
            Block {
                id: self.bridge.block_id(),
                body: Body::Error(ansi::parse(report.trim_end())),
                value: None,
            },
            false,
        );
    }

    /// Turns `rm.always_trash` on while the setting asks for it, and back
    /// off once it doesn't, if it was jake that turned it on. Runs before
    /// each Entry, since an Entry may assign `$env.config` anew.
    fn apply_trash(&mut self) {
        let wanted = self.bridge.always_trash();
        let configured = self.engine_state.get_config().rm.always_trash;
        if wanted != configured && (wanted || self.forced_trash) {
            boot::set_always_trash(&mut self.engine_state, wanted);
            self.forced_trash = wanted;
        }
    }

    /// `env_change` and `pre_prompt` hooks, which run before each prompt.
    fn prepare_prompt(&mut self) -> Prompt {
        // Before the hooks too, which may build prompt pieces themselves.
        boot::force_color(&mut self.engine_state);
        prompt::begin(&self.engine_state);
        let env_change = self.engine_state.get_config().hooks.env_change.clone();
        if let Err(err) =
            hook::eval_env_change_hook(&env_change, &mut self.engine_state, &mut self.stack)
        {
            self.report(&err);
        }
        if let Err(err) = hook::eval_pre_prompt_hooks(&mut self.engine_state, &mut self.stack) {
            self.report(&err);
        }
        if let Err(err) = self.engine_state.merge_env(&mut self.stack) {
            self.report(&err);
        }
        boot::force_color(&mut self.engine_state);
        // So the Probes made from the Session while the next Entry is typed
        // see it too.
        self.apply_trash();
        self.fallback_prompt = prompt::fallback(&self.engine_state, &self.stack);
        prompt::update(
            &self.engine_state,
            &self.stack,
            &self.bridge,
            &self.fallback_prompt,
        )
    }

    pub(crate) fn snapshot(&self) -> Snapshot {
        Snapshot {
            engine_state: Arc::new(self.engine_state.clone()),
            stack: Arc::new(self.stack.clone()),
        }
    }

    fn cwd(&self) -> String {
        self.engine_state
            .cwd(Some(&self.stack))
            .map(|path| path.display().to_string())
            .unwrap_or_default()
    }

    /// Opens the history file `nu` uses, so both share one history. Returns
    /// its commands, oldest first, up to the config's `max_size`.
    fn open_history(&mut self) -> Vec<crate::history::Record> {
        let (Some(config), Some(path)) = (
            self.engine_state.history_config(),
            self.engine_state.history_path(),
        ) else {
            return Vec::new();
        };
        let history: Result<Box<dyn History>, _> = match config.file_format {
            HistoryFileFormat::Sqlite => SqliteBackedHistory::with_file(path, None, None)
                .map(|history| Box::new(history) as Box<dyn History>),
            HistoryFileFormat::Plaintext => FileBackedHistory::with_file(
                usize::try_from(config.max_size).unwrap_or(10_000),
                path,
            )
            .map(|history| Box::new(history) as Box<dyn History>),
        };
        let history = match history {
            Ok(history) => history,
            Err(err) => {
                log::error!("could not open the history file: {err}");
                return Vec::new();
            }
        };
        let mut query = SearchQuery::everything(SearchDirection::Backward, None);
        query.limit = (config.max_size > 0).then_some(config.max_size);
        let items = match history.search(query) {
            Ok(items) => items,
            Err(err) => {
                log::error!("could not read the history file: {err}");
                Vec::new()
            }
        };
        self.history = Some(history);
        crate::history::records(items.into_iter().rev())
    }

    /// Records `source` in history with when, where and on which machine it
    /// ran, as `nu` does. Returns the entry's id when the history file can
    /// take the rest later (SQLite can; plain text cannot).
    fn save_history(&mut self, source: &str) -> Option<HistoryItemId> {
        let config = self.engine_state.history_config()?;
        let history = self.history.as_mut()?;
        if source.trim().is_empty() || (config.ignore_space_prefixed && source.starts_with(' ')) {
            return None;
        }
        let item = HistoryItem {
            start_timestamp: Some(HistoryTimestamp::now()),
            hostname: self.hostname.clone(),
            cwd: self
                .engine_state
                .cwd(Some(&self.stack))
                .ok()
                .map(|cwd| cwd.to_string_lossy().into_owned()),
            ..HistoryItem::from_command_line(source)
        };
        let saved = match history.save(item) {
            Ok(saved) => saved.id,
            Err(err) => {
                log::error!("could not save to the history file: {err}");
                None
            }
        };
        if let Err(err) = history.sync() {
            log::error!("could not sync the history file: {err}");
        }
        saved.filter(|_| config.file_format == HistoryFileFormat::Sqlite)
    }

    /// Adds how long an Entry took and its exit code to its history entry.
    fn finish_history(&mut self, id: HistoryItemId, duration: Duration, exit_code: i64) {
        let Some(history) = self.history.as_mut() else {
            return;
        };
        let finished = history.update(id, &|item| HistoryItem {
            duration: Some(duration),
            exit_status: Some(exit_code),
            ..item
        });
        if let Err(err) = finished {
            log::error!("could not finish the history entry: {err}");
        }
    }
}

/// How a script run away from the Transcript ended. Errors are already
/// shown by then.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// It ran to the end.
    Done,
    /// It failed to parse or with an error.
    Failed,
    /// Stop ended it.
    Stopped,
}

/// A copy of a Session that runs a script away from the Transcript. Its
/// Bridge is its own, so what the script prints, its errors and its result
/// go to the receiver of the channel it was made with.
pub(crate) struct Detached {
    session: Session,
}

impl Detached {
    /// Copies `snapshot`'s Session, with a job table of its own so its
    /// commands find its Bridge rather than the window's.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The Session to copy.
    /// * `interrupt` - Set to stop what runs.
    /// * `events` - Where its Blocks go.
    pub(crate) fn new(
        snapshot: &Snapshot,
        interrupt: Arc<AtomicBool>,
        events: async_channel::Sender<EngineEvent>,
    ) -> Self {
        Self {
            session: Session::copy(snapshot, interrupt, Arc::new(Bridge::new(events))),
        }
    }

    /// The Bridge its commands send to.
    pub(crate) fn bridge(&self) -> Arc<Bridge> {
        self.session.bridge.clone()
    }

    /// Its engine, to merge a parse into.
    pub(crate) fn engine_state_mut(&mut self) -> &mut EngineState {
        &mut self.session.engine_state
    }

    /// Its stack, to set the environment a script expects.
    pub(crate) fn stack_mut(&mut self) -> &mut Stack {
        &mut self.session.stack
    }

    /// Runs `block`, whose parse is already merged, and shows its result as
    /// `nu` prints a script's.
    pub(crate) fn run_block(&mut self, block: &nu_protocol::ast::Block) -> Ending {
        let session = &mut self.session;
        let result = eval_block_with_early_return::<WithoutDebug>(
            &session.engine_state,
            &mut session.stack,
            block,
            PipelineData::empty(),
        )
        .and_then(|data| session.display(data.body, false));
        self.ending(result)
    }

    /// Parses and runs `source`, such as the call of a script's `main`.
    pub(crate) fn run_source(&mut self, source: &str) -> Ending {
        match self.session.eval(source) {
            Ok(Parsed::Ran) => Ending::Done,
            Ok(Parsed::Invalid) => Ending::Failed,
            Err(err) => self.ending(Err(err)),
        }
    }

    fn ending(&self, result: Result<(), ShellError>) -> Ending {
        match result {
            Ok(()) => Ending::Done,
            Err(ShellError::Interrupted { .. }) => Ending::Stopped,
            Err(err) => {
                self.session.report(&err);
                Ending::Failed
            }
        }
    }
}

/// The first parse or compile error in `working_set`, as `nu` reports it.
pub(crate) fn first_error(stack: Option<&Stack>, working_set: &StateWorkingSet) -> Option<String> {
    let parse_error = working_set.parse_errors.first();
    let compile_error = working_set.compile_errors.first();
    let error = parse_error
        .map(|error| error as &dyn miette::Diagnostic)
        .or(compile_error.map(|error| error as &dyn miette::Diagnostic))?;
    Some(format_cli_error(stack, working_set, error, None))
}

/// Whether an Entry's source parsed and ran.
enum Parsed {
    /// It ran; errors while running come back as `Err` instead.
    Ran,
    /// A parse or compile error, already shown.
    Invalid,
}

/// `run-external`, which jake runs in a pseudo-terminal when its output goes
/// to the screen, so colors, progress bars and full-screen programs work.
/// When its output goes anywhere else, nushell's own command runs it.
#[derive(Clone)]
pub(crate) struct External {
    pub(crate) inner: Box<dyn Command>,
    pub(crate) bridge: Arc<Bridge>,
}

impl Command for External {
    wraps_nushell!();

    fn pipe_redirection(&self) -> (Option<OutDest>, Option<OutDest>) {
        self.inner.pipe_redirection()
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        if let Some(recorder) = crate::effects::recorder(engine_state) {
            return Err(crate::effects::stop_at_external(
                &recorder,
                engine_state,
                stack,
                call,
            ));
        }
        if terminal::to_screen(engine_state, stack) {
            let bridge = Bridge::of(engine_state, &self.bridge);
            terminal::run(&bridge, engine_state, stack, call, input)
        } else {
            self.inner.run(engine_state, stack, call, input)
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::atomic::Ordering;

    use super::super::test_session;
    use super::*;
    use crate::model::Paint;

    /// A session as `nu -n` starts, and the events it sends.
    fn session() -> (Session, async_channel::Receiver<EngineEvent>) {
        test_session(true, Arc::default())
    }

    pub(crate) fn events(receiver: &async_channel::Receiver<EngineEvent>) -> Vec<EngineEvent> {
        std::iter::from_fn(|| receiver.try_recv().ok()).collect()
    }

    pub(crate) fn finished(events: &[EngineEvent]) -> &Finished {
        events
            .iter()
            .find_map(|event| match event {
                EngineEvent::Finished(finished) => Some(finished.as_ref()),
                _ => None,
            })
            .expect("a Finished event")
    }

    #[test]
    fn commandline_reads_an_empty_line_while_an_entry_runs() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "$env.SEEN = (commandline)");
        events(&receiver);
        session.run_entry(EntryId(2), "$env.SEEN");
        let events = events(&receiver);

        assert_eq!(finished(&events).status, Status::Done);
        assert_eq!(
            session
                .stack
                .get_env_var(&session.engine_state, "SEEN")
                .and_then(|seen| seen.as_str().ok()),
            Some("")
        );
    }

    #[test]
    fn a_pre_execution_hook_reads_the_entry_it_runs_before() {
        let (mut session, receiver) = session();
        session.run_entry(
            EntryId(1),
            "$env.config.hooks.pre_execution = [{|| $env.SEEN = (commandline) }]",
        );
        events(&receiver);

        session.run_entry(EntryId(2), "1 + 1");
        events(&receiver);

        assert_eq!(
            session
                .stack
                .get_env_var(&session.engine_state, "SEEN")
                .and_then(|seen| seen.as_str().ok()),
            Some("1 + 1")
        );
    }

    #[test]
    fn a_host_command_reads_and_changes_the_prompts_line() {
        let (mut session, receiver) = session();
        let handed = Commandline {
            text: "ls".into(),
            caret: 2,
            accept: false,
        };

        session.evaluate(
            EntryId(1),
            "$env.SEEN = (commandline); commandline edit --insert ' -a'",
            false,
            Some(&handed),
        );
        let events = events(&receiver);

        assert_eq!(
            finished(&events).commandline,
            Some(Commandline {
                text: "ls -a".into(),
                caret: 5,
                accept: false,
            })
        );
        assert_eq!(
            session
                .stack
                .get_env_var(&session.engine_state, "SEEN")
                .and_then(|seen| seen.as_str().ok()),
            Some("ls")
        );
    }

    #[test]
    fn a_host_command_that_leaves_the_line_changes_nothing_and_one_that_clears_it_does() {
        let (mut session, receiver) = session();
        let handed = Commandline {
            text: "ls".into(),
            caret: 1,
            accept: false,
        };
        let mut run = |source: &str| {
            session.evaluate(EntryId(1), source, false, Some(&handed));
            finished(&events(&receiver)).commandline.clone()
        };

        let untouched = run("1 + 1");
        let cleared = run("commandline edit --replace ''");

        assert_eq!(untouched, None);
        assert_eq!(
            cleared,
            Some(Commandline {
                text: String::new(),
                caret: 0,
                accept: false,
            })
        );
    }

    #[test]
    fn commandline_edit_leaves_its_line_for_the_next_prompt() {
        let (mut session, receiver) = session();
        let mut run = |source: &str| {
            session.run_entry(EntryId(1), source);
            finished(&events(&receiver)).commandline.clone()
        };

        let untouched = run("commandline | str length");
        let inserted = run("commandline edit --insert 'ls | length'");
        let moved = run("commandline edit --replace abc; commandline set-cursor 1");
        let accepted = run("commandline edit --replace pwd --accept");

        assert_eq!(untouched, None);
        assert_eq!(
            inserted,
            Some(Commandline {
                text: "ls | length".into(),
                caret: 11,
                accept: false,
            })
        );
        assert_eq!(
            moved,
            Some(Commandline {
                text: "abc".into(),
                caret: 1,
                accept: false,
            })
        );
        assert_eq!(
            accepted.map(|line| (line.text, line.accept)),
            Some(("pwd".into(), true))
        );
    }

    #[test]
    fn a_session_starts_in_the_folder_it_is_given_when_there_is_one() {
        let start = |start_in: Option<&Path>| {
            let (sender, _receiver) = async_channel::unbounded();
            let options = BootOptions {
                load_user_config: false,
                load_std_lib: false,
                use_history: false,
            };
            let bridge = Arc::new(Bridge::new(sender));
            let session = Session::boot(options, start_in, Arc::default(), bridge)
                .expect("boot without user config");
            let snapshot = session.snapshot();
            snapshot
                .engine_state
                .cwd(Some(&snapshot.stack))
                .expect("a working directory")
                .as_std_path()
                .to_path_buf()
        };
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");

        assert_eq!(start(Some(&folder)), folder);
        // The process's own folder, which other tests may change meanwhile.
        let missing = folder.join("no such folder");
        assert_ne!(start(Some(&missing)), missing);
    }

    /// Port 1 refuses the connection, which comes after TLS is set up.
    #[test]
    fn https_gets_as_far_as_connecting() {
        let (mut session, receiver) = session();

        session.run_entry(
            EntryId(1),
            "try { http get https://127.0.0.1:1 } catch {|error|
                if $error.msg =~ 'crypto provider' { error make $error.msg } }",
        );

        assert_eq!(finished(&events(&receiver)).status, Status::Done);
    }

    #[test]
    fn no_std_lib_leaves_the_standard_library_out() {
        let (mut with_std, with_std_events) = test_session(true, Arc::default());
        let (mut without_std, without_std_events) = test_session(false, Arc::default());

        with_std.run_entry(EntryId(1), "use std/assert");
        without_std.run_entry(EntryId(1), "use std/assert");

        assert_eq!(finished(&events(&with_std_events)).status, Status::Done);
        assert_eq!(
            finished(&events(&without_std_events)).status,
            Status::Failed
        );
    }

    #[test]
    fn without_startup_files_config_conversions_and_lib_dirs_are_still_seeded() {
        let (mut session, receiver) = test_session(false, Arc::default());

        session.run_entry(
            EntryId(1),
            r#"$env.config.table.mode = "light"
            $env.ENV_CONVERSIONS.JAKE_TEST = { from_string: {|s| $s} to_string: {|v| $v} }
            if ($NU_LIB_DIRS | is-empty) { error make { msg: "no NU_LIB_DIRS" } }"#,
        );

        assert_eq!(finished(&events(&receiver)).status, Status::Done);
    }

    #[test]
    fn the_prompt_comes_from_config_and_a_legacy_variable_still_wins() {
        let (mut session, receiver) = session();

        session.run_entry(
            EntryId(1),
            r#"$env.config.prompt.left = "configured"; $env.config.prompt.indicator = {|| "I> " }"#,
        );
        let configured = session.prepare_prompt();
        session.run_entry(EntryId(2), r#"$env.PROMPT_COMMAND = "legacy""#);
        let legacy = session.prepare_prompt();

        let _ = events(&receiver);
        assert_eq!(crate::model::plain_text(&configured.left), "configured");
        assert_eq!(crate::model::plain_text(&[configured.indicator]), "I> ");
        assert_eq!(crate::model::plain_text(&legacy.left), "legacy");
    }

    #[test]
    fn without_startup_files_the_prompt_is_the_directory_and_the_time() {
        for load_std_lib in [true, false] {
            let (mut session, receiver) = test_session(load_std_lib, Arc::default());

            // Absolute, since Sessions in other tests move the process's
            // working directory, where this one starts.
            session.run_entry(
                EntryId(1),
                concat!("cd '", env!("CARGO_MANIFEST_DIR"), "/src'"),
            );

            let events = events(&receiver);
            let prompt = &finished(&events).prompt;
            let left = crate::model::plain_text(&prompt.left);
            assert_eq!(
                std::path::Path::new(&left).file_name(),
                Some("src".as_ref())
            );
            assert_eq!(prompt.left[0][0].style.fg, Some(Paint::Ansi(10)));
            // Such as `12/10/2026 06:33:03 PM`.
            let right = crate::model::plain_text(&prompt.right);
            let shape = right.replace(|c: char| c.is_ascii_digit(), "0");
            assert!(
                ["00/00/0000 00:00:00 AM", "00/00/0000 00:00:00 PM"].contains(&shape.as_str()),
                "not a date and time: {right:?}"
            );
            assert_eq!(prompt.right[0][0].style.fg, Some(Paint::Ansi(5)));
        }
    }

    #[test]
    fn the_prompt_without_startup_files_follows_the_color_setting() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "$env.config.use_ansi_coloring = false");

        let events = events(&receiver);
        let prompt = &finished(&events).prompt;
        assert_eq!(prompt.left[0][0].style.fg, None);
        assert_eq!(prompt.right[0][0].style.fg, None);
    }

    #[test]
    fn the_time_in_the_prompt_is_not_mistaken_for_a_push() {
        let (mut session, receiver) = session();
        let drawn = session.prepare_prompt();

        std::thread::sleep(Duration::from_millis(1100));
        session.send_newer_prompt(&drawn);

        assert!(events(&receiver).is_empty());
    }

    #[test]
    fn colors_stay_on_after_config_changes() {
        let (mut session, receiver) = session();
        // `auto` would otherwise read the parent's CLICOLOR, which may be on.
        session
            .engine_state
            .add_env_var("CLICOLOR".into(), Value::string("0", Span::unknown()));

        session.run_entry(
            EntryId(1),
            r#"$env.config.table.mode = "light"
            $env.config.prompt.left = {|| config use-colors | into string }
            if not (config use-colors) { error make { msg: "colors off" } }"#,
        );

        let events = events(&receiver);
        let finished = finished(&events);
        assert_eq!(finished.status, Status::Done);
        assert_eq!(crate::model::plain_text(&finished.prompt.left), "true");
    }

    #[test]
    fn hooks_see_colors_on_after_config_is_replaced() {
        let (mut session, receiver) = session();
        session
            .engine_state
            .add_env_var("CLICOLOR".into(), Value::string("0", Span::unknown()));

        session.run_entry(
            EntryId(1),
            r#"$env.config = ($env.config | merge {
                use_ansi_coloring: auto
                hooks: { pre_prompt: [{|| $env.HOOK_COLORS = (config use-colors) }] }
                prompt: { left: {|| $env.HOOK_COLORS | into string } }
            })"#,
        );

        let events = events(&receiver);
        let finished = finished(&events);
        assert_eq!(finished.status, Status::Done);
        assert_eq!(crate::model::plain_text(&finished.prompt.left), "true");
    }

    #[test]
    fn a_background_job_can_repaint_the_prompt() {
        let (mut session, receiver) = session();

        session.run_entry(
            EntryId(1),
            r#"job spawn { sleep 100ms; commandline set-prompt "pushed" --right "late" } | ignore"#,
        );

        let pushed = (0..100)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(20));
                events(&receiver).into_iter().find_map(|event| match event {
                    EngineEvent::Prompt(prompt) => Some(prompt),
                    _ => None,
                })
            })
            .expect("the job's prompt within two seconds");
        assert_eq!(crate::model::plain_text(&pushed.left), "pushed");
        assert_eq!(crate::model::plain_text(&pushed.right), "late");
    }

    #[test]
    fn a_table_value_becomes_a_table_block() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "[[a b]; [1 2] [3 4]]");

        let events = events(&receiver);
        assert_eq!(tables(&events)[0].rows.len(), 2);
        assert_eq!(finished(&events).status, Status::Done);
    }

    #[test]
    fn print_output_and_value_arrive_in_order() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "print hi; print there; 42");

        assert_eq!(texts(&events(&receiver)), ["hi", "there", "42"]);
    }

    #[test]
    fn finished_names_the_block_with_the_result_not_printed_output() {
        let (mut session, receiver) = session();
        let block_ids = |events: &[EngineEvent]| -> Vec<BlockId> {
            events
                .iter()
                .filter_map(|event| match event {
                    EngineEvent::Block { block, .. } => Some(block.id),
                    _ => None,
                })
                .collect()
        };

        session.run_entry(EntryId(1), "print hi; [1 2]");
        let with_value = events(&receiver);
        session.run_entry(EntryId(2), "[1 2] | each { $in }");
        let streamed = events(&receiver);
        session.run_entry(EntryId(3), "print hi");
        let printed_only = events(&receiver);

        assert_eq!(
            finished(&with_value).result,
            block_ids(&with_value).last().copied()
        );
        assert_eq!(
            finished(&streamed).result,
            block_ids(&streamed).last().copied()
        );
        assert_eq!(finished(&printed_only).result, None);
    }

    #[test]
    fn parse_errors_are_reported_as_error_blocks() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "let x = ");

        let events = events(&receiver);
        assert!(events.iter().any(|event| matches!(
            event,
            EngineEvent::Block {
                block: Block {
                    body: Body::Error(_),
                    ..
                },
                ..
            }
        )));
        assert_eq!(finished(&events).exit_code, 1);
    }

    #[test]
    fn env_and_cd_persist_between_entries() {
        let (mut session, receiver) = session();
        let dir = std::env::temp_dir();

        session.run_entry(
            EntryId(1),
            &format!("cd '{}'; $env.JAKE_T = 5", dir.display()),
        );
        let _ = events(&receiver);
        session.run_entry(EntryId(2), "$env.JAKE_T + 1");

        let events = events(&receiver);
        let canonical = dir.canonicalize().expect("temp dir exists");
        assert_eq!(
            std::path::Path::new(&finished(&events).cwd)
                .canonicalize()
                .ok(),
            Some(canonical)
        );
        assert_eq!(texts(&events), ["6"]);
    }

    #[test]
    fn a_branch_shows_what_it_runs_in_its_own_window_only() {
        let (mut first, first_events) = session();
        first.run_entry(EntryId(1), "def greet [] { print 'hi' }");
        drop(events(&first_events));
        let (sender, branch_events) = async_channel::unbounded();
        let interrupt = Arc::new(AtomicBool::new(false));
        let mut branch = Session::branch(
            &first.snapshot(),
            interrupt.clone(),
            Arc::new(Bridge::new(sender)),
            false,
        );

        // A custom command made before the branch, closures on other
        // threads, and a background job all print.
        branch.run_entry(
            EntryId(2),
            "greet; [1 2] | par-each { print $in } | ignore; \
             job spawn { print 'job' } | ignore; sleep 300ms",
        );

        let printed = texts(&events(&branch_events));
        for expected in ["hi", "1", "2", "job"] {
            assert!(
                printed.iter().any(|text| text == expected),
                "{expected} in {printed:?}"
            );
        }
        assert!(events(&first_events).is_empty());
        let flag = branch.engine_state.signals().interrupt_flag();
        assert!(flag.is_some_and(|flag| Arc::ptr_eq(&flag, &interrupt)));
    }

    #[test]
    fn a_restored_session_forgets_what_ran_after_it() {
        let (mut session, receiver) = session();
        session.run_entry(EntryId(1), "let kept = 1; def greet [] { 'hi' }");
        let before = session.snapshot();
        session.run_entry(
            EntryId(2),
            "let kept = 2; $env.JAKE_REWIND = 'set'; def greet [] { 'changed' }",
        );

        session.restore(&before);
        session.run_entry(
            EntryId(3),
            "[$kept, (greet), ($env.JAKE_REWIND? | default 'unset')]",
        );

        let events = events(&receiver);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::Restored(_)))
        );
        assert!(events.iter().any(|event| matches!(
            event,
            EngineEvent::Block { block: Block { value: Some(value), .. }, .. }
                if value.as_ref()
                    == &Value::test_list(vec![
                        Value::test_int(1),
                        Value::test_string("hi"),
                        Value::test_string("unset"),
                    ])
        )));
    }

    #[test]
    fn an_edited_entry_run_again_changes_what_later_entries_read() {
        let (mut session, receiver) = session();
        session.run_entry(EntryId(1), "let x = 2");
        session.run_entry(EntryId(2), "$x * 10");
        let _ = events(&receiver);

        session.evaluate(EntryId(1), "let x = 5", false, None);
        session.evaluate(EntryId(2), "$x * 10", false, None);

        let events = events(&receiver);
        let texts: Vec<(EntryId, String)> = events
            .iter()
            .filter_map(|event| match event {
                EngineEvent::Block {
                    entry,
                    block:
                        Block {
                            body: Body::Text(lines),
                            ..
                        },
                    ..
                } => Some((*entry, crate::model::plain_text(lines))),
                _ => None,
            })
            .collect();
        assert_eq!(texts, vec![(EntryId(2), "50".to_string())]);
        assert_eq!(finished(&events).entry, EntryId(1));
    }

    #[test]
    fn ans_holds_the_last_value() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "$env.config.max_last_result_size = 1mb");
        session.run_entry(EntryId(1), "[1 2 3]");
        session.run_entry(EntryId(2), "$ans.last | math sum");

        assert_eq!(texts(&events(&receiver)), ["6"]);
    }

    #[test]
    fn a_database_shows_its_tables_while_ans_keeps_the_database() {
        let (mut session, receiver) = session();
        session.run_entry(EntryId(1), "$env.config.max_last_result_size = 1mb");
        session.run_entry(
            EntryId(2),
            "stor create -t jake_shown -c {a: int}; stor insert -t jake_shown -d {a: 7}; stor open",
        );
        session.run_entry(
            EntryId(3),
            "$ans.last | query db 'select a from jake_shown' | get 0.a",
        );

        let events = events(&receiver);
        let shown = events.iter().find_map(|event| match event {
            EngineEvent::Block {
                block:
                    Block {
                        body: Body::Table(_),
                        value: Some(value),
                        ..
                    },
                ..
            } => Some(value.clone()),
            _ => None,
        });
        let tables = shown.and_then(|value| value.as_record().ok().map(|record| record.len()));
        assert!(tables.is_some_and(|count| count >= 1), "{tables:?}");
        assert!(
            texts(&events).contains(&"7".to_string()),
            "{:?}",
            texts(&events)
        );
    }

    #[test]
    fn streams_send_rows_before_they_end() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "1..3 | each {|i| sleep 60ms; {i: $i} }");

        let events = events(&receiver);
        let appended = events
            .iter()
            .filter(|event| matches!(event, EngineEvent::AppendRows { .. }))
            .count();
        assert!(appended >= 1, "expected streamed batches");
        assert!(
            events
                .iter()
                .any(|event| matches!(event, EngineEvent::BlockValue { .. }))
        );
    }

    #[test]
    fn term_size_reports_the_grid() {
        let (mut session, receiver) = session();
        session.bridge.grid.store(
            super::super::pack_grid(132, 43),
            std::sync::atomic::Ordering::Relaxed,
        );

        session.run_entry(EntryId(1), "term size | $'($in.columns)x($in.rows)'");

        assert_eq!(texts(&events(&receiver)), ["132x43"]);
    }

    #[test]
    fn exit_asks_the_ui_to_quit() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "exit 3");

        assert!(
            events(&receiver)
                .iter()
                .any(|event| matches!(event, EngineEvent::Quit(3)))
        );
    }

    /// The final text of every program that ran in a terminal.
    fn terminal_output(events: &[EngineEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                EngineEvent::TerminalExited { lines, .. } => Some(crate::model::plain_text(lines)),
                _ => None,
            })
            .collect()
    }

    /// The table bodies the events carried.
    pub(crate) fn tables(events: &[EngineEvent]) -> Vec<&crate::model::Table> {
        events
            .iter()
            .filter_map(|event| match event {
                EngineEvent::Block {
                    block:
                        Block {
                            body: Body::Table(table),
                            ..
                        },
                    ..
                } => Some(table),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn table_at_the_end_keeps_its_flags_for_the_drawn_table() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "[[a b]; [1 {x: 1}]] | table -e -i 3");

        let events = events(&receiver);
        let tables = tables(&events);
        assert_eq!(tables.len(), 1);
        let table = tables[0];
        assert!(table.request.expand);
        assert!(table.text.is_none(), "drawn by default");
        assert_eq!(table.display_text(0, 0), "3");
        let inner = table.expanded(0, 2).expect("`b` drawn inside its cell");
        assert_eq!(inner.display_text(0, 0), "x");
    }

    #[test]
    fn flags_only_text_can_show_open_the_table_as_text() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "[[a]; [1]] | table -t basic");

        let events = events(&receiver);
        let text = tables(&events)[0]
            .text
            .as_deref()
            .map(crate::model::plain_text)
            .expect("text from the start");
        assert!(text.contains("| a |"), "{text}");
    }

    #[test]
    fn a_streamed_list_opens_as_text_in_one_block() {
        let (mut session, receiver) = session();

        session.run_entry(
            EntryId(1),
            "[[a]; [1] [2]] | each {|row| $row } | table -t basic",
        );

        let events = events(&receiver);
        let tables = tables(&events);
        assert_eq!(tables.len(), 1);
        assert!(tables[0].text.is_some());
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, EngineEvent::BlockText { .. }))
        );
    }

    #[test]
    fn a_slow_stream_is_drawn_first_and_gets_its_text_at_the_end() {
        let (mut session, receiver) = session();

        session.run_entry(
            EntryId(1),
            "1..2 | each {|i| sleep 300ms; {a: $i} } | table -t basic",
        );

        let events = events(&receiver);
        let text = events
            .iter()
            .find_map(|event| match event {
                EngineEvent::BlockText { lines, .. } => Some(crate::model::plain_text(lines)),
                _ => None,
            })
            .expect("the text once the stream ends");
        assert!(text.contains("| a |"), "{text}");
        assert!(
            tables(&events)[0].text.is_none(),
            "rows drawn while streaming"
        );
    }

    #[test]
    fn table_list_still_lists_themes() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "[[a]; [1]] | table --list");

        let events = events(&receiver);
        let themes = tables(&events)[0];
        assert!(
            (0..themes.rows.len()).any(|row| themes.display_text(row, 1) == "rounded"),
            "{:?}",
            themes.header_texts()
        );
    }

    #[test]
    fn the_setting_opens_every_table_as_text() {
        let (mut session, receiver) = session();
        session.bridge.text_tables.store(true, Ordering::Relaxed);

        session.run_entry(EntryId(1), "[[a]; [1]]");

        let events = events(&receiver);
        assert!(tables(&events)[0].text.is_some());
    }

    #[test]
    fn table_text_is_as_wide_as_its_content() {
        let (mut session, receiver) = session();

        session.run_entry(
            EntryId(1),
            "[{a: ('' | fill -c x -w 400)}] | table | ansi strip | lines | get 1 | str length -g",
        );

        let width: usize = texts(&events(&receiver))[0].parse().expect("a number");
        assert!(width > 400, "{width}");
    }

    #[test]
    fn the_trash_setting_sends_rm_to_the_trash_until_turned_off() {
        let (mut session, receiver) = session();
        let read = "$env.config.rm.always_trash | into string";

        session.bridge.always_trash.store(true, Ordering::Relaxed);
        session.run_entry(EntryId(1), read);
        let trashing = session.engine_state.get_config().rm.always_trash;
        session.bridge.always_trash.store(false, Ordering::Relaxed);
        session.run_entry(EntryId(2), read);

        assert!(trashing);
        assert!(!session.engine_state.get_config().rm.always_trash);
        assert_eq!(texts(&events(&receiver)), vec!["true", "false"]);
    }

    #[test]
    fn the_trash_setting_off_leaves_the_config_its_own_trash() {
        let (mut session, _receiver) = session();
        boot::set_always_trash(&mut session.engine_state, true);

        session.run_entry(EntryId(1), "1");

        assert!(session.engine_state.get_config().rm.always_trash);
    }

    #[test]
    fn the_table_width_setting_limits_table_text() {
        let (mut session, receiver) = session();
        session.bridge.table_width.store(40, Ordering::Relaxed);

        session.run_entry(
            EntryId(1),
            "[{a: ('' | fill -c x -w 400)}] | table | ansi strip | lines | get 1 | str length -g",
        );

        let width: usize = texts(&events(&receiver))[0].parse().expect("a number");
        assert!(width <= 40, "{width}");
    }

    #[test]
    fn chart_at_the_end_tags_the_table_and_passes_through_elsewhere() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "[[a b]; [x 1]] | chart bar --y b");
        let tagged = events(&receiver);
        session.run_entry(EntryId(2), "[1 2] | chart | length");
        let piped = events(&receiver);
        session.run_entry(EntryId(3), "[1] | chart pie");
        let unknown = events(&receiver);

        let request =
            crate::chart::ChartRequest::from_metadata(tables(&tagged)[0].metadata.as_deref());
        assert_eq!(
            request,
            Some(crate::chart::ChartRequest {
                kind: Some("bar".into()),
                x: None,
                y: Some("b".into()),
            })
        );
        assert_eq!(texts(&piped), ["2"]);
        assert_eq!(finished(&unknown).status, Status::Failed);
    }

    #[test]
    fn table_in_a_pipeline_still_returns_text() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "[[a]; [1]] | table -e | describe");
        session.run_entry(EntryId(2), "[[a]; [1]] | each { table } | describe");
        session.run_entry(EntryId(3), "[[a]; [1]] | table -e | str length | describe");

        let texts = texts(&events(&receiver));
        assert!(texts[0].starts_with("string"), "{texts:?}");
        assert!(texts[1].starts_with("list<string>"), "{texts:?}");
        assert_eq!(texts[2], "int");
    }

    #[test]
    fn ans_forgets_the_flags_a_table_was_drawn_with() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "[[a]; [1]] | table -t basic");
        session.run_entry(EntryId(2), "$ans");

        let events = events(&receiver);
        let tables = tables(&events);
        assert_eq!(tables.len(), 2);
        assert_eq!(*tables[1].request, TableRequest::default());
        assert!(tables[1].text.is_none());
    }

    pub(crate) fn texts(events: &[EngineEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match event {
                EngineEvent::Block {
                    block:
                        Block {
                            body: Body::Text(lines),
                            ..
                        },
                    ..
                } => Some(crate::model::plain_text(lines)),
                _ => None,
            })
            .collect()
    }

    /// `script` run by the platform's shell, as a nushell external call.
    fn shell(script: &str) -> String {
        if cfg!(windows) {
            format!("^cmd /d /c '{script}'")
        } else {
            format!("^sh -c '{script}'")
        }
    }

    /// A program that copies its stdin to its stdout, line by line.
    const CAT: &str = if cfg!(windows) { "^sort" } else { "^cat" };

    #[test]
    fn history_records_where_when_and_how_an_entry_ran() {
        let (mut session, receiver) = session();
        session.engine_state.history_enabled = true;
        let mut config = session.engine_state.get_config().as_ref().clone();
        config.history.file_format = HistoryFileFormat::Sqlite;
        session.engine_state.set_config(config);
        session.history = Some(Box::new(
            SqliteBackedHistory::in_memory().expect("an in-memory history"),
        ));

        let failing = shell("exit 1");
        session.run_entry(EntryId(1), &failing);

        let _ = events(&receiver);
        let history = session.history.as_ref().expect("history stays open");
        let items = history
            .search(SearchQuery::everything(SearchDirection::Backward, None))
            .expect("search history");
        let [item] = items.as_slice() else {
            panic!("one history item, not {}", items.len());
        };
        assert_eq!(item.command_line, failing);
        assert_eq!(item.exit_status, Some(1));
        assert!(item.start_timestamp.is_some());
        assert!(item.cwd.is_some());
        assert!(item.duration.is_some());
    }

    #[test]
    fn externals_shown_on_screen_run_in_a_terminal() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "^echo shown; do { ^echo nested }");

        let events = events(&receiver);
        assert_eq!(terminal_output(&events), ["shown", "nested"]);
        assert_eq!(finished(&events).status, Status::Done);
    }

    #[test]
    fn externals_feeding_a_pipeline_or_variable_do_not() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), "let x = (^echo kept); $x");
        session.run_entry(EntryId(2), "^echo piped | str upcase");

        let events = events(&receiver);
        assert!(terminal_output(&events).is_empty());
        assert_eq!(texts(&events), ["kept", "PIPED"]);
    }

    #[test]
    fn redirected_stderr_keeps_an_external_out_of_the_terminal() {
        let (mut session, receiver) = session();

        session.run_entry(
            EntryId(1),
            &format!("{} e>| str upcase", shell("echo err>&2")),
        );

        let events = events(&receiver);
        assert!(terminal_output(&events).is_empty());
        assert_eq!(texts(&events), ["ERR"]);
    }

    #[test]
    fn pipeline_input_reaches_a_terminal_program() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), &format!("'from nu' | {CAT}"));

        assert_eq!(terminal_output(&events(&receiver)), ["from nu"]);
    }

    #[test]
    fn a_failing_terminal_program_sets_the_exit_code() {
        let (mut session, receiver) = session();

        session.run_entry(EntryId(1), &shell("exit 4"));

        let events = events(&receiver);
        let finished = finished(&events);
        assert_eq!(finished.exit_code, 4);
        assert_eq!(finished.status, Status::Done);
    }
}
