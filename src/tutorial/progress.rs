//! How far the person has come in the tutorial, kept in `tutorial.json`
//! beside `settings.json`, so the tutorial opens where they left it.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use serde::{Deserialize, Serialize};

use super::Lesson;
use crate::settings::Settings;

/// Lessons the person has opened and finished and exercises they have
/// solved, by title, so a lesson added or moved leaves the rest in place.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    /// The lesson open last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    lesson: Option<String>,
    /// Lessons turned past with Next, or whose exercises are all solved.
    #[serde(default)]
    finished: BTreeSet<String>,
    /// Lessons opened, so one not finished yet reads as in progress.
    #[serde(default)]
    started: BTreeSet<String>,
    /// Exercises solved, each as its lesson's title, `#` and its number in
    /// the lesson, from 1.
    #[serde(default)]
    solved: BTreeSet<String>,
}

impl Progress {
    /// The file, or `None` when the system has no configuration directory.
    /// Tests have none either, and a snapshot only the one
    /// `JAKE_SNAPSHOT_TUTORIAL` names, so they leave the person's own alone.
    pub fn path() -> Option<PathBuf> {
        if cfg!(test) {
            return None;
        }
        if cfg!(feature = "snapshot") && std::env::var_os("JAKE_SNAPSHOT").is_some() {
            return std::env::var_os("JAKE_SNAPSHOT_TUTORIAL").map(PathBuf::from);
        }
        Some(Settings::path().ok()?.with_file_name("tutorial.json"))
    }

    /// The progress kept in `path`.
    ///
    /// # Arguments
    ///
    /// * `path` - The file.
    ///
    /// # Returns
    ///
    /// No progress when there is no file, or one that can't be read, which
    /// is logged.
    pub fn read(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_else(|err| {
            log::warn!("ignoring {}: {err}", path.display());
            Self::default()
        })
    }

    /// Keeps the progress in `path`, with the lessons finished and
    /// exercises solved that it already holds, which another window's
    /// tutorial may have written, added to this.
    ///
    /// # Arguments
    ///
    /// * `path` - The file, made with its folder if they aren't there.
    ///
    /// # Errors
    ///
    /// Returns an error when the folder or file can't be written.
    pub fn write(&mut self, path: &Path) -> anyhow::Result<()> {
        let kept = Self::read(path);
        self.finished.extend(kept.finished);
        self.started.extend(kept.started);
        self.solved.extend(kept.solved);
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)
                .with_context(|| format!("could not create {}", folder.display()))?;
        }
        crate::files::write(path, serde_json::to_string_pretty(self)?)
            .with_context(|| format!("could not write {}", path.display()))
    }

    /// Where the tutorial opens: the lesson open last, or the first when
    /// that one is gone.
    pub fn start(&self, lessons: &[Lesson]) -> usize {
        self.lesson
            .as_ref()
            .and_then(|title| {
                lessons
                    .iter()
                    .position(|lesson| lesson.title.as_ref() == title)
            })
            .unwrap_or(0)
    }

    /// Notes the lesson the tutorial turned to, as the one open and as
    /// started.
    pub fn open(&mut self, lesson: &Lesson) {
        self.lesson = Some(lesson.title.to_string());
        self.started.insert(lesson.title.to_string());
    }

    /// Notes a lesson as finished.
    pub fn finish(&mut self, lesson: &Lesson) {
        self.finished.insert(lesson.title.to_string());
    }

    /// Whether a lesson is finished.
    pub fn is_finished(&self, lesson: &Lesson) -> bool {
        self.finished.contains(lesson.title.as_ref())
    }

    /// How far the person has come in a lesson. One with an exercise
    /// solved is in progress even if it was opened before jake noted
    /// lessons opened.
    pub fn state(&self, lesson: &Lesson) -> LessonState {
        if self.is_finished(lesson) {
            return LessonState::Finished;
        }
        let solved_one =
            (1..=lesson.answers().count()).any(|number| self.is_solved(lesson, number));
        match solved_one || self.started.contains(lesson.title.as_ref()) {
            true => LessonState::InProgress,
            false => LessonState::NotStarted,
        }
    }

    /// Notes exercise `number` of a lesson, from 1, as solved, and the
    /// lesson as finished once all of its exercises are.
    pub fn solve(&mut self, lesson: &Lesson, number: usize) {
        self.solved.insert(key(lesson, number));
        if (1..=lesson.answers().count()).all(|number| self.is_solved(lesson, number)) {
            self.finish(lesson);
        }
    }

    /// Whether exercise `number` of a lesson, from 1, is solved.
    pub fn is_solved(&self, lesson: &Lesson, number: usize) -> bool {
        self.solved.contains(&key(lesson, number))
    }
}

/// How far the person has come in one lesson.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LessonState {
    /// Never opened.
    NotStarted,
    /// Opened, or with an exercise solved, but not finished.
    InProgress,
    /// Turned past with Next, or with every exercise solved.
    Finished,
}

/// How `solved` names exercise `number` of a lesson.
fn key(lesson: &Lesson, number: usize) -> String {
    format!("{}#{number}", lesson.title)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tutorial::Part;

    fn lesson(title: &str, exercises: usize) -> Lesson {
        Lesson {
            title: title.to_string().into(),
            parts: (0..exercises)
                .map(|_| Part::Exercise {
                    answer: "ls | length".into(),
                })
                .collect(),
        }
    }

    #[test]
    fn the_tutorial_opens_where_it_was_left_while_that_lesson_is_there() {
        let lessons = [lesson("One", 0), lesson("Two", 0)];
        let mut progress = Progress::default();

        progress.open(&lessons[1]);

        assert_eq!(progress.start(&lessons), 1);
        assert_eq!(progress.start(&lessons[..1]), 0);
    }

    #[test]
    fn a_lesson_is_finished_once_every_exercise_is_solved() {
        let two = lesson("Two", 2);
        let mut progress = Progress::default();

        progress.solve(&two, 1);
        let after_one = progress.is_finished(&two);
        progress.solve(&two, 2);

        assert!(!after_one);
        assert!(progress.is_finished(&two));
        assert!(!progress.is_finished(&lesson("One", 0)));
    }

    #[test]
    fn a_lesson_is_started_once_opened_or_an_exercise_is_solved() {
        let (opened, practised, untouched) =
            (lesson("One", 0), lesson("Two", 2), lesson("Three", 0));
        let mut progress = Progress::default();

        progress.open(&opened);
        progress.solve(&practised, 1);

        assert_eq!(progress.state(&opened), LessonState::InProgress);
        assert_eq!(progress.state(&practised), LessonState::InProgress);
        assert_eq!(progress.state(&untouched), LessonState::NotStarted);
        progress.finish(&opened);
        assert_eq!(progress.state(&opened), LessonState::Finished);
    }

    fn scratch(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("jake-{name}-{}.json", std::process::id()))
    }

    #[test]
    fn two_windows_keep_what_each_other_finished() {
        let path = scratch("progress-windows");
        let (one, two) = (lesson("One", 0), lesson("Two", 0));
        let (mut first, mut second) = (Progress::default(), Progress::default());

        first.finish(&one);
        first.write(&path).expect("the first window writes");
        second.finish(&two);
        second.open(&two);
        second.write(&path).expect("the second window writes");
        let kept = Progress::read(&path);
        let _ = std::fs::remove_file(&path);

        assert!(kept.is_finished(&one) && kept.is_finished(&two));
        assert_eq!(kept.start(&[lesson("One", 0), two]), 1);
    }

    #[test]
    fn progress_is_kept_and_a_broken_file_is_ignored() {
        let path = scratch("progress");
        let mut progress = Progress::default();
        progress.open(&lesson("Pipelines", 0));
        progress.solve(&lesson("Pipelines", 1), 1);

        progress.write(&path).expect("the progress is written");
        let kept = Progress::read(&path);
        std::fs::write(&path, "{ not json").expect("the file is broken");
        let broken = Progress::read(&path);
        let _ = std::fs::remove_file(&path);

        assert_eq!(kept, progress);
        assert_eq!(broken, Progress::default());
    }
}
