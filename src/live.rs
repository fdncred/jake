//! Live Entries: an Entry's pipeline run again on a timer or when files
//! change, on a copy of the Session as it was when the Entry ran. Nothing
//! a rerun does reaches the Session: not its history, hooks, `$ans`,
//! environment or directory.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use nu_engine::eval_block_with_early_return;
use nu_parser::{FlatShape, flatten_block, parse};
use nu_protocol::ast::Block;
use nu_protocol::debugger::WithoutDebug;
use nu_protocol::engine::{EngineState, Stack, StateWorkingSet};
use nu_protocol::{PipelineData, PipelineMetadata, Signals, Span, Value};

use crate::engine::{self, Snapshot};
use crate::format::{Formatter, base_value};
use crate::model::Body;
use crate::stages::StageError;

/// When a Live Entry runs again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trigger {
    /// This long after its last run ended.
    Every(Duration),
    /// When a file in its directory changes.
    FilesChange,
}

impl Trigger {
    /// The intervals the Live menu offers.
    pub const INTERVALS: [Duration; 5] = [
        Duration::from_secs(1),
        Duration::from_secs(2),
        Duration::from_secs(5),
        Duration::from_secs(10),
        Duration::from_secs(30),
    ];

    /// How the menu and the Live bar name it, such as `every 2s`.
    pub fn label(self) -> String {
        match self {
            Self::Every(interval) => format!("every {}s", interval.as_secs()),
            Self::FilesChange => "when files here change".to_string(),
        }
    }
}

/// The commands that wait for an answer, which no Live Entry may run.
const ASKS: [&str; 4] = ["input", "input list", "input listen", "explore"];

/// Whether `source` calls a command that waits for an answer. Only calls
/// written in `source` itself are seen, not ones inside custom commands.
pub fn asks_for_input(engine_state: &EngineState, source: &str) -> bool {
    let mut working_set = StateWorkingSet::new(engine_state);
    let block = parse(&mut working_set, None, source.as_bytes(), false);
    flatten_block(&working_set, &block)
        .iter()
        .any(|(_, shape)| {
            matches!(shape, FlatShape::InternalCall(decl)
            if ASKS.contains(&working_set.get_decl(*decl).name()))
        })
}

/// What one run produced.
pub struct Ran {
    /// The pipeline's whole result.
    pub value: Arc<Value>,
    /// How it is drawn, if there is anything to draw.
    pub body: Option<Body>,
}

/// A pipeline parsed once and run as often as asked, each time on a fresh
/// copy of the Session it was parsed in.
pub struct Rerun {
    engine_state: EngineState,
    stack: Stack,
    block: Arc<Block>,
}

impl Rerun {
    /// Parses `source` in a copy of `snapshot`.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The Session as the Entry first ran in it.
    /// * `source` - The pipeline, without a trailing `table`, which would
    ///   turn its result into text.
    /// * `cancel` - Set to stop a run.
    ///
    /// # Errors
    ///
    /// Returns an error when `source` does not parse.
    pub fn new(
        snapshot: &Snapshot,
        source: &str,
        cancel: Arc<AtomicBool>,
    ) -> Result<Self, StageError> {
        let mut engine_state = snapshot.engine_state.as_ref().clone();
        engine_state.set_signals(Signals::new(cancel));
        let (block, delta) = {
            let mut working_set = StateWorkingSet::new(&engine_state);
            let block = parse(&mut working_set, Some("live"), source.as_bytes(), false);
            if let Some(error) = working_set.parse_errors.first() {
                return Err(StageError::Parse(error.to_string()));
            }
            (block, working_set.render())
        };
        // Merged once, so running again and again does not grow the copy.
        engine_state.merge_delta(delta)?;
        Ok(Self {
            engine_state,
            // Captured, so nothing counts as reaching the screen.
            stack: snapshot.stack.as_ref().clone().capture_all(),
            block,
        })
    }

    /// Runs the pipeline once, with nothing it prints or sends reaching the
    /// Transcript, and keeps all of its result, as the Entry's first run did.
    ///
    /// # Arguments
    ///
    /// * `metadata` - The first run's metadata, which carries its `table`
    ///   flags. Without it, this run's own is used, such as `ls`'s, which
    ///   colors file names.
    ///
    /// # Errors
    ///
    /// Returns the pipeline's error, or `Interrupted` once `cancel` is set.
    pub fn run(&self, metadata: Option<&PipelineMetadata>) -> Result<Ran, StageError> {
        let mut stack = self.stack.clone();
        engine::muted(|| {
            let data = eval_block_with_early_return::<WithoutDebug>(
                &self.engine_state,
                &mut stack,
                &self.block,
                PipelineData::empty(),
            )?
            .body;
            let own = data.metadata_ref().cloned();
            let value = data.into_value(Span::unknown())?;
            if let Value::Error { error, .. } = value {
                return Err(StageError::Shell(*error));
            }
            let value = base_value(&value)?.unwrap_or(value);
            let body = Formatter::new(&self.engine_state, &stack, metadata.or(own.as_ref()))
                .result(&value);
            Ok(Ran {
                value: Arc::new(value),
                body,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use nu_protocol::ShellError;

    use super::*;
    use crate::engine::test_snapshot;

    #[test]
    fn reruns_start_fresh_and_leave_the_session_alone() {
        let snapshot = test_snapshot();
        let rerun = Rerun::new(
            &snapshot,
            "$env.LIVE_TEST = ($env.LIVE_TEST? | default 0) + 1; $env.LIVE_TEST",
            Arc::new(AtomicBool::new(false)),
        )
        .expect("parses");

        let first = rerun.run(None).expect("runs");
        let second = rerun.run(None).expect("runs");

        assert_eq!(first.value.as_int().ok(), Some(1));
        assert_eq!(second.value.as_int().ok(), Some(1));
        assert!(
            snapshot
                .stack
                .get_env_var(&snapshot.engine_state, "LIVE_TEST")
                .is_none()
        );
    }

    #[test]
    fn definitions_are_kept_for_every_run() {
        let snapshot = test_snapshot();
        let rerun = Rerun::new(
            &snapshot,
            "def twice [n: int] { $n * 2 }; twice 4",
            Arc::new(AtomicBool::new(false)),
        )
        .expect("parses");

        let runs: Vec<Option<i64>> = (0..2)
            .map(|_| rerun.run(None).ok().and_then(|ran| ran.value.as_int().ok()))
            .collect();

        assert_eq!(runs, [Some(8), Some(8)]);
    }

    #[test]
    fn a_cancelled_rerun_stops() {
        let snapshot = test_snapshot();
        let cancel = Arc::new(AtomicBool::new(false));
        let rerun = Rerun::new(&snapshot, "loop { }", cancel.clone()).expect("parses");

        cancel.store(true, Ordering::Relaxed);
        let result = rerun.run(None);

        assert!(matches!(
            result,
            Err(StageError::Shell(ShellError::Interrupted { .. }))
        ));
    }

    #[test]
    fn the_whole_result_is_kept() {
        let snapshot = test_snapshot();
        let rerun = Rerun::new(
            &snapshot,
            "1..20000 | each { $in }",
            Arc::new(AtomicBool::new(false)),
        )
        .expect("parses");

        let ran = rerun.run(None).expect("runs");

        assert_eq!(ran.value.as_list().map(<[Value]>::len).ok(), Some(20000));
    }

    #[test]
    fn parse_errors_are_reported() {
        let snapshot = test_snapshot();

        let result = Rerun::new(&snapshot, "ls |", Arc::new(AtomicBool::new(false)));

        assert!(matches!(result, Err(StageError::Parse(_))));
    }

    #[test]
    fn input_commands_are_found() {
        let engine_state = &test_snapshot().engine_state;

        let asking = ["input", "ls | get name | input list", "ls | explore"];
        let quiet = ["ls", "'input' | str length", "help input"];

        for source in asking {
            assert!(asks_for_input(engine_state, source), "{source}");
        }
        for source in quiet {
            assert!(!asks_for_input(engine_state, source), "{source}");
        }
    }

    #[test]
    fn triggers_are_labeled() {
        assert_eq!(Trigger::Every(Duration::from_secs(2)).label(), "every 2s");
        assert_eq!(Trigger::FilesChange.label(), "when files here change");
    }
}
