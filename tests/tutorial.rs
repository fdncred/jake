//! Runs the tutorial's code. In a file of its own, so the test runs in its
//! own process: nushell's `cd` moves the whole process.

use jake::engine::{self, BootOptions, EngineEvent, Status};
use jake::model::EntryId;
use jake::refine::nu_quote;
use jake::tutorial::{self, Ending, Part};

/// Where lessons find this repository's files online.
const ONLINE: &str = "http get https://raw.githubusercontent.com/fdncred/jake/main";

/// Each lesson runs in a new Session and a fresh practice folder, since any
/// of them can be the first one a person opens. Code that waits for an
/// answer is only parsed, as the body of a closure nothing calls. What a
/// lesson reads online comes from this checkout instead, through `open`,
/// which picks the format by the extension as `http get` does.
#[test]
fn every_lesson_runs_on_its_own() {
    let home = std::env::temp_dir();
    let folder = home.join(format!("jake-lessons-{}", std::process::id()));
    let mut failed = Vec::new();
    let checkout = format!("open ('{}')", env!("CARGO_MANIFEST_DIR"));
    let lessons = tutorial::lessons();
    assert!(!lessons.is_empty(), "the tutorial has no lessons");
    for lesson in lessons {
        tutorial::set_up(&folder).expect("the practice folder is set up");
        let options = BootOptions {
            load_user_config: false,
            load_std_lib: true,
            use_history: false,
        };
        let (engine, events) = engine::spawn(options, false, None).expect("the engine starts");
        let sources = lesson.parts.iter().filter_map(|part| match part {
            Part::Try { source, ending } => match ending {
                Ending::Enter => Some(source.replace(ONLINE, &checkout)),
                Ending::Waits => Some(format!("{{|| {source} }} | describe")),
                Ending::Unfinished => None,
            },
            Part::Prose(_) => None,
        });
        let cd = format!("cd {}", nu_quote(&folder));
        for (index, source) in std::iter::once(cd).chain(sources).enumerate() {
            engine.eval(EntryId(index as u64 + 1), source.as_str());
            let status = loop {
                match events.recv_blocking().expect("the engine is running") {
                    EngineEvent::Finished(finished) => break finished.status,
                    EngineEvent::Failed(problem) => panic!("nushell didn't start: {problem}"),
                    _ => {}
                }
            };
            if status != Status::Done {
                failed.push(format!("{}: {source}", lesson.title));
            }
        }
        engine.shutdown();
    }
    // Windows can't remove the folder a process is in.
    let _ = std::env::set_current_dir(&home);
    let _ = std::fs::remove_dir_all(&folder);

    assert!(failed.is_empty(), "these failed:\n{}", failed.join("\n"));
}
