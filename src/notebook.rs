//! Notebooks: a Transcript saved as each Entry's source and output, opened
//! again without running anything, or exported as a script or Markdown.
//!
//! Everything here works on strings; reading and writing files, and
//! turning values into NUON or Markdown tables, happen elsewhere.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The format version this jake writes, and the newest it reads.
pub const VERSION: u32 = 1;

/// The file extension notebooks are saved with.
pub const EXTENSION: &str = "jakenb";

/// Why a notebook could not be read or written.
#[derive(Debug, Error)]
pub enum NotebookError {
    /// The file is not a notebook.
    #[error("not a jake notebook: {0}")]
    Format(#[from] serde_json::Error),
    /// A newer jake wrote it.
    #[error("this notebook is version {0}; this jake reads up to version {VERSION}")]
    Version(u32),
}

/// A saved Transcript.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notebook {
    /// The format version.
    pub version: u32,
    /// The Entries, in order.
    pub entries: Vec<SavedEntry>,
}

/// One saved Entry: what was run and what it showed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedEntry {
    /// The pipeline.
    pub source: String,
    /// Its Blocks, in order.
    pub outputs: Vec<Output>,
}

/// One saved Block.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "content", rename_all = "snake_case")]
pub enum Output {
    /// A value as NUON, drawn again when opened.
    Value(String),
    /// Text as it was shown, for output with no value NUON can write.
    Text(String),
    /// Markdown, drawn formatted when opened.
    Markdown(String),
    /// An error as it was shown.
    Error(String),
    /// A Note.
    Note(String),
}

impl Output {
    /// What it holds: NUON for a value, else its text.
    pub fn text(&self) -> &str {
        match self {
            Self::Value(text)
            | Self::Text(text)
            | Self::Markdown(text)
            | Self::Error(text)
            | Self::Note(text) => text,
        }
    }
}

impl Notebook {
    /// A notebook of the current version.
    ///
    /// # Arguments
    ///
    /// * `entries` - The Entries, in order.
    pub fn new(entries: Vec<SavedEntry>) -> Self {
        Self {
            version: VERSION,
            entries,
        }
    }

    /// The notebook as the JSON its file holds.
    ///
    /// # Errors
    ///
    /// Returns [`NotebookError::Format`] if it cannot be written as JSON.
    pub fn to_json(&self) -> Result<String, NotebookError> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    /// Reads a notebook file's JSON.
    ///
    /// # Arguments
    ///
    /// * `json` - The file's text.
    ///
    /// # Errors
    ///
    /// Returns [`NotebookError::Format`] for text that is not a notebook,
    /// and [`NotebookError::Version`] for one a newer jake wrote.
    pub fn from_json(json: &str) -> Result<Self, NotebookError> {
        let notebook: Self = serde_json::from_str(json)?;
        if notebook.version > VERSION {
            return Err(NotebookError::Version(notebook.version));
        }
        Ok(notebook)
    }
}

/// The sources as a Nushell script, a blank line between Entries.
///
/// # Arguments
///
/// * `sources` - Each Entry's pipeline, in order.
pub fn script<'a>(sources: impl IntoIterator<Item = &'a str>) -> String {
    let mut script = sources
        .into_iter()
        .map(str::trim_end)
        .filter(|source| !source.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    script.push('\n');
    script
}

/// One Block as Markdown shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shown {
    /// Markdown to include as it is, such as a table from `to md`.
    Markdown(String),
    /// Text to show as it was printed.
    Text(String),
    /// A Note, shown in italics.
    Note(String),
}

/// The Entries as a Markdown document: each source in a `nushell` code
/// block, followed by its output.
///
/// # Arguments
///
/// * `entries` - Each Entry's source and output, in order.
pub fn markdown(entries: &[(String, Vec<Shown>)]) -> String {
    let mut document = String::new();
    for (source, shown) in entries {
        document.push_str(&fenced(source.trim_end(), "nushell"));
        for output in shown {
            document.push('\n');
            match output {
                Shown::Markdown(markdown) => {
                    document.push_str(markdown.trim_end());
                    document.push('\n');
                }
                Shown::Text(text) => document.push_str(&fenced(text.trim_end(), "text")),
                Shown::Note(note) => {
                    document.push('_');
                    document.push_str(note.trim());
                    document.push_str("_\n");
                }
            }
        }
        document.push('\n');
    }
    document.truncate(document.trim_end().len());
    document.push('\n');
    document
}

/// `text` in a code block whose fence is longer than any run of backticks
/// inside it, so the text cannot end the block early.
fn fenced(text: &str, info: &str) -> String {
    let longest = text
        .split(|character| character != '`')
        .map(str::len)
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}{info}\n{text}\n{fence}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_output_gives_its_text() {
        let outputs = [
            Output::Value("[1, 2]".into()),
            Output::Text("hi".into()),
            Output::Markdown("# h".into()),
            Output::Error("boom".into()),
            Output::Note("note".into()),
        ];

        let texts: Vec<&str> = outputs.iter().map(Output::text).collect();

        assert_eq!(texts, ["[1, 2]", "hi", "# h", "boom", "note"]);
    }

    #[test]
    fn a_notebook_survives_its_json() {
        let notebook = Notebook::new(vec![SavedEntry {
            source: "ls | first".into(),
            outputs: vec![
                Output::Value("[[name]; [a]]".into()),
                Output::Text("plain".into()),
                Output::Markdown("# Title".into()),
                Output::Error("Error: boom".into()),
                Output::Note("empty list".into()),
            ],
        }]);

        let json = notebook.to_json().expect("writes");
        let read = Notebook::from_json(&json).expect("reads");

        assert_eq!(read, notebook);
        assert!(json.contains(r#""kind": "value""#));
    }

    #[test]
    fn a_newer_notebook_is_refused() {
        let json = r#"{"version": 99, "entries": []}"#;

        let read = Notebook::from_json(json);

        assert!(matches!(read, Err(NotebookError::Version(99))));
    }

    #[test]
    fn other_json_is_not_a_notebook() {
        let read = Notebook::from_json(r#"{"name": "x"}"#);

        assert!(matches!(read, Err(NotebookError::Format(_))));
    }

    #[test]
    fn the_script_is_the_sources_apart() {
        let script = script(["ls", "", "cd src  \n", "let x = 1"]);

        assert_eq!(script, "ls\n\ncd src\n\nlet x = 1\n");
    }

    #[test]
    fn markdown_fences_sources_and_text_and_keeps_tables() {
        let entries = vec![
            (
                "ls".to_string(),
                vec![Shown::Markdown("| name |\n| --- |\n| a |\n".into())],
            ),
            (
                "'hi'".to_string(),
                vec![Shown::Text("hi".into()), Shown::Note("empty list".into())],
            ),
        ];

        let document = markdown(&entries);

        assert_eq!(
            document,
            "```nushell\nls\n```\n\n| name |\n| --- |\n| a |\n\n\
             ```nushell\n'hi'\n```\n\n```text\nhi\n```\n\n_empty list_\n"
        );
    }

    #[test]
    fn a_fence_outlasts_the_backticks_inside() {
        let fenced = fenced("a ```` b", "text");

        assert_eq!(fenced, "`````text\na ```` b\n`````\n");
    }
}
