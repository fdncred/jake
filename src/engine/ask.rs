//! jake's `input`, `input list` and `explore`. The first two ask the UI and
//! wait for its answer; `explore` marks its input for the explorer and
//! does not wait, since the Transcript keeps it for as long as it is wanted.
//!
//! `input` and `input list` wrap nushell's own commands and keep their
//! signatures and help, so scripts and config written for `nu` parse the
//! same. `explore` lives in a crate of `nu`'s own that jake does not use,
//! so jake's takes the same flags.

use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, SyncSender};
use std::time::Duration;

use nu_engine::{ClosureEval, command_prelude::*, get_columns};
use nu_protocol::PipelineMetadata;
use nu_protocol::shell_error::generic::GenericError;

use super::{Bridge, EngineEvent};
use crate::ask::{Answer, Case, Choices, LineQuestion, PickQuestion, Question, picked_value};
use crate::model::{ExploreRequest, TableRequest};

/// How often a waiting command looks for Stop.
const POLL: Duration = Duration::from_millis(50);

/// Where an Ask Block's answer goes. Dropping it unanswered stops the
/// command that asked.
#[derive(Debug)]
pub struct Reply(SyncSender<Answer>);

impl Reply {
    /// Answers the question.
    ///
    /// # Arguments
    ///
    /// * `answer` - The answer.
    pub fn send(self, answer: Answer) {
        // The command may have been stopped meanwhile; then nobody waits.
        let _ = self.0.send(answer);
    }
}

/// A generic error at `span`.
fn error(message: impl Into<String>, label: impl Into<String>, span: Span) -> ShellError {
    ShellError::Generic(GenericError::new(message.into(), label.into(), span))
}

/// Shows `question` in the running Entry and waits for the answer.
///
/// # Errors
///
/// Fails when nobody can answer: in a background job, or in a pipeline
/// jake runs again on its own. Returns `Interrupted` when Stop ends the
/// wait, or when the Ask Block goes away unanswered.
fn ask(
    bridge: &Bridge,
    engine_state: &EngineState,
    question: Question,
    span: Span,
) -> Result<Answer, ShellError> {
    if super::muted_here() || crate::effects::in_probe(engine_state) {
        return Err(error(
            "nobody can answer here",
            "a pipeline jake runs again on its own cannot ask for input",
            span,
        ));
    }
    if engine_state.is_background_job() {
        return Err(error(
            "nobody can answer here",
            "a background job cannot ask for input",
            span,
        ));
    }
    // One answer, so the sender never waits.
    let (reply, answers) = mpsc::sync_channel(1);
    bridge.send(EngineEvent::Ask {
        entry: bridge.entry(),
        block: bridge.block_id(),
        question: Box::new(question),
        reply: Reply(reply),
    });
    loop {
        match answers.recv_timeout(POLL) {
            Ok(answer) => return Ok(answer),
            Err(RecvTimeoutError::Timeout) => engine_state.signals().check(&span)?,
            Err(RecvTimeoutError::Disconnected) => return Err(ShellError::Interrupted { span }),
        }
    }
}

/// Delegates everything but `run` to the wrapped nushell command.
macro_rules! wraps_nushell {
    () => {
        fn name(&self) -> &str {
            self.inner.name()
        }

        fn signature(&self) -> Signature {
            self.inner.signature()
        }

        fn description(&self) -> &str {
            self.inner.description()
        }

        fn extra_description(&self) -> &str {
            self.inner.extra_description()
        }

        fn search_terms(&self) -> Vec<&str> {
            self.inner.search_terms()
        }

        fn examples(&self) -> Vec<Example<'_>> {
            self.inner.examples()
        }
    };
}

/// `input`: a field in the Transcript.
#[derive(Clone)]
pub(super) struct Input {
    pub(super) inner: Box<dyn Command>,
    pub(super) bridge: Arc<Bridge>,
}

impl Command for Input {
    wraps_nushell!();

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        _input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let head = call.head;
        if let Some(until) =
            call.get_flag::<Spanned<String>>(engine_state, stack, "bytes-until-any")?
        {
            return Err(error(
                "jake reads whole answers, not bytes",
                "only a terminal sends keys one byte at a time",
                until.span,
            ));
        }
        let length = match call.get_flag::<Spanned<i64>>(engine_state, stack, "numchar")? {
            Some(numchar) => Some(
                usize::try_from(numchar.item)
                    .ok()
                    .filter(|&length| length > 0)
                    .ok_or_else(|| {
                        error(
                            "the number of characters must be positive",
                            "more than 0",
                            numchar.span,
                        )
                    })?,
            ),
            None => None,
        };
        let question = LineQuestion {
            prompt: call.opt(engine_state, stack, 0)?.unwrap_or_default(),
            default: call.get_flag(engine_state, stack, "default")?,
            hidden: length.is_some() || call.has_flag(engine_state, stack, "suppress-output")?,
            length,
        };
        match ask(
            &Bridge::of(engine_state, &self.bridge),
            engine_state,
            Question::Line(question.clone()),
            head,
        )? {
            Answer::Line(typed) => {
                Ok(Value::string(question.answer(&typed), head).into_pipeline_data())
            }
            Answer::Picked(_) | Answer::Cancelled => Err(ShellError::Interrupted { span: head }),
        }
    }
}

/// `input list`: a list to pick from in the Transcript.
#[derive(Clone)]
pub(super) struct InputList {
    pub(super) inner: Box<dyn Command>,
    pub(super) bridge: Arc<Bridge>,
}

/// How `input list --display` shows each value.
enum Display {
    Whole,
    Path(Vec<nu_protocol::ast::PathMember>),
    Closure(Box<ClosureEval>),
}

impl Display {
    fn text(&mut self, value: &Value, config: &nu_protocol::Config) -> String {
        let shown = match self {
            Self::Whole => None,
            Self::Path(members) => value
                .follow_cell_path(members)
                .ok()
                .map(|found| found.to_expanded_string(", ", config)),
            Self::Closure(closure) => closure
                .run_with_value(value.clone())
                .and_then(|data| data.into_value(Span::unknown()))
                .ok()
                .map(|found| found.to_expanded_string(", ", config)),
        };
        shown.unwrap_or_else(|| value.to_expanded_string(", ", config))
    }
}

/// `input list --case-sensitive`.
fn case(value: Option<Value>, config: &nu_protocol::Config) -> Result<Case, ShellError> {
    match value {
        None => Ok(Case::Smart),
        Some(Value::Bool { val: true, .. }) => Ok(Case::Sensitive),
        Some(Value::Bool { val: false, .. }) => Ok(Case::Insensitive),
        Some(Value::String { ref val, .. }) if val == "smart" => Ok(Case::Smart),
        Some(Value::String { ref val, .. }) if val == "true" => Ok(Case::Sensitive),
        Some(Value::String { ref val, .. }) if val == "false" => Ok(Case::Insensitive),
        Some(other) => Err(ShellError::InvalidValue {
            valid: "true, false, or 'smart'".to_string(),
            actual: other.to_abbreviated_string(config),
            span: other.span(),
        }),
    }
}

impl Command for InputList {
    wraps_nushell!();

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let head = call.head;
        let multi = call.has_flag(engine_state, stack, "multi")?;
        let index = call.has_flag(engine_state, stack, "index")?;
        let no_table = call.has_flag(engine_state, stack, "no-table")?;
        let display: Option<Value> = call.get_flag(engine_state, stack, "display")?;
        let config = stack.get_config(engine_state);
        let case = case(
            call.get_flag(engine_state, stack, "case-sensitive")?,
            &config,
        )?;
        let values: Vec<Value> = match input {
            PipelineData::ListStream(..)
            | PipelineData::Value(Value::List { .. } | Value::Range { .. }, ..) => {
                input.into_iter().collect()
            }
            PipelineData::Empty | PipelineData::Value(..) | PipelineData::ByteStream(..) => {
                return Err(ShellError::TypeMismatch {
                    err_message: "expected a list, a table, or a range".to_string(),
                    span: head,
                });
            }
        };
        engine_state.signals().check(&head)?;
        if values.is_empty() {
            return Err(ShellError::TypeMismatch {
                err_message: "expected a list or table, it can also be a problem with the \
                              inner type of your list."
                    .to_string(),
                span: head,
            });
        }
        let columns = if display.is_none() && !no_table {
            get_columns(&values)
        } else {
            Vec::new()
        };
        let rows: Vec<Vec<String>> = if columns.is_empty() {
            let mut display = match display {
                Some(Value::CellPath { val, .. }) => Display::Path(val.members),
                Some(Value::Closure { val, .. }) => Display::Closure(Box::new(
                    ClosureEval::try_new(engine_state, stack, *val, head)?,
                )),
                Some(_) | None => Display::Whole,
            };
            values
                .iter()
                .map(|value| vec![display.text(value, &config)])
                .collect()
        } else {
            values
                .iter()
                .map(|value| {
                    columns
                        .iter()
                        .map(|column| match value {
                            Value::Record { val, .. } => val
                                .get(column)
                                .map(|cell| cell.to_abbreviated_string(&config))
                                .unwrap_or_default(),
                            _ => String::new(),
                        })
                        .collect()
                })
                .collect()
        };
        let question = PickQuestion {
            prompt: call.opt(engine_state, stack, 0)?.unwrap_or_default(),
            choices: Choices::new(columns, rows),
            multi,
            fuzzy: call.has_flag(engine_state, stack, "fuzzy")?,
            case,
            per_column: call.has_flag(engine_state, stack, "per-column")?,
            footer: !call.has_flag(engine_state, stack, "no-footer")?,
        };
        let bridge = Bridge::of(engine_state, &self.bridge);
        let picked = match ask(&bridge, engine_state, Question::Pick(question), head)? {
            Answer::Picked(picked) => Some(picked),
            Answer::Cancelled | Answer::Line(_) => None,
        };
        Ok(picked_value(values, picked.as_deref(), multi, index, head).into_pipeline_data())
    }
}

/// `explore`: its input opens in the explorer, a table whose nested values
/// open in its place, with the way back above it.
#[derive(Clone)]
pub(super) struct Explore;

impl Command for Explore {
    fn name(&self) -> &str {
        "explore"
    }

    fn signature(&self) -> Signature {
        Signature::build("explore")
            .input_output_types(vec![(Type::Any, Type::Any)])
            .named(
                "head",
                SyntaxShape::Boolean,
                "Show or hide column headers (default true).",
                None,
            )
            .switch("index", "Show row indexes when viewing a list.", Some('i'))
            .switch(
                "tail",
                "Start with the viewport scrolled to the bottom.",
                Some('t'),
            )
            .switch(
                "peek",
                "When quitting, output the value of the cell the cursor was on.",
                Some('p'),
            )
            .category(Category::Viewers)
    }

    fn description(&self) -> &str {
        "Explore a value in jake's transcript, opening nested values in place."
    }

    fn extra_description(&self) -> &str {
        "Click a nested value to open it where the table was; the line above leads back. \
         Only at the end of a pipeline whose output reaches the screen; anywhere else the \
         input passes through unchanged. jake does not support --peek yet."
    }

    fn search_terms(&self) -> Vec<&str> {
        vec!["pager", "browse", "drill", "navigate", "view"]
    }

    fn examples(&self) -> Vec<Example<'_>> {
        vec![
            Example {
                description: "Explore the system host information record",
                example: "sys host | explore",
                result: None,
            },
            Example {
                description: "Explore the output of `ls` without column names",
                example: "ls | explore --head false",
                result: None,
            },
            Example {
                description: "Explore a list starting at its end, with row indexes",
                example: "history | explore --tail --index",
                result: None,
            },
        ]
    }

    fn run(
        &self,
        engine_state: &EngineState,
        stack: &mut Stack,
        call: &Call,
        input: PipelineData,
    ) -> Result<PipelineData, ShellError> {
        let head = call.head;
        if call.has_flag(engine_state, stack, "peek")? {
            return Err(error(
                "jake's explore cannot return a cell yet",
                "leave out --peek; `input list` returns the row you pick",
                call.get_flag_span(stack, "peek").unwrap_or(head),
            ));
        }
        if !super::terminal::to_screen(engine_state, stack) {
            return Ok(input);
        }
        let mut metadata: PipelineMetadata = input.metadata_ref().cloned().unwrap_or_default();
        let mut table = TableRequest::from_metadata(Some(&metadata));
        if call.has_flag(engine_state, stack, "index")? {
            table.index = Some(Value::bool(true, head));
        }
        if call.get_flag::<bool>(engine_state, stack, "head")? == Some(false) {
            table.no_headers = true;
        }
        let request = ExploreRequest {
            tail: call.has_flag(engine_state, stack, "tail")?,
        };
        // The explorer shows the whole value at once, so a stream is read
        // to its end here, where Stop can end it.
        let value = input.into_value(head)?;
        metadata
            .custom
            .insert(TableRequest::METADATA_KEY, table.into_value(head));
        metadata
            .custom
            .insert(ExploreRequest::METADATA_KEY, request.into_value(head));
        Ok(PipelineData::value(value, Some(metadata)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::engine::run::Session;
    use crate::engine::{BootOptions, Finished, Status};
    use crate::model::{Block, Body, EntryId, plain_text};

    /// A Session, its events, and the flag Stop sets.
    fn session() -> (
        Session,
        async_channel::Receiver<EngineEvent>,
        Arc<AtomicBool>,
    ) {
        let (sender, receiver) = async_channel::unbounded();
        let interrupt = Arc::new(AtomicBool::new(false));
        let session = Session::boot(
            BootOptions {
                load_user_config: false,
                load_std_lib: true,
                use_history: false,
            },
            interrupt.clone(),
            Arc::new(Bridge::new(sender)),
        )
        .expect("boot without user config");
        while receiver.try_recv().is_ok() {}
        (session, receiver, interrupt)
    }

    /// Runs `source`, handing its first question to `respond` on this
    /// thread while the pipeline waits on another.
    ///
    /// # Returns
    ///
    /// The question asked, if any, and the events after it.
    fn run_answering(
        source: &str,
        respond: impl FnOnce(Reply, &AtomicBool),
    ) -> (Option<Question>, Vec<EngineEvent>) {
        let (mut session, receiver, interrupt) = session();
        std::thread::scope(|scope| {
            scope.spawn(|| session.run_entry(EntryId(1), source));
            let mut respond = Some(respond);
            let mut asked = None;
            let mut events = Vec::new();
            while let Ok(event) = receiver.recv_blocking() {
                match event {
                    EngineEvent::Ask {
                        question, reply, ..
                    } => {
                        asked = Some(*question);
                        if let Some(respond) = respond.take() {
                            respond(reply, &interrupt);
                        }
                    }
                    EngineEvent::Finished(_) => {
                        events.push(event);
                        break;
                    }
                    other => events.push(other),
                }
            }
            (asked, events)
        })
    }

    fn texts(events: &[EngineEvent]) -> Vec<String> {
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
                } => Some(plain_text(lines)),
                _ => None,
            })
            .collect()
    }

    fn finished(events: &[EngineEvent]) -> &Finished {
        events
            .iter()
            .find_map(|event| match event {
                EngineEvent::Finished(finished) => Some(finished.as_ref()),
                _ => None,
            })
            .expect("a Finished event")
    }

    #[test]
    fn a_typed_answer_is_the_result() {
        let (asked, events) = run_answering("input 'Name: '", |reply, _| {
            reply.send(Answer::Line("ada".into()));
        });

        assert_eq!(
            asked,
            Some(Question::Line(LineQuestion {
                prompt: "Name: ".into(),
                ..LineQuestion::default()
            }))
        );
        assert_eq!(texts(&events), ["ada"]);
    }

    #[test]
    fn an_empty_answer_takes_the_default_and_numchar_hides_it() {
        let (_, defaulted) = run_answering("input -d blue 'Color'", |reply, _| {
            reply.send(Answer::Line(String::new()));
        });
        let (asked, cut) = run_answering("input -n 2", |reply, _| {
            reply.send(Answer::Line("yes".into()));
        });

        assert_eq!(texts(&defaulted), ["blue"]);
        assert_eq!(texts(&cut), ["ye"]);
        assert!(matches!(
            asked,
            Some(Question::Line(LineQuestion { hidden: true, .. }))
        ));
    }

    #[test]
    fn a_picked_row_is_the_result() {
        let (asked, events) = run_answering(
            "[[name n]; [x 1] [y 2]] | input list 'Which?' | get name",
            |reply, _| reply.send(Answer::Picked(vec![1])),
        );

        let Some(Question::Pick(pick)) = asked else {
            panic!("expected a pick, got {asked:?}");
        };
        assert_eq!(pick.prompt, "Which?");
        assert_eq!(pick.choices.aligned().header.as_deref(), Some("name  n"));
        assert_eq!(texts(&events), ["y"]);
    }

    #[test]
    fn several_picks_and_indexes_come_back_as_lists() {
        let (_, values) = run_answering("[a b c] | input list -m | str join ','", |reply, _| {
            reply.send(Answer::Picked(vec![0, 2]));
        });
        let (_, indexes) = run_answering("[a b c] | input list -m -i | math sum", |reply, _| {
            reply.send(Answer::Picked(vec![1, 2]));
        });

        assert_eq!(texts(&values), ["a,c"]);
        assert_eq!(texts(&indexes), ["3"]);
    }

    #[test]
    fn picking_nothing_returns_nothing() {
        let (_, events) = run_answering("[a b] | input list | describe", |reply, _| {
            reply.send(Answer::Cancelled);
        });

        assert_eq!(texts(&events), ["nothing"]);
    }

    #[test]
    fn an_empty_list_is_an_error_before_asking() {
        let (asked, events) = run_answering("[] | input list", |_, _| {});

        assert_eq!(asked, None);
        assert_eq!(finished(&events).status, Status::Failed);
    }

    #[test]
    fn a_block_that_goes_away_unanswered_stops_the_command() {
        let (_, events) = run_answering("input", |reply, _| drop(reply));

        assert_eq!(finished(&events).status, Status::Interrupted);
    }

    #[test]
    fn stop_ends_the_wait() {
        let (_, events) = run_answering("input", |reply, interrupt| {
            interrupt.store(true, Ordering::SeqCst);
            // Held past the wait, so only Stop can end it.
            std::thread::sleep(POLL * 4);
            drop(reply);
        });

        assert_eq!(finished(&events).status, Status::Interrupted);
    }

    #[test]
    fn nobody_is_asked_from_a_muted_run() {
        let (sender, receiver) = async_channel::unbounded();
        let bridge = Bridge::new(sender);
        let snapshot = crate::engine::test_snapshot();

        let result = crate::engine::muted(|| {
            ask(
                &bridge,
                &snapshot.engine_state,
                Question::Line(LineQuestion::default()),
                Span::test_data(),
            )
        });

        assert!(matches!(result, Err(ShellError::Generic(_))));
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn explore_tags_its_input_and_passes_it_on_elsewhere() {
        let (mut session, receiver, _) = session();

        session.run_entry(EntryId(1), "[[a]; [{b: 1}]] | explore --tail --index");
        let shown: Vec<EngineEvent> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
        session.run_entry(EntryId(2), "[1 2] | explore | length");
        let piped: Vec<EngineEvent> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
        session.run_entry(EntryId(3), "[1] | explore --peek");
        let peeked: Vec<EngineEvent> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();

        let table = shown
            .iter()
            .find_map(|event| match event {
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
            .expect("a table");
        assert_eq!(
            ExploreRequest::from_metadata(table.metadata.as_deref()),
            Some(ExploreRequest { tail: true })
        );
        assert!(table.index);
        assert_eq!(texts(&piped), ["2"]);
        assert_eq!(finished(&peeked).status, Status::Failed);
    }
}
