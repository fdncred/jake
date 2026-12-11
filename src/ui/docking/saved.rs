//! Where the panes of jake's windows were left, kept in `layouts.json`
//! beside `settings.json`. It is a file of its own because each window holds
//! the settings it last read, and saving those would put back an old layout.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
use gpui::component::dock::{DockAreaState, PanelInfo, PanelState};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::settings::Settings;

/// The version of the arrangements in the file. One of another version is
/// ignored, so raise this when a window's panes change what they are for.
pub(super) const VERSION: usize = 1;

/// What the file holds for one window.
#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Saved {
    /// Where its panes are.
    #[serde(flatten)]
    pub(super) layout: DockAreaState,
    /// How wide the person made the part of the window they are in, where
    /// they don't fill it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) width: Option<f32>,
}

/// The file, or `None` when the system has no configuration directory. Tests
/// have none either, and a snapshot only the one `JAKE_SNAPSHOT_LAYOUTS`
/// names, so that they leave the person's own layouts alone.
pub(super) fn path() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    if cfg!(feature = "snapshot") && std::env::var_os("JAKE_SNAPSHOT").is_some() {
        return std::env::var_os("JAKE_SNAPSHOT_LAYOUTS").map(PathBuf::from);
    }
    Some(Settings::path().ok()?.with_file_name("layouts.json"))
}

/// The saved arrangement of `window`'s panes.
///
/// # Arguments
///
/// * `path` - The file.
/// * `window` - The name its arrangement is saved under.
/// * `panes` - The keys of the panes it has now.
///
/// # Returns
///
/// `None` when there is none, or when it can't be used: each pane has to be
/// in it once, since one left out could not be brought back.
pub(super) fn read(path: &Path, window: &str, panes: &[&str]) -> Option<Saved> {
    let saved = all(path).remove(window)?;
    let saved: Saved = serde_json::from_value(saved)
        .inspect_err(|err| log::warn!("ignoring the saved layout of {window}: {err}"))
        .ok()?;
    let layout = &saved.layout;
    let usable = layout.version == Some(VERSION) && holds_each_once(&layout.center, panes);
    usable.then_some(saved)
}

/// Saves `window`'s arrangement, keeping those of the other windows.
///
/// # Arguments
///
/// * `path` - The file.
/// * `window` - The name to save it under.
/// * `layout` - The arrangement.
///
/// # Errors
///
/// Returns an error when the file can't be written.
pub(super) fn write(path: &Path, window: &str, layout: &Saved) -> anyhow::Result<()> {
    let mut saved = all(path);
    saved.insert(window.to_string(), serde_json::to_value(layout)?);
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)
            .with_context(|| format!("could not create {}", folder.display()))?;
    }
    crate::files::write(path, serde_json::to_string_pretty(&saved)?)
        .with_context(|| format!("could not write {}", path.display()))
}

/// Every window's arrangement, or none when the file can't be read.
fn all(path: &Path) -> Map<String, Value> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Map::new();
    };
    serde_json::from_str(&text).unwrap_or_else(|err| {
        log::warn!("ignoring {}: {err}", path.display());
        Map::new()
    })
}

/// Whether an arrangement holds each of `panes` once, and nothing else.
fn holds_each_once(state: &PanelState, panes: &[&str]) -> bool {
    let mut held = Vec::with_capacity(panes.len());
    collect(state, &mut held);
    let mut wanted = panes.to_vec();
    held.sort_unstable();
    wanted.sort_unstable();
    held == wanted
}

/// Adds the keys of the panes in `state` that a layout would show: a pane on
/// its own, or directly in tabs.
fn collect<'a>(state: &'a PanelState, held: &mut Vec<&'a str>) {
    match &state.info {
        PanelInfo::Stack { .. } => {
            for child in &state.children {
                collect(child, held);
            }
        }
        PanelInfo::Tabs { .. } => held.extend(
            state
                .children
                .iter()
                .filter(|child| matches!(child.info, PanelInfo::Panel(_)))
                .map(|child| child.panel_name.as_str()),
        ),
        PanelInfo::Panel(_) => held.push(&state.panel_name),
    }
}

#[cfg(test)]
mod tests {
    use super::super::{column, pane, row, tabs};
    use super::*;

    const PANES: &[&str] = &["graph", "code", "data"];

    fn arrangement() -> PanelState {
        column([
            (pane("graph"), 0.),
            (row([(tabs(["code"]), 300.), (tabs(["data"]), 0.)]), 240.),
        ])
    }

    fn layout(center: PanelState, version: usize) -> Saved {
        let layout = DockAreaState {
            version: Some(version),
            center,
            ..DockAreaState::default()
        };
        Saved {
            layout,
            width: None,
        }
    }

    /// Where the panes of `window` are, as the file has it.
    fn center(file: &Scratch, window: &str, panes: &[&str]) -> Option<PanelState> {
        read(&file.0, window, panes).map(|saved| saved.layout.center)
    }

    /// A file of its own for one test, gone when dropped.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("jake-{name}-{}", std::process::id()));
            Self(folder.join("layouts.json"))
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            if let Some(folder) = self.0.parent() {
                let _ = std::fs::remove_dir_all(folder);
            }
        }
    }

    #[test]
    fn a_saved_arrangement_comes_back_beside_the_other_windows() {
        let file = Scratch::new("layouts-kept");
        let other = row([(pane("list"), 0.)]);

        write(&file.0, "debugger", &layout(arrangement(), VERSION)).expect("writes");
        write(&file.0, "designer", &layout(other.clone(), VERSION)).expect("writes");

        assert_eq!(center(&file, "debugger", PANES), Some(arrangement()));
        assert_eq!(center(&file, "designer", &["list"]), Some(other));
        assert_eq!(center(&file, "main", PANES), None);
    }

    #[test]
    fn a_width_is_kept_with_the_arrangement() {
        let file = Scratch::new("layouts-width");
        let mut saved = layout(arrangement(), VERSION);
        saved.width = Some(512.);

        write(&file.0, "main", &saved).expect("writes");
        write(&file.0, "debugger", &layout(arrangement(), VERSION)).expect("writes");

        let width = |window| read(&file.0, window, PANES).expect("usable").width;
        assert_eq!(width("main"), Some(512.));
        assert_eq!(width("debugger"), None);
        assert_eq!(center(&file, "main", PANES), Some(arrangement()));
    }

    #[test]
    fn an_arrangement_of_another_version_or_other_panes_is_ignored() {
        let file = Scratch::new("layouts-old");

        write(&file.0, "old", &layout(arrangement(), VERSION + 1)).expect("writes");
        write(&file.0, "now", &layout(arrangement(), VERSION)).expect("writes");

        assert_eq!(center(&file, "old", PANES), None);
        assert_eq!(center(&file, "now", &["graph", "code"]), None, "one extra");
        assert_eq!(
            center(&file, "now", &["graph", "code", "data", "output"]),
            None,
            "one missing"
        );
    }

    #[test]
    fn a_damaged_file_is_ignored_and_then_replaced() {
        let file = Scratch::new("layouts-damaged");
        write(&file.0, "debugger", &layout(arrangement(), VERSION)).expect("writes");
        std::fs::write(&file.0, "{ not json").expect("writes");

        assert_eq!(center(&file, "debugger", PANES), None);

        write(&file.0, "debugger", &layout(arrangement(), VERSION)).expect("writes");
        assert_eq!(center(&file, "debugger", PANES), Some(arrangement()));
    }

    #[test]
    fn a_pane_twice_or_out_of_reach_makes_an_arrangement_unusable() {
        let twice = row([(tabs(["code", "code"]), 0.), (pane("graph"), 0.)]);
        assert!(!holds_each_once(&twice, &["code", "graph"]));

        // Tabs inside tabs can't be shown, so what they hold is lost.
        let mut nested = tabs(["code"]);
        nested.children.push(tabs(["graph"]));
        assert!(!holds_each_once(&nested, &["code", "graph"]));
    }
}
