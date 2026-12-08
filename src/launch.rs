//! What jake's command line asks it to run once nushell is ready: a data
//! file to open, as a file manager passes one, or two files to compare.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use percent_encoding::percent_decode_str;
use thiserror::Error;

/// How jake is run from a shell.
pub const USAGE: &str = "\
Usage:
  jake                      Start with an empty prompt
  jake FILE                 Open a data file as a table
  jake compare OLD NEW      Compare two files of any formats `open` reads
";

/// A command line jake can't follow.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum LaunchError {
    /// It asked for help.
    #[error("{USAGE}")]
    Help,
    /// It asked for something jake doesn't do.
    #[error("jake doesn't understand {0}\n\n{USAGE}")]
    Unknown(String),
}

/// One Entry a command line asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launched {
    /// Its pipeline.
    pub source: String,
    /// Whether it reloads when its file changes, as a Live Entry.
    pub watched: bool,
}

impl Launched {
    fn new(source: String, watched: bool) -> Self {
        Self { source, watched }
    }
}

/// The Entries a command line asks for, in order, such as
/// `cd '/data'` then `open 'orders.csv'`.
///
/// # Arguments
///
/// * `args` - The arguments after the program's name.
/// * `cwd` - The directory relative paths are taken from.
///
/// # Errors
///
/// Returns `LaunchError::Help` for `-h` or `--help`, and
/// `LaunchError::Unknown` for anything else jake doesn't take.
pub fn entries(
    args: impl IntoIterator<Item = OsString>,
    cwd: &Path,
) -> Result<Vec<Launched>, LaunchError> {
    // macOS once passed a process serial number to apps opened from Finder.
    let args: Vec<OsString> = args
        .into_iter()
        .filter(|arg| !arg.to_string_lossy().starts_with("-psn_"))
        .collect();
    let words: Vec<_> = args.iter().map(|arg| arg.to_string_lossy()).collect();
    match words
        .iter()
        .map(AsRef::as_ref)
        .collect::<Vec<&str>>()
        .as_slice()
    {
        [] => Ok(Vec::new()),
        ["-h" | "--help" | "help"] => Err(LaunchError::Help),
        ["compare", _, _] => {
            let (old, new) = (cwd.join(&args[1]), cwd.join(&args[2]));
            Ok(vec![Launched::new(
                format!("open {} | compare (open {})", quoted(&old), quoted(&new)),
                false,
            )])
        }
        [word] if !word.starts_with('-') => {
            let path = cwd.join(&args[0]);
            let folder = path.parent().map(Path::to_path_buf).unwrap_or_default();
            let name = path.file_name().map(PathBuf::from).unwrap_or_default();
            // From the file's own folder, so a Live Entry watching the
            // working directory sees it change.
            Ok(vec![
                Launched::new(format!("cd {}", quoted(&folder)), false),
                Launched::new(format!("open {}", quoted(&name)), true),
            ])
        }
        _ => Err(LaunchError::Unknown(words.join(" "))),
    }
}

/// The Entries that open the file a `file://` URL names, as macOS asks an
/// app to open a document, or none for any other URL.
pub fn from_url(url: &str) -> Vec<Launched> {
    let Some(path) = url.strip_prefix("file://") else {
        return Vec::new();
    };
    // `from_utf8_lossy` keeps a name that isn't UTF-8 readable, if not
    // openable; macOS names are UTF-8.
    let path = percent_decode_str(path).decode_utf8_lossy();
    entries([OsString::from(path.as_ref())], Path::new("/")).unwrap_or_default()
}

/// A path as a nushell string literal: single-quoted, which takes every
/// character but `'` as itself, or else a raw string with enough `#`s.
pub fn quoted(path: &Path) -> String {
    let text = path.to_string_lossy();
    if !text.contains('\'') {
        return format!("'{text}'");
    }
    let hashes = "#".repeat(
        (1..)
            .find(|count| !text.contains(&format!("'{}", "#".repeat(*count))))
            .unwrap_or(1),
    );
    format!("r{hashes}'{text}'{hashes}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pipelines a command line asks for, watched ones marked `(live)`.
    fn run(args: &[&str]) -> Result<Vec<String>, LaunchError> {
        let launched = entries(args.iter().map(OsString::from), Path::new("/work"))?;
        Ok(launched
            .into_iter()
            .map(|entry| match entry.watched {
                true => format!("{} (live)", entry.source),
                false => entry.source,
            })
            .collect())
    }

    #[test]
    fn no_arguments_start_empty() {
        assert_eq!(run(&[]), Ok(Vec::new()));
        assert_eq!(run(&["-psn_0_12345"]), Ok(Vec::new()));
    }

    #[test]
    fn a_file_opens_from_its_folder() {
        assert_eq!(
            run(&["data/orders.csv"]),
            Ok(vec![
                "cd '/work/data'".to_string(),
                "open 'orders.csv' (live)".to_string()
            ])
        );
        assert_eq!(
            run(&["/tmp/a.json"]),
            Ok(vec![
                "cd '/tmp'".to_string(),
                "open 'a.json' (live)".to_string()
            ])
        );
    }

    #[test]
    fn compare_opens_both_files() {
        assert_eq!(
            run(&["compare", "old.yaml", "/srv/new.json"]),
            Ok(vec![
                "open '/work/old.yaml' | compare (open '/srv/new.json')".to_string()
            ])
        );
    }

    #[test]
    fn help_and_unknown_arguments_are_errors() {
        assert_eq!(run(&["--help"]), Err(LaunchError::Help));
        assert!(matches!(
            run(&["compare", "only-one"]),
            Err(LaunchError::Unknown(_))
        ));
        assert!(matches!(
            run(&["--frobnicate"]),
            Err(LaunchError::Unknown(_))
        ));
    }

    #[test]
    fn a_file_url_opens_its_file() {
        let sources: Vec<String> = from_url("file:///Users/me/My%20Data/a.csv")
            .into_iter()
            .map(|entry| entry.source)
            .collect();

        assert_eq!(sources, ["cd '/Users/me/My Data'", "open 'a.csv'"]);
        assert!(from_url("https://example.com/a.csv").is_empty());
    }

    #[test]
    fn quotes_survive_in_paths() {
        assert_eq!(quoted(Path::new("/a b/c")), "'/a b/c'");
        assert_eq!(quoted(Path::new("/it's")), "r#'/it's'#");
        assert_eq!(quoted(Path::new("/x'#y")), "r##'/x'#y'##");
    }
}
