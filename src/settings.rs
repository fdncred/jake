//! jake's own settings, chosen in the Settings dialog and kept in
//! `settings.json` in jake's configuration directory.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors reading or writing the settings file.
#[derive(Debug, Error)]
pub enum SettingsError {
    /// The system has no configuration directory.
    #[error("there is no configuration directory to keep settings in")]
    NoConfigDir,
    /// Reading or writing the file failed.
    #[error("settings file {path}: {source}")]
    Io {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: std::io::Error,
    },
    /// The file is not valid settings JSON.
    #[error("settings file {path}: {source}")]
    Json {
        /// The file.
        path: PathBuf,
        /// What went wrong.
        source: serde_json::Error,
    },
}

/// Light, dark, or whatever the system uses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// Follow the system appearance.
    #[default]
    System,
    /// Always light.
    Light,
    /// Always dark.
    Dark,
}

impl ThemeChoice {
    /// Every choice, in the order the Settings menu lists them.
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    /// The name the Settings menu shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "Match System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

/// How tables are drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TableStyle {
    /// `nu_plugin_render`'s card: header band, zebra rows, no lines, in the
    /// interface font with tabular digits.
    #[default]
    Card,
    /// The lines of `$env.config.table.mode`, in the monospace font.
    Lines,
    /// The card, in the monospace font.
    CardMono,
}

impl TableStyle {
    /// Every style, in the order the Settings dialog lists them.
    pub const ALL: [Self; 3] = [Self::Card, Self::Lines, Self::CardMono];

    /// The name the Settings dialog shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::Card => "Card",
            Self::Lines => "Lines of table.mode",
            Self::CardMono => "Card, monospace",
        }
    }

    /// Whether cells use the monospace font.
    pub fn monospace(self) -> bool {
        matches!(self, Self::Lines | Self::CardMono)
    }
}

/// How a table Block opens: drawn, or as the text `table` prints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TableViewChoice {
    /// Drawn in the Table Style.
    #[default]
    Drawn,
    /// The text `table` prints.
    Text,
}

impl TableViewChoice {
    /// Both views, in the order the Settings menu lists them.
    pub const ALL: [Self; 2] = [Self::Drawn, Self::Text];

    /// The name the Settings menu shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::Drawn => "Drawn",
            Self::Text => "Text, as table prints it",
        }
    }
}

/// The Table Width choices the Settings menu offers, in columns; 0 is no
/// limit. The settings file takes any width.
pub const TABLE_WIDTHS: [u32; 4] = [0, 80, 120, 200];

/// The Settings menu's name for a Table Width.
pub fn table_width_label(width: u32) -> String {
    match width {
        0 => "No Limit".to_string(),
        columns => format!("{columns} Columns"),
    }
}

/// What Cmd+C puts on the clipboard for a range of table cells.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CopyFormat {
    /// What `table` prints for the selected rows and columns.
    #[default]
    Table,
    /// Header and rows, columns padded with spaces, no lines.
    Aligned,
    /// Tab-separated cells, for spreadsheets.
    Tsv,
}

impl CopyFormat {
    /// Every format, in the order the Settings dialog lists them.
    pub const ALL: [Self; 3] = [Self::Table, Self::Aligned, Self::Tsv];

    /// The name the Settings dialog shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::Table => "As table prints it",
            Self::Aligned => "Aligned plain text",
            Self::Tsv => "Tab-separated (TSV)",
        }
    }
}

/// What a double-click on a nested list or record in a drawn table does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NestedDoubleClick {
    /// Opens the Cell Inspector on it, as on any other cell.
    #[default]
    Inspect,
    /// Opens it as its own Block.
    Open,
}

impl NestedDoubleClick {
    /// Both choices, in the order the Settings menu lists them.
    pub const ALL: [Self; 2] = [Self::Inspect, Self::Open];

    /// The name the Settings menu shows.
    pub fn label(self) -> &'static str {
        match self {
            Self::Inspect => "Inspect it",
            Self::Open => "Open it as its own Block",
        }
    }
}

/// What the Settings dialog changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Light or dark.
    pub theme: ThemeChoice,
    /// How tables look.
    pub table_style: TableStyle,
    /// What copying table cells yields.
    pub copy_format: CopyFormat,
    /// How table Blocks open.
    pub table_view: TableViewChoice,
    /// The columns `table` may use for its text when not given `--width`;
    /// 0 for as wide as the content, so no column is cut to `...`.
    pub table_width: u32,
    /// Base text size in points.
    pub font_size: f32,
    /// The monospace font, or empty to pick the best one installed.
    pub mono_font: String,
    /// The tallest an output block grows, as a fraction of the viewport,
    /// before it scrolls on its own.
    pub block_max_height: f32,
    /// Whether drawn tables shade number, size and duration cells with a
    /// bar as long as the value.
    pub data_bars: bool,
    /// What a double-click on a nested list or record does.
    pub nested_double_click: NestedDoubleClick,
    /// Whether the Prompt Editor shows Signature Help and parse errors
    /// above the text being typed.
    pub signature_help: bool,
    /// Whether an Entry whose pipeline has Stages opens its Stage strip when
    /// it finishes. Opening it runs the Safe Stages again, so it is off unless
    /// asked for.
    pub open_stages: bool,
    /// Whether Probes run past commands that change things outside jake,
    /// such as `save`, with those commands only recording what they would do.
    pub preview_effects: bool,
    /// Whether `rm` moves what it deletes to the Trash unless given
    /// `--permanent`, as `$env.config.rm.always_trash = true` makes it.
    pub rm_to_trash: bool,
    /// Whether a result's headers show a funnel, which opens the column's
    /// Value Checklist.
    pub column_funnels: bool,
    /// Whether Tab after a command such as `where` offers the columns of the
    /// data reaching it, which it probes for.
    pub column_completion: bool,
    /// Whether alt-dragging a number, size, duration or date in the Prompt
    /// Editor steps it.
    pub scrub: bool,
    /// Whether a file opened from a file manager or jake's command line
    /// reloads when it changes, as a Live Entry.
    pub reload_opened_files: bool,
    /// Whether holding alt over a cell marks the code that made its value.
    pub cell_origin: bool,
    /// Whether coding agents can run pipelines in the first window's
    /// Session, through `jake mcp`.
    pub agents: bool,
}

/// A part of jake that acts without being asked, which the Settings menu
/// can turn off.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Feature {
    /// Probes run past `save`, `rm` and other commands that change things,
    /// which record what they would do instead.
    PreviewEffects,
    /// `rm` moves what it deletes to the Trash unless given `--permanent`.
    RmToTrash,
    /// A result's headers show a funnel on hover, which opens the column's
    /// Value Checklist.
    ColumnFunnels,
    /// Tab after a command such as `where` offers the columns of the data
    /// reaching it.
    ColumnCompletion,
    /// Alt-dragging a number, size, duration or date in the Prompt Editor
    /// steps it.
    Scrub,
    /// A file opened from a file manager or the command line reloads when
    /// it changes.
    ReloadOpenedFiles,
    /// Holding alt over a cell marks the code that made its value.
    CellOrigin,
    /// Coding agents run pipelines in the first window's Session, through
    /// `jake mcp`. Off unless turned on, since it takes connections.
    Agents,
}

impl Feature {
    /// Every feature, in the order the menus list them.
    pub const ALL: [Self; 8] = [
        Self::PreviewEffects,
        Self::RmToTrash,
        Self::ColumnFunnels,
        Self::ColumnCompletion,
        Self::Scrub,
        Self::ReloadOpenedFiles,
        Self::CellOrigin,
        Self::Agents,
    ];

    /// Its name in the menus.
    pub fn label(self) -> &'static str {
        match self {
            Self::PreviewEffects => "Preview Past Writes",
            Self::RmToTrash => "rm Moves to Trash",
            Self::ColumnFunnels => "Column Funnels",
            Self::ColumnCompletion => "Column Completion",
            Self::Scrub => "Scrub Literals",
            Self::ReloadOpenedFiles => "Reload Opened Files",
            Self::CellOrigin => "Cell Origin",
            Self::Agents => "Agents",
        }
    }

    /// What it does, as the Settings dialog explains it.
    pub fn description(self) -> &'static str {
        match self {
            Self::PreviewEffects => {
                "Let previews run past save, rm and other changes, recording what they would do \
                 instead of doing it."
            }
            Self::RmToTrash => {
                "rm moves files to the Trash, and rm --permanent still deletes them."
            }
            Self::ColumnFunnels => "Filter a column by its values from a funnel in its header.",
            Self::ColumnCompletion => {
                "Press Tab after where, select and similar commands for the columns of the data \
                 reaching them."
            }
            Self::Scrub => {
                "Hold alt and drag a number, size, duration or date in the prompt to change it."
            }
            Self::ReloadOpenedFiles => {
                "Reload a file opened from a file manager or the command line when it changes."
            }
            Self::CellOrigin => "Hold alt over a cell to see the code that made its value.",
            Self::Agents => {
                "Let a coding agent on this computer, such as Claude Code, run Nushell in the \
                 first window through jake mcp."
            }
        }
    }

    /// Whether `settings` turn it on.
    pub fn enabled(self, settings: &Settings) -> bool {
        match self {
            Self::PreviewEffects => settings.preview_effects,
            Self::RmToTrash => settings.rm_to_trash,
            Self::ColumnFunnels => settings.column_funnels,
            Self::ColumnCompletion => settings.column_completion,
            Self::Scrub => settings.scrub,
            Self::ReloadOpenedFiles => settings.reload_opened_files,
            Self::CellOrigin => settings.cell_origin,
            Self::Agents => settings.agents,
        }
    }

    /// Turns it on or off in `settings`.
    pub fn set(self, settings: &mut Settings, on: bool) {
        match self {
            Self::PreviewEffects => settings.preview_effects = on,
            Self::RmToTrash => settings.rm_to_trash = on,
            Self::ColumnFunnels => settings.column_funnels = on,
            Self::ColumnCompletion => settings.column_completion = on,
            Self::Scrub => settings.scrub = on,
            Self::ReloadOpenedFiles => settings.reload_opened_files = on,
            Self::CellOrigin => settings.cell_origin = on,
            Self::Agents => settings.agents = on,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            table_style: TableStyle::Card,
            copy_format: CopyFormat::Table,
            table_view: TableViewChoice::Drawn,
            table_width: 0,
            font_size: 14.0,
            mono_font: String::new(),
            block_max_height: 0.65,
            data_bars: false,
            nested_double_click: NestedDoubleClick::Inspect,
            signature_help: true,
            open_stages: false,
            preview_effects: true,
            rm_to_trash: true,
            column_funnels: true,
            column_completion: true,
            scrub: true,
            reload_opened_files: true,
            cell_origin: true,
            agents: false,
        }
    }
}

/// The smallest and largest font sizes the View menu steps between.
pub const FONT_SIZE_RANGE: (f32, f32) = (10.0, 28.0);

impl Settings {
    /// Where the settings file lives.
    ///
    /// # Errors
    ///
    /// Returns [`SettingsError::NoConfigDir`] when the system has none.
    pub fn path() -> Result<PathBuf, SettingsError> {
        dirs::config_dir()
            .map(|dir| dir.join("jake").join("settings.json"))
            .ok_or(SettingsError::NoConfigDir)
    }

    /// Reads the settings file, or the defaults when there is none yet.
    ///
    /// # Errors
    ///
    /// Returns an error when the file exists but cannot be read or parsed.
    pub fn load() -> Result<Self, SettingsError> {
        let path = Self::path()?;
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                Self::from_json(&text).map_err(|source| SettingsError::Json { path, source })
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(source) => Err(SettingsError::Io { path, source }),
        }
    }

    /// Writes the settings file.
    ///
    /// # Errors
    ///
    /// Returns an error when the directory or file cannot be written.
    pub fn save(&self) -> Result<(), SettingsError> {
        let path = Self::path()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|source| SettingsError::Io {
                path: dir.to_path_buf(),
                source,
            })?;
        }
        let text = serde_json::to_string_pretty(self).map_err(|source| SettingsError::Json {
            path: path.clone(),
            source,
        })?;
        crate::files::write(&path, text).map_err(|source| SettingsError::Io { path, source })
    }

    /// Parses settings, filling anything missing with defaults and keeping
    /// the font size in range.
    fn from_json(text: &str) -> Result<Self, serde_json::Error> {
        let mut settings: Self = serde_json::from_str(text)?;
        settings.font_size = settings
            .font_size
            .clamp(FONT_SIZE_RANGE.0, FONT_SIZE_RANGE.1);
        settings.block_max_height = settings.block_max_height.clamp(0.2, 1.0);
        Ok(settings)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_take_defaults() {
        let settings = Settings::from_json(r#"{"copy_format": "tsv"}"#).expect("valid json");

        assert_eq!(settings.copy_format, CopyFormat::Tsv);
        assert_eq!(settings.table_style, TableStyle::Card);
        assert_eq!(settings.font_size, 14.0);
    }

    #[test]
    fn out_of_range_values_are_clamped() {
        let settings =
            Settings::from_json(r#"{"font_size": 99, "block_max_height": 4}"#).expect("valid");

        assert_eq!(settings.font_size, FONT_SIZE_RANGE.1);
        assert_eq!(settings.block_max_height, 1.0);
    }

    #[test]
    fn round_trips_through_json() {
        let settings = Settings {
            table_style: TableStyle::Lines,
            ..Settings::default()
        };

        let text = serde_json::to_string(&settings).expect("serializes");

        assert_eq!(Settings::from_json(&text).expect("parses"), settings);
        assert!(text.contains(r#""table_style":"lines""#));
    }

    #[test]
    fn table_view_and_width_read_from_json() {
        let settings = Settings::from_json(r#"{"table_view": "text", "table_width": 2000}"#)
            .expect("valid json");

        assert_eq!(settings.table_view, TableViewChoice::Text);
        assert_eq!(settings.table_width, 2000);
        assert!(!settings.data_bars, "off unless set");
        assert!(settings.signature_help, "on unless set");
        assert!(!settings.open_stages, "off unless set");
    }

    #[test]
    fn data_bars_read_from_json() {
        let settings = Settings::from_json(r#"{"data_bars": true}"#).expect("valid json");

        assert!(settings.data_bars);
    }

    #[test]
    fn nested_double_click_inspects_unless_set() {
        let unset = Settings::from_json("{}").expect("valid json");
        let set = Settings::from_json(r#"{"nested_double_click": "open"}"#).expect("valid json");

        assert_eq!(unset.nested_double_click, NestedDoubleClick::Inspect);
        assert_eq!(set.nested_double_click, NestedDoubleClick::Open);
    }

    #[test]
    fn open_stages_read_from_json() {
        let settings = Settings::from_json(r#"{"open_stages": true}"#).expect("valid json");

        assert!(settings.open_stages);
    }

    #[test]
    fn features_read_and_toggle() {
        let mut settings =
            Settings::from_json(r#"{"preview_effects": false}"#).expect("valid json");

        let before = Feature::PreviewEffects.enabled(&settings);
        Feature::PreviewEffects.set(&mut settings, true);

        assert!(!before);
        assert!(Feature::PreviewEffects.enabled(&settings));
        assert!(
            Feature::ALL
                .iter()
                .filter(|feature| **feature != Feature::Agents)
                .all(|feature| feature.enabled(&Settings::default())),
            "on unless set"
        );
        assert!(
            !Feature::Agents.enabled(&Settings::default()),
            "off unless set"
        );
    }
}
