//! Runs the tutorial's code. In a file of its own, so the test runs in its
//! own process: nushell's `cd` moves the whole process.

use std::path::{Path, PathBuf};

use jake::engine::{self, BootOptions, EngineEvent, EngineHandle, Finished, Snapshot, Status};
use jake::model::EntryId;
use jake::refine::nu_quote;
use jake::tutorial::{self, Ending, Lesson, Part};
use nu_protocol::{Span, Value};

/// Where lessons find this repository's files online.
const ONLINE: &str = "http get https://raw.githubusercontent.com/fdncred/jake/main";

/// One lesson's Session, which runs its code an Entry at a time.
struct Session {
    engine: EngineHandle,
    events: async_channel::Receiver<EngineEvent>,
    entries: u64,
    /// The Session after the last Entry.
    last: Option<Snapshot>,
}

impl Session {
    fn start() -> Self {
        let options = BootOptions {
            load_user_config: false,
            load_std_lib: true,
            use_history: false,
        };
        let (engine, events) = engine::spawn(options, false, None).expect("the engine starts");
        Self {
            engine,
            events,
            entries: 0,
            last: None,
        }
    }

    /// Runs `source` as an Entry and waits for it to finish.
    fn run(&mut self, source: &str) -> Box<Finished> {
        self.entries += 1;
        self.engine.eval(EntryId(self.entries), source);
        loop {
            match self.events.recv_blocking().expect("the engine is running") {
                EngineEvent::Finished(finished) => {
                    self.last = Some(finished.snapshot.clone());
                    return finished;
                }
                EngineEvent::Failed(problem) => panic!("nushell didn't start: {problem}"),
                _ => {}
            }
        }
    }

    /// Loads the polars plugin from `plugin`, registered in a file of the
    /// test's own so the person's plugins stay as they are.
    fn load_polars(&mut self, plugin: &Path, registry: &Path) -> bool {
        let registry = nu_quote(registry);
        let added = self.run(&format!(
            "plugin add --plugin-config {registry} {}",
            nu_quote(plugin)
        ));
        added.status == Status::Done
            && self
                .run(&format!("plugin use --plugin-config {registry} polars"))
                .status
                == Status::Done
    }
}

/// The polars plugin on the `PATH`.
fn polars_plugin() -> Option<PathBuf> {
    let name = format!("nu_plugin_polars{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|folder| folder.join(&name))
        .find(|path| path.is_file())
}

fn uses_polars(lesson: &Lesson) -> bool {
    lesson.code().any(|source| source.contains("polars "))
}

/// What is wrong with an exercise's answer, if anything. jake checks a
/// result against the answer's by running the answer again on a copy of the
/// Session, so the answer has to change nothing outside jake, which is
/// checked before it runs, then run, and give a value equal to itself each
/// time.
fn faulty_answer(session: &mut Session, answer: &str) -> Option<&'static str> {
    let before = session.last.as_ref().expect("the Session has run its cd");
    if jake::stages::changer(&before.engine_state, answer).is_some() {
        return Some("changes things outside jake");
    }
    let finished = session.run(answer);
    let snapshot = &finished.snapshot;
    if finished.status != Status::Done {
        return Some("fails");
    }
    let run = || jake::copy::eval_value(snapshot, Value::nothing(Span::unknown()), answer).ok();
    match (run(), run()) {
        (Some(first), Some(second)) if first == second => None,
        _ => Some("gives a different value each time"),
    }
}

/// Each lesson runs in a new Session and a fresh practice folder, since any
/// of them can be the first one a person opens. Code that waits for an
/// answer is only parsed, as the body of a closure nothing calls. Code
/// written as bash has to fail, and the Nushell jake offers for it has to
/// run. An exercise's answer has to be one jake can check results with.
/// What a lesson reads online comes from this checkout instead,
/// through `open`, which picks the format by the extension as `http get`
/// does. Lessons that use polars run only when its plugin loads.
#[test]
fn every_lesson_runs_on_its_own() {
    let home = std::env::temp_dir();
    let folder = home.join(format!("jake-lessons-{}", std::process::id()));
    let registry = home.join(format!("jake-lessons-plugins-{}", std::process::id()));
    let polars = polars_plugin();
    let mut failed = Vec::new();
    let checkout = format!("open ('{}')", env!("CARGO_MANIFEST_DIR"));
    let lessons = tutorial::lessons();
    assert!(!lessons.is_empty(), "the tutorial has no lessons");
    for lesson in lessons {
        tutorial::set_up(&folder).expect("the practice folder is set up");
        let mut session = Session::start();
        if uses_polars(&lesson) {
            let loaded = polars
                .as_deref()
                .is_some_and(|plugin| session.load_polars(plugin, &registry));
            if !loaded {
                eprintln!(
                    "skipped {}: no nu_plugin_polars on the PATH loads",
                    lesson.title
                );
                session.engine.shutdown();
                continue;
            }
        }
        session.run(&format!("cd {}", nu_quote(&folder)));
        for part in &lesson.parts {
            let (source, ending) = match part {
                Part::Try { source, ending } => (source, ending),
                Part::Exercise { answer } => {
                    if let Some(fault) = faulty_answer(&mut session, answer) {
                        failed.push(format!("{}: the answer {answer} {fault}", lesson.title));
                    }
                    continue;
                }
                Part::Prose(_) => continue,
            };
            match ending {
                Ending::Enter => {
                    let source = source.replace(ONLINE, &checkout);
                    if session.run(&source).status != Status::Done {
                        failed.push(format!("{}: {source}", lesson.title));
                    }
                }
                Ending::Waits => {
                    let source = format!("{{|| {source} }} | describe");
                    if session.run(&source).status != Status::Done {
                        failed.push(format!("{}: {source}", lesson.title));
                    }
                }
                Ending::Fails => {
                    let finished = session.run(source);
                    let nushell = jake::bash::rewrite(&finished.snapshot.engine_state, source);
                    match (finished.status, nushell) {
                        (Status::Done, _) => failed.push(format!("{}: {source} ran", lesson.title)),
                        (_, None) => failed.push(format!(
                            "{}: jake offers no Nushell for {source}",
                            lesson.title
                        )),
                        (_, Some(nushell)) => {
                            if session.run(&nushell).status != Status::Done {
                                failed.push(format!("{}: {nushell}", lesson.title));
                            }
                        }
                    }
                }
                Ending::Unfinished => {}
            }
        }
        session.engine.shutdown();
    }
    // Windows can't remove the folder a process is in.
    let _ = std::env::set_current_dir(&home);
    let _ = std::fs::remove_dir_all(&folder);
    let _ = std::fs::remove_file(&registry);

    assert!(failed.is_empty(), "these failed:\n{}", failed.join("\n"));
}
