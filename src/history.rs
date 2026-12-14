//! History as the Prompt Editor uses it: the commands `nu`'s history file
//! holds, with where each ran and how it ended, searched for hints, for Up
//! and Down after typed text, and for History Search.
//!
//! The whole history lives in memory on the UI side, so none of these waits
//! on the Session thread or the history file while you type.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use reedline::HistoryItem;

/// One command that ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The pipeline as typed.
    pub command: String,
    /// The directory it ran in, when the history file records one.
    pub cwd: Option<Arc<str>>,
    /// Its exit code, once it finished, when the history file records one.
    pub exit_status: Option<i64>,
    /// When it started, in milliseconds since the Unix epoch.
    pub started: Option<i64>,
}

/// Turns history file entries, oldest first, into Records that share one
/// copy of each directory, since thousands of entries name a few dozen.
///
/// # Arguments
///
/// * `items` - The history file's entries, oldest first.
///
/// # Returns
///
/// One Record per entry, in the same order.
pub fn records(items: impl IntoIterator<Item = HistoryItem>) -> Vec<Record> {
    let mut folders: HashMap<String, Arc<str>> = HashMap::new();
    items
        .into_iter()
        .map(|item| Record {
            cwd: item.cwd.map(|cwd| {
                // `entry` would take the String even when the folder is
                // already known, so look it up first.
                match folders.get(&cwd) {
                    Some(shared) => shared.clone(),
                    None => {
                        let shared: Arc<str> = Arc::from(cwd.as_str());
                        folders.insert(cwd, shared.clone());
                        shared
                    }
                }
            }),
            exit_status: item.exit_status,
            started: item.start_timestamp.map(|started| started.to_millis()),
            command: item.command_line,
        })
        .collect()
}

/// Which Records History Search lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Scope<'a> {
    /// Only commands run in this directory.
    pub folder: Option<&'a str>,
    /// Only commands that exited with 0.
    pub succeeded: bool,
}

impl Scope<'_> {
    fn admits(&self, record: &Record) -> bool {
        self.folder
            .is_none_or(|folder| record.cwd.as_deref() == Some(folder))
            && (!self.succeeded || record.exit_status == Some(0))
    }
}

/// Every command run, oldest first, with this window's own Entries added as
/// they run.
#[derive(Debug, Default)]
pub struct History {
    records: Vec<Record>,
    /// Where the Records pushed since the last new Session start. A Session
    /// reads the history file before it runs anything, so these are the
    /// ones its file holds no copy of yet.
    fresh: usize,
    /// Records of Entries still running, by the caller's key, so their exit
    /// code can be filled in.
    running: Vec<(u64, usize)>,
}

impl History {
    /// The number of Records.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether there are no Records.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// The Record at `index`, counted from the oldest.
    pub fn get(&self, index: usize) -> Option<&Record> {
        self.records.get(index)
    }

    /// Marks where a new Session starts: what it reads from the history file
    /// will hold everything pushed before now, but nothing pushed after.
    pub fn start_session(&mut self) {
        self.fresh = self.records.len();
    }

    /// Replaces the Records with what a Session read from the history file,
    /// keeping those pushed since it started, which the file didn't hold yet.
    ///
    /// # Arguments
    ///
    /// * `loaded` - The history file's Records, oldest first.
    pub fn load(&mut self, loaded: Vec<Record>) {
        let start = self.fresh.min(self.records.len());
        let fresh = self.records.split_off(start);
        let shift = loaded.len();
        self.records = loaded;
        self.fresh = self.records.len();
        self.records.extend(fresh);
        self.running
            .retain_mut(|(_, index)| match index.checked_sub(start) {
                Some(offset) => {
                    *index = shift + offset;
                    true
                }
                None => false,
            });
    }

    /// Adds a command that starts running now.
    ///
    /// # Arguments
    ///
    /// * `key` - What [`History::finish`] will name it by, such as its
    ///   Entry's id.
    /// * `command` - The pipeline.
    /// * `cwd` - The directory it runs in.
    /// * `started` - When it started, in milliseconds since the Unix epoch.
    pub fn push(&mut self, key: u64, command: &str, cwd: Option<&str>, started: i64) {
        // The directory is nearly always the one the last command ran in.
        let cwd = cwd.map(
            |cwd| match self.records.last().and_then(|last| last.cwd.as_ref()) {
                Some(last) if last.as_ref() == cwd => last.clone(),
                _ => Arc::from(cwd),
            },
        );
        self.running.push((key, self.records.len()));
        self.records.push(Record {
            command: command.to_string(),
            cwd,
            exit_status: None,
            started: Some(started),
        });
    }

    /// Records how a command [`History::push`] added ended.
    ///
    /// # Arguments
    ///
    /// * `key` - The key it was pushed with.
    /// * `exit_status` - Its exit code.
    pub fn finish(&mut self, key: u64, exit_status: i64) {
        let Some(position) = self.running.iter().position(|(running, _)| *running == key) else {
            return;
        };
        let (_, index) = self.running.swap_remove(position);
        if let Some(record) = self.records.get_mut(index) {
            record.exit_status = Some(exit_status);
        }
    }

    /// The rest of the newest command that starts with `line`, as `nu`'s
    /// hint shows it: the newest run in `cwd` when there is one, otherwise
    /// the newest anywhere.
    ///
    /// # Arguments
    ///
    /// * `line` - What is typed.
    /// * `cwd` - The current directory.
    ///
    /// # Returns
    ///
    /// The text the hint adds, or `None` when nothing longer matches.
    pub fn hint(&self, line: &str, cwd: Option<&str>) -> Option<&str> {
        if line.is_empty() {
            return None;
        }
        let mut matches = self
            .records
            .iter()
            .rev()
            .filter(|record| record.command.starts_with(line));
        let newest = matches.next()?;
        let chosen = match cwd {
            Some(cwd) if newest.cwd.as_deref() != Some(cwd) => matches
                .find(|record| record.cwd.as_deref() == Some(cwd))
                .unwrap_or(newest),
            Some(_) | None => newest,
        };
        let rest = &chosen.command[line.len()..];
        (!rest.is_empty()).then_some(rest)
    }

    /// The newest Record older than `before` that starts with `prefix` and
    /// differs from `shown`, for Up.
    ///
    /// # Arguments
    ///
    /// * `before` - The Record shown now, or [`History::len`] when none is.
    /// * `prefix` - What was typed before walking began.
    /// * `shown` - The text the editor shows, which Up must change.
    pub fn previous(&self, before: usize, prefix: &str, shown: &str) -> Option<usize> {
        self.records[..before.min(self.records.len())]
            .iter()
            .rposition(|record| record.command.starts_with(prefix) && record.command != shown)
    }

    /// The oldest Record newer than `after` that starts with `prefix` and
    /// differs from `shown`, for Down.
    ///
    /// # Arguments
    ///
    /// * `after` - The Record shown now.
    /// * `prefix` - What was typed before walking began.
    /// * `shown` - The text the editor shows, which Down must change.
    pub fn next(&self, after: usize, prefix: &str, shown: &str) -> Option<usize> {
        let start = after.saturating_add(1).min(self.records.len());
        self.records[start..]
            .iter()
            .position(|record| record.command.starts_with(prefix) && record.command != shown)
            .map(|offset| start + offset)
    }

    /// The commands that hold every word of `query`, newest first, each
    /// once, by its newest run in `scope`. A query in lower case matches
    /// either case.
    ///
    /// # Arguments
    ///
    /// * `query` - Words to find, in any order.
    /// * `scope` - Which runs count.
    /// * `limit` - The most commands to list.
    ///
    /// # Returns
    ///
    /// Indexes of Records, newest first.
    pub fn search(&self, query: &str, scope: Scope<'_>, limit: usize) -> Vec<usize> {
        let words: Vec<&str> = query.split_whitespace().collect();
        let exact_case = query.chars().any(char::is_uppercase);
        let mut seen: HashSet<&str> = HashSet::new();
        let mut found = Vec::new();
        for (index, record) in self.records.iter().enumerate().rev() {
            if found.len() == limit {
                break;
            }
            if !scope.admits(record)
                || !words
                    .iter()
                    .all(|word| contains(&record.command, word, exact_case))
                || !seen.insert(record.command.as_str())
            {
                continue;
            }
            found.push(index);
        }
        found
    }
}

/// Whether `haystack` holds `needle`, ignoring ASCII case unless
/// `exact_case`. Comparing bytes in place spares lowering every command for
/// each keystroke.
fn contains(haystack: &str, needle: &str, exact_case: bool) -> bool {
    if exact_case {
        return haystack.contains(needle);
    }
    let needle = needle.as_bytes();
    needle.is_empty()
        || haystack
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

/// The part of a hint up to the end of its first word, with the space
/// before it, as `nu` accepts one word of a hint.
///
/// # Examples
///
/// ```
/// assert_eq!(jake::history::first_token(" --long | sort-by size"), " --long");
/// ```
pub fn first_token(hint: &str) -> &str {
    let start = hint.len() - hint.trim_start().len();
    let end = hint[start..]
        .find(char::is_whitespace)
        .map_or(hint.len(), |offset| start + offset);
    &hint[..end]
}

/// How long ago `started` was, in the fewest characters: `now`, `5m`, `3h`,
/// `2d`, `6w` or `3y`.
///
/// # Arguments
///
/// * `started` - When, in milliseconds since the Unix epoch.
/// * `now` - The time now, in the same units.
pub fn ago(started: i64, now: i64) -> String {
    const MINUTE: i64 = 60_000;
    let minutes = now.saturating_sub(started).max(0) / MINUTE;
    match minutes {
        0 => "now".to_string(),
        1..60 => format!("{minutes}m"),
        60..1_440 => format!("{}h", minutes / 60),
        1_440..10_080 => format!("{}d", minutes / 1_440),
        10_080..525_600 => format!("{}w", minutes / 10_080),
        _ => format!("{}y", minutes / 525_600),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(command: &str, cwd: Option<&str>, exit_status: Option<i64>) -> Record {
        Record {
            command: command.to_string(),
            cwd: cwd.map(Arc::from),
            exit_status,
            started: None,
        }
    }

    fn history(records: Vec<Record>) -> History {
        let mut history = History::default();
        history.load(records);
        history
    }

    #[test]
    fn hint_prefers_the_newest_run_in_this_folder() {
        let history = history(vec![
            record("ls --long", Some("/a"), Some(0)),
            record("ls --all", Some("/b"), Some(0)),
        ]);

        assert_eq!(history.hint("ls -", Some("/a")), Some("-long"));
        assert_eq!(history.hint("ls -", Some("/c")), Some("-all"));
        assert_eq!(history.hint("ls -", None), Some("-all"));
    }

    #[test]
    fn hint_is_empty_for_an_exact_match_or_nothing_typed() {
        let history = history(vec![record("ls", None, None), record("ls -l", None, None)]);

        assert_eq!(history.hint("ls -l", None), None);
        assert_eq!(history.hint("", None), None);
        assert_eq!(history.hint("cd", None), None);
    }

    #[test]
    fn records_share_each_directory() {
        let item = |command: &str, cwd: &str| HistoryItem {
            cwd: Some(cwd.to_string()),
            ..HistoryItem::from_command_line(command)
        };

        let loaded = records([item("ls", "/a"), item("pwd", "/a")]);

        let (first, second) = (loaded[0].cwd.as_ref(), loaded[1].cwd.as_ref());
        assert!(first.zip(second).is_some_and(|(a, b)| Arc::ptr_eq(a, b)));
    }

    #[test]
    fn walking_with_a_prefix_skips_other_commands_and_what_is_shown() {
        let history = history(vec![
            record("git status", None, None),
            record("ls", None, None),
            record("git push", None, None),
            record("git push", None, None),
        ]);

        let newest = history.previous(history.len(), "git", "git");
        assert_eq!(newest, Some(3));
        let older = history.previous(3, "git", "git push");
        assert_eq!(older, Some(0));
        assert_eq!(history.previous(0, "git", "git status"), None);
        assert_eq!(history.next(0, "git", "git status"), Some(2));
        assert_eq!(history.next(3, "git", "git push"), None);
    }

    #[test]
    fn search_lists_each_command_once_by_its_newest_run() {
        let history = history(vec![
            record("open a.csv | first", Some("/a"), Some(0)),
            record("ls", Some("/a"), Some(0)),
            record("open a.csv | first", Some("/b"), Some(1)),
        ]);

        assert_eq!(history.search("open", Scope::default(), 10), [2]);
        assert_eq!(history.search("", Scope::default(), 10), [2, 1]);
        assert_eq!(history.search("", Scope::default(), 1), [2]);
    }

    #[test]
    fn search_needs_every_word_and_matches_case_unless_asked() {
        let history = history(vec![
            record("open Orders.csv | where price > 10", None, None),
            record("open stock.csv", None, None),
        ]);

        assert_eq!(history.search("where orders", Scope::default(), 10), [0]);
        assert_eq!(history.search("Orders", Scope::default(), 10), [0]);
        assert!(history.search("ORDERS", Scope::default(), 10).is_empty());
    }

    #[test]
    fn search_scope_keeps_this_folder_and_successes() {
        let history = history(vec![
            record("make", Some("/a"), Some(0)),
            record("make", Some("/b"), Some(2)),
            record("make test", Some("/b"), Some(0)),
        ]);

        let here = Scope {
            folder: Some("/a"),
            succeeded: false,
        };
        let worked = Scope {
            folder: None,
            succeeded: true,
        };

        assert_eq!(history.search("make", here, 10), [0]);
        assert_eq!(history.search("make", worked, 10), [2, 0]);
    }

    #[test]
    fn finish_fills_in_the_exit_code_of_a_pushed_command() {
        let mut history = History::default();

        history.push(7, "ls", Some("/a"), 0);
        history.finish(7, 0);
        history.finish(7, 1);

        assert_eq!(
            history.get(0).and_then(|record| record.exit_status),
            Some(0)
        );
    }

    #[test]
    fn load_keeps_what_ran_since_the_session_started() {
        let mut history = History::default();
        history.push(1, "before", None, 0);
        history.start_session();
        history.push(2, "after", None, 0);

        history.load(vec![
            record("old", None, None),
            record("before", None, None),
        ]);
        history.finish(2, 0);

        let commands: Vec<&str> = (0..history.len())
            .filter_map(|index| history.get(index))
            .map(|record| record.command.as_str())
            .collect();
        assert_eq!(commands, ["old", "before", "after"]);
        assert_eq!(
            history.get(2).and_then(|record| record.exit_status),
            Some(0)
        );
    }

    #[test]
    fn first_token_takes_one_word_and_the_space_before_it() {
        assert_eq!(first_token(" --long | sort"), " --long");
        assert_eq!(first_token("cal"), "cal");
        assert_eq!(first_token("  "), "  ");
    }

    #[test]
    fn ago_is_short() {
        let minute = 60_000;

        assert_eq!(ago(0, 30_000), "now");
        assert_eq!(ago(0, 5 * minute), "5m");
        assert_eq!(ago(0, 3 * 60 * minute), "3h");
        assert_eq!(ago(0, 2 * 1_440 * minute), "2d");
        assert_eq!(ago(0, 3 * 10_080 * minute), "3w");
        assert_eq!(ago(0, 2 * 525_600 * minute), "2y");
        assert_eq!(ago(10, 0), "now");
    }
}
