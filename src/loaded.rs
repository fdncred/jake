//! What nushell has loaded into the Session: the config files, scripts and
//! modules, Entries and standard library it has parsed, as `view files`
//! lists them.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use nu_protocol::engine::{CachedFile, EngineState};

use crate::origin::{ENTRY_FILE, first_line};
use crate::sources::size_text;

/// Where a Loaded File came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Section {
    /// A file on disk: a config file, a script or a module.
    Files,
    /// The source of an Entry.
    Entries,
    /// What nushell makes itself as it starts, such as its default config.
    Nushell,
    /// The `std` and `std-rfc` modules.
    StandardLibrary,
}

impl Section {
    /// Every section, in the order shown: what the person wrote first.
    pub const ALL: [Self; 4] = [
        Self::Files,
        Self::Entries,
        Self::Nushell,
        Self::StandardLibrary,
    ];

    /// The heading.
    pub fn label(self) -> &'static str {
        match self {
            Self::Files => "Files",
            Self::Entries => "Entries",
            Self::Nushell => "Nushell",
            Self::StandardLibrary => "Standard library",
        }
    }

    /// The section of the file nushell knows as `name`.
    fn of(name: &str) -> Self {
        if name == ENTRY_FILE {
            Self::Entries
        } else if Path::new(name).is_absolute() {
            Self::Files
        } else if ["std/", "std-rfc/", "loading stdlib"]
            .iter()
            .any(|start| name.starts_with(start))
        {
            Self::StandardLibrary
        } else {
            Self::Nushell
        }
    }
}

/// One file nushell has parsed and keeps.
#[derive(Clone, Debug)]
pub struct LoadedFile {
    /// Its section.
    pub section: Section,
    /// What the list calls it: its file name, or an Entry's first line.
    pub label: String,
    /// The folder it is in, for a file on disk.
    pub detail: String,
    /// How long it is, as the Session writes file sizes.
    pub size: String,
    /// The name nushell knows it by, which is the whole path of a file on
    /// disk.
    pub name: Arc<str>,
    /// Its text as it was when it was parsed. An `Arc` shares nushell's copy
    /// rather than making another.
    pub content: Arc<[u8]>,
}

impl LoadedFile {
    fn new(file: &CachedFile, replaced: bool, size: String) -> Self {
        let section = Section::of(&file.name);
        let path = Path::new(&*file.name);
        let (label, mut detail) = match (section, path.file_name()) {
            (Section::Entries, _) => (first_line(&file.content), String::new()),
            (Section::Files, Some(name)) => (
                name.to_string_lossy().into_owned(),
                path.parent().unwrap_or(path).display().to_string(),
            ),
            (Section::Files | Section::Nushell | Section::StandardLibrary, _) => {
                (file.name.to_string(), String::new())
            }
        };
        if replaced && section == Section::Files {
            detail = format!("older version, {detail}");
        }
        Self {
            section,
            label,
            detail,
            size,
            name: file.name.clone(),
            content: file.content.clone(),
        }
    }

    /// Whether `other` is the same file, perhaps listed from another
    /// Session. Nushell keeps a file once for each text it was loaded with.
    pub fn is_same(&self, other: &Self) -> bool {
        self.name == other.name && self.content == other.content
    }

    /// Whether its label or folder has `filter` in it, which is lowercase.
    pub fn matches(&self, filter: &str) -> bool {
        filter.is_empty()
            || [&self.label, &self.detail]
                .iter()
                .any(|text| text.to_lowercase().contains(filter))
    }
}

/// Lists what a Session has loaded, in the order nushell loaded it.
///
/// # Arguments
///
/// * `engine_state` - The Session's engine.
///
/// # Returns
///
/// The same files `view files` lists. One that changed on disk and was
/// loaded again is there once for each version.
pub fn files(engine_state: &EngineState) -> Vec<LoadedFile> {
    let config = engine_state.get_config();
    let mut seen = HashSet::new();
    // From the last, so that the first of a name met is its newest version.
    let mut files: Vec<_> = engine_state
        .files()
        .rev()
        .map(|file| {
            let size = size_text(file.content.len() as u64, config);
            LoadedFile::new(file, !seen.insert(&file.name), size)
        })
        .collect();
    files.reverse();
    files
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::test_snapshots_after;

    #[test]
    fn lists_what_view_files_does() {
        let (snapshot, _) = test_snapshots_after(&["let x = 1", "let y = 2\n$y + $x"]);

        let listed = files(&snapshot.engine_state);

        assert!(
            snapshot
                .engine_state
                .files()
                .map(|file| (&file.name, &file.content))
                .eq(listed.iter().map(|file| (&file.name, &file.content)))
        );
        let labels = |section| -> Vec<&str> {
            listed
                .iter()
                .filter(|file| file.section == section)
                .map(|file| file.label.as_str())
                .collect()
        };
        assert_eq!(labels(Section::Entries), ["let x = 1", "let y = 2..."]);
        assert!(labels(Section::StandardLibrary).contains(&"std/assert/mod.nu"));
    }

    #[test]
    fn a_file_loaded_again_after_it_changed_marks_the_older_version() {
        let folder = std::env::temp_dir();
        let path = folder.join("greet.nu");
        let mut engine_state = EngineState::new();
        for content in ["'hi'", "'hello'"] {
            engine_state.add_file(path.to_string_lossy().into(), content.as_bytes().into());
        }

        let listed = files(&engine_state);

        let folder = path.parent().expect("a folder").display().to_string();
        assert_eq!(listed[0].label, "greet.nu");
        assert_eq!(listed[0].detail, format!("older version, {folder}"));
        assert_eq!(listed[1].detail, folder);
        assert!(!listed[0].is_same(&listed[1]));
    }

    #[test]
    fn a_file_is_the_same_in_a_session_that_loaded_more_before_it() {
        let mut engine_state = EngineState::new();
        engine_state.add_file("a.nu".into(), b"1".as_slice().into());
        let mut other = EngineState::new();
        other.add_file("b.nu".into(), b"22".as_slice().into());
        other.add_file("a.nu".into(), b"1".as_slice().into());

        let (first, second) = (files(&engine_state), files(&other));

        assert!(first[0].is_same(&second[1]));
        assert!(!first[0].is_same(&second[0]));
    }

    #[test]
    fn the_filter_finds_files_by_name_and_folder() {
        let mut engine_state = EngineState::new();
        engine_state.add_file("default_env.nu".into(), b"".as_slice().into());

        let file = &files(&engine_state)[0];

        assert_eq!(file.section, Section::Nushell);
        assert!(file.matches("") && file.matches("env.nu"));
        assert!(!file.matches("config"));
    }
}
