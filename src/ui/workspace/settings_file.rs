//! jake's settings file: opening it in jake, an editor or the system's
//! apps, and putting it into effect whenever it is saved, by `save` in the
//! Transcript as much as by jake's menus.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use gpui::component::WindowExt as _;
use gpui::component::notification::Notification;
use gpui::{Context, Task, Window};
use notify_debouncer_full::notify::{self, RecommendedWatcher, RecursiveMode};
use notify_debouncer_full::{DebounceEventResult, Debouncer, RecommendedCache, new_debouncer};
use nu_protocol::Span;

use super::Workspace;
use super::live::FILE_SETTLE;
use crate::refine::nu_quote;
use crate::settings::Settings;
use crate::ui::actions::OpenWith;

/// Watches the settings file while the window is open. Dropping it stops.
pub(super) struct SettingsWatch {
    _watcher: Debouncer<RecommendedWatcher, RecommendedCache>,
    _task: Task<()>,
}

impl Workspace {
    /// Watches the settings file, and puts it into effect each time it is
    /// saved.
    ///
    /// # Returns
    ///
    /// The watch, or `None` when the file's folder can't be made or
    /// watched; the window then keeps the settings it started with.
    pub(super) fn watch_settings_file(
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<SettingsWatch> {
        let path = Settings::path().ok()?;
        let (folder, name) = (path.parent()?, path.file_name()?.to_os_string());
        let (wake, woken) = async_channel::unbounded();
        let watcher = watch_file(folder, name, wake)
            .inspect_err(|err| log::error!("watching {}: {err}", path.display()))
            .ok()?;
        let task = cx.spawn_in(window, async move |this, cx| {
            while woken.recv().await.is_ok() {
                let changed = this.update_in(cx, |this, window, cx| {
                    this.settings_file_changed(window, cx);
                });
                if changed.is_err() {
                    break;
                }
            }
        });
        Some(SettingsWatch {
            _watcher: watcher,
            _task: task,
        })
    }

    /// Puts the settings file into effect, unless it holds what this
    /// window has, as it does after the window's own save.
    fn settings_file_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match Settings::load() {
            Ok(saved) if saved == self.settings => {}
            Ok(saved) => {
                let width = self.settings.table_width;
                self.settings = saved;
                self.apply_settings(width, window, cx);
                cx.notify();
            }
            Err(err) => window.push_notification(
                Notification::error(format!("{err}. The window keeps its settings.")),
                cx,
            ),
        }
    }

    /// Opens the settings file where `with` says. The file is saved first,
    /// so it names every setting, unless it holds edits that don't parse.
    ///
    /// # Arguments
    ///
    /// * `with` - Where it opens.
    /// * `window` - The window, for notifications.
    /// * `cx` - The view's context.
    pub(super) fn open_settings_file(
        &mut self,
        with: OpenWith,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved = Settings::load().and_then(|saved| saved.save());
        if let Err(err) = saved {
            window.push_notification(Notification::error(err.to_string()), cx);
        }
        let Ok(path) = Settings::path() else {
            return;
        };
        match with {
            OpenWith::Jake => {
                self.run(format!("open {}", nu_quote(&path)), cx);
            }
            OpenWith::Editor => self.open_in_editor(&path, window, cx),
            OpenWith::DefaultApp => cx.open_with_system(&path),
            OpenWith::FileManager => cx.reveal_path(&path),
        }
    }

    /// Runs the user's editor on `path` as an Entry, so one that runs in
    /// a terminal gets a Terminal Block.
    fn open_in_editor(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(snapshot) = &self.snapshot else {
            return;
        };
        let editor =
            nu_cmd_base::util::get_editor(&snapshot.engine_state, &snapshot.stack, Span::unknown());
        match editor {
            Ok((program, args)) => {
                self.run(editor_source(&program, &args, path), cx);
            }
            Err(err) => window.push_notification(
                Notification::error(format!(
                    "{err}. Set $env.config.buffer_editor, $env.VISUAL or $env.EDITOR."
                )),
                cx,
            ),
        }
    }
}

/// Watches `folder` for changes to the file called `name`. The folder
/// rather than the file, since a save puts a new file in place of the old.
///
/// # Arguments
///
/// * `folder` - The folder, made if it doesn't exist yet.
/// * `name` - The file's name in it.
/// * `wake` - Gets a message after each burst of changes to the file.
///
/// # Errors
///
/// Returns an error when the folder can't be made or watched.
fn watch_file(
    folder: &Path,
    name: OsString,
    wake: async_channel::Sender<()>,
) -> notify::Result<Debouncer<RecommendedWatcher, RecommendedCache>> {
    std::fs::create_dir_all(folder)?;
    let mut watcher = new_debouncer(FILE_SETTLE, None, move |events: DebounceEventResult| {
        let touched = events
            .is_ok_and(|events| names_file(events.iter().flat_map(|event| &event.paths), &name));
        if touched {
            let _ = wake.try_send(());
        }
    })?;
    watcher.watch(folder, RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

/// Whether any of `paths` is a file called `name`, so a change beside it,
/// such as to `layouts.json`, doesn't count.
fn names_file<'a>(mut paths: impl Iterator<Item = &'a PathBuf>, name: &OsStr) -> bool {
    paths.any(|path| path.file_name() == Some(name))
}

/// The pipeline that runs `program` with `args` on `path`, such as
/// `^code --wait /tmp/settings.json`.
fn editor_source(program: &str, args: &[String], path: &Path) -> String {
    std::iter::once(format!("^{}", nu_quote(Path::new(program))))
        .chain(args.iter().map(|arg| nu_quote(Path::new(arg))))
        .chain(std::iter::once(nu_quote(path)))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_editor_runs_as_an_external_command_on_the_file() {
        let path = Path::new("/Users/me/Library/Application Support/jake/settings.json");

        let plain = editor_source("nvim", &[], path);
        let with_args = editor_source("code", &["--wait".to_string()], path);

        assert_eq!(
            plain,
            "^nvim `/Users/me/Library/Application Support/jake/settings.json`"
        );
        assert_eq!(
            with_args,
            "^code `--wait` `/Users/me/Library/Application Support/jake/settings.json`"
        );
    }

    #[test]
    fn only_a_change_to_the_settings_file_counts() {
        let folder = Path::new("/config/jake");
        let settings = [folder.join("settings.json")];
        let beside = [
            folder.join("layouts.json"),
            folder.join("settings.json.tmp"),
        ];
        let name = OsStr::new("settings.json");

        assert!(names_file(settings.iter(), name));
        assert!(names_file(beside.iter().chain(&settings), name));
        assert!(!names_file(beside.iter(), name));
    }

    #[test]
    fn an_editor_whose_path_has_a_space_is_one_word() {
        let source = editor_source("/Apps/My Editor/bin/edit", &[], Path::new("/tmp/s.json"));

        assert_eq!(source, "^`/Apps/My Editor/bin/edit` /tmp/s.json");
    }
}
