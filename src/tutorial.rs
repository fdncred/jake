//! The built-in tutorial: its lessons, read from `docs/tutorial.md`, and the
//! practice folder they work in.

use std::path::{Path, PathBuf};

use gpui::SharedString;

use crate::engine::Snapshot;

/// The tutorial as written, with a `##` heading for each lesson.
const TEXT: &str = include_str!("../docs/tutorial.md");

/// Where the pages that lessons link to are read online.
const PAGES: &str = concat!(env!("CARGO_PKG_REPOSITORY"), "/blob/main/docs/");

/// The practice folder's files, by name. They are online too, in
/// `examples/tutorial`, where a lesson reads one with `http get`.
const FILES: [(&str, &[u8]); 10] = [
    (
        "customers.json",
        include_bytes!("../examples/tutorial/customers.json"),
    ),
    (
        "find-the-bug.nu",
        include_bytes!("../examples/find-the-bug.nu"),
    ),
    ("notes.md", include_bytes!("../examples/tutorial/notes.md")),
    (
        "orders.nuon",
        include_bytes!("../examples/tutorial/orders.nuon"),
    ),
    (
        "reviews.db",
        include_bytes!("../examples/tutorial/reviews.db"),
    ),
    (
        "sales.xlsx",
        include_bytes!("../examples/tutorial/sales.xlsx"),
    ),
    (
        "shop.json",
        include_bytes!("../examples/tutorial/shop.json"),
    ),
    (
        "shop.yaml",
        include_bytes!("../examples/tutorial/shop.yaml"),
    ),
    (
        "stock.csv",
        include_bytes!("../examples/tutorial/stock.csv"),
    ),
    (
        "suppliers.toml",
        include_bytes!("../examples/tutorial/suppliers.toml"),
    ),
];

/// One lesson.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lesson {
    /// Its heading.
    pub title: SharedString,
    /// What it says and what it has you try, in order.
    pub parts: Vec<Part>,
}

impl Lesson {
    /// Whether its code opens practice files or saves files of its own, so
    /// it belongs in the practice folder.
    pub fn uses_files(&self) -> bool {
        self.parts.iter().any(|part| match part {
            Part::Try { source, .. } => {
                source.contains("| save ") || FILES.iter().any(|(name, _)| source.contains(name))
            }
            Part::Prose(_) => false,
        })
    }
}

/// A piece of a lesson.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Part {
    /// Markdown to read.
    Prose(SharedString),
    /// Nushell to put in the prompt.
    Try {
        /// The code.
        source: SharedString,
        /// What is left to do with it there.
        ending: Ending,
    },
}

/// What code from a lesson needs once it is in the prompt, as the word
/// after `nu` on its fence says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// Enter runs it, which is the fence with no word.
    Enter,
    /// `waits`: Enter runs it, then it waits for an answer.
    Waits,
    /// `unfinished`: something other than Enter comes next, such as Tab.
    Unfinished,
}

impl Ending {
    fn of(fence: &str) -> Self {
        match fence.trim() {
            "waits" => Self::Waits,
            "unfinished" => Self::Unfinished,
            _ => Self::Enter,
        }
    }
}

/// The tutorial's lessons, with the keys named as this platform has them.
pub fn lessons() -> Vec<Lesson> {
    match cfg!(target_os = "macos") {
        true => parse(TEXT),
        false => parse(&TEXT.replace("cmd-", "ctrl-")),
    }
}

/// Splits Markdown into lessons at its `##` headings and each lesson at its
/// `nu` code blocks. Text before the first heading is for readers of the
/// page, and is left out.
fn parse(text: &str) -> Vec<Lesson> {
    let mut lessons: Vec<Lesson> = Vec::new();
    let mut prose = String::new();
    let mut code: Option<(Ending, Vec<&str>)> = None;
    for line in text.lines() {
        if let Some((ending, mut source)) = code.take() {
            if line != "```" {
                source.push(line);
                code = Some((ending, source));
            } else if let Some(lesson) = lessons.last_mut() {
                lesson.parts.push(Part::Try {
                    source: source.join("\n").into(),
                    ending,
                });
            }
        } else if let Some(fence) = line.strip_prefix("```nu") {
            end_prose(&mut lessons, &mut prose);
            code = Some((Ending::of(fence), Vec::new()));
        } else if let Some(title) = line.strip_prefix("## ") {
            end_prose(&mut lessons, &mut prose);
            lessons.push(Lesson {
                title: title.to_string().into(),
                parts: Vec::new(),
            });
        } else {
            prose.push_str(line);
            prose.push('\n');
        }
    }
    end_prose(&mut lessons, &mut prose);
    lessons
}

/// Moves the prose read so far into the last lesson, if there is any of
/// either.
fn end_prose(lessons: &mut [Lesson], prose: &mut String) {
    let text = std::mem::take(prose);
    let text = text.trim();
    if let Some(lesson) = lessons.last_mut()
        && !text.is_empty()
    {
        lesson.parts.push(Part::Prose(text.to_string().into()));
    }
}

/// The address a lesson's link opens: the link itself, or for another page
/// of the documentation, that page online.
///
/// # Arguments
///
/// * `link` - The link as the lesson has it, such as `tables.md#pivots`.
pub fn address(link: &str) -> String {
    match link.contains("://") {
        true => link.to_string(),
        false => format!("{PAGES}{link}"),
    }
}

/// Where the practice folder goes, among the user's caches, or `None` when
/// the system has no place for those.
pub fn folder() -> Option<PathBuf> {
    dirs::cache_dir().map(|caches| caches.join("jake").join("tutorial"))
}

/// Whether a Session is in the practice folder.
///
/// # Arguments
///
/// * `snapshot` - The Session.
pub fn is_practicing(snapshot: &Snapshot) -> bool {
    let cwd = snapshot.engine_state.cwd(Some(&snapshot.stack));
    folder().is_some_and(|folder| cwd.is_ok_and(|cwd| cwd.as_std_path() == folder))
}

/// Makes a folder hold the practice files as they first were, and nothing
/// else. The folder itself stays, since a Session may be in it and a Live
/// Entry may be watching it.
///
/// # Arguments
///
/// * `folder` - The practice folder, made if it isn't there. Everything in
///   it is removed.
///
/// # Errors
///
/// Returns an error when something in the folder can't be removed or
/// written.
pub fn set_up(folder: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(folder)?;
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        match entry.file_type()?.is_dir() {
            true => std::fs::remove_dir_all(entry.path())?,
            false => std::fs::remove_file(entry.path())?,
        }
    }
    FILES
        .iter()
        .try_for_each(|(name, text)| std::fs::write(folder.join(name), text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lesson_is_its_prose_and_code_in_order() {
        let text = "# Page\n\nFor readers.\n\n## One\n\nRead *this*.\n\n```nu\nls |\n  length\n```\n\n\
                    ```nu unfinished\nls | wh\n```\n\nDone.\n\n## Two\n\n```nu waits\ninput\n```\n";

        let lessons = parse(text);

        let try_it = |source: &'static str, ending| Part::Try {
            source: source.into(),
            ending,
        };
        assert_eq!(
            lessons,
            [
                Lesson {
                    title: "One".into(),
                    parts: vec![
                        Part::Prose("Read *this*.".into()),
                        try_it("ls |\n  length", Ending::Enter),
                        try_it("ls | wh", Ending::Unfinished),
                        Part::Prose("Done.".into()),
                    ],
                },
                Lesson {
                    title: "Two".into(),
                    parts: vec![try_it("input", Ending::Waits)],
                },
            ]
        );
    }

    #[test]
    fn lessons_that_open_or_save_files_belong_in_the_practice_folder() {
        let text = "## Opens\n```nu\nopen stock.csv\n```\n\
                    ## Saves\n```nu\nls | save list.json\n```\n\
                    ## Neither\nAbout `stock.csv`.\n```nu\nls\n```\n";

        let uses: Vec<bool> = parse(text).iter().map(Lesson::uses_files).collect();

        assert_eq!(uses, [true, true, false]);
    }

    /// A lesson names a file in code, its own or a span of its prose. Each
    /// must come with the practice folder or be saved by the lesson.
    #[test]
    fn lessons_name_only_files_that_are_there() {
        let extensions: Vec<&str> = FILES
            .iter()
            .filter_map(|(name, _)| name.split('.').next_back())
            .collect();
        for lesson in lessons() {
            let mut made = String::new();
            let mut spans = Vec::new();
            for part in &lesson.parts {
                match part {
                    Part::Try { source, .. } => {
                        made.push_str(source);
                        spans.push(source.as_ref());
                    }
                    // Between backticks, the odd pieces are code.
                    Part::Prose(text) => spans.extend(text.split('`').skip(1).step_by(2)),
                }
            }
            for word in spans
                .iter()
                .flat_map(|span| span.split([' ', '\n', '(', ')']))
            {
                let named = word.split_once('.').is_some_and(|(stem, extension)| {
                    !stem.is_empty() && extensions.contains(&extension)
                });
                let there = FILES.iter().any(|(name, _)| *name == word)
                    || made.contains(&format!("--force {word}"))
                    || made.contains(&format!("into sqlite {word}"));
                assert!(!named || there, "{}: there is no {word}", lesson.title);
            }
        }
    }

    #[test]
    fn links_to_other_pages_open_online() {
        assert_eq!(
            address("tables.md#pivots"),
            "https://github.com/fdncred/jake/blob/main/docs/tables.md#pivots"
        );
        assert_eq!(
            address("https://www.nushell.sh/book/"),
            "https://www.nushell.sh/book/"
        );
    }

    #[test]
    fn setting_up_again_puts_the_files_back() {
        let folder = std::env::temp_dir().join(format!("jake-tutorial-{}", std::process::id()));
        set_up(&folder).expect("the folder is set up");
        std::fs::write(folder.join("stock.csv"), "sold out").expect("a file is changed");
        std::fs::write(folder.join("mine.txt"), "mine").expect("a file is added");
        std::fs::create_dir(folder.join("more")).expect("a folder is added");

        set_up(&folder).expect("the folder is set up again");

        let mut names: Vec<String> = std::fs::read_dir(&folder)
            .expect("the folder is read")
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect();
        names.sort();
        let stock = std::fs::read_to_string(folder.join("stock.csv")).expect("stock.csv is read");
        let _ = std::fs::remove_dir_all(&folder);
        assert_eq!(names, FILES.map(|(name, _)| name));
        assert!(stock.starts_with("item,on_hand"));
    }
}
