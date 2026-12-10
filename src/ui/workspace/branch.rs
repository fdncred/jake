//! Branching: a second window whose Session starts as this one was before
//! an Entry ran, to try another approach beside the first.

use std::time::Duration;

use gpui::assets::IconName;
use gpui::component::notification::Notification;
use gpui::component::{Root, WindowExt as _};
use gpui::{AnyElement, AppContext as _, Context, IntoElement, Window, point, px};

use super::{BlockView, Entry, EntryKind, EntryState, Started, Workspace};
use crate::engine;
use crate::model::{EntryId, Line};
use crate::ui::icon_button;

/// What a branch window's first Entry says.
const BRANCHED: &str = "This window's Session started as the other window's was before this \
     ran. The two run apart from here, but files, stor and plugin processes are the same ones.";

/// How far a branch's window opens from the window it branched from.
const CASCADE: f32 = 32.;

impl Workspace {
    /// The Branch button of a finished pipeline's header.
    pub(super) fn branch_button(
        &self,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let branchable = entry.kind == EntryKind::Pipeline
            && matches!(entry.state, EntryState::Done { .. })
            && entry.snapshot.is_some();
        if !branchable {
            return None;
        }
        let id = entry.id;
        Some(
            icon_button(("branch", id.0), IconName::GitBranch)
                .tooltip("Branch from here: try something else in a second window, from just before this ran")
                .on_click(cx.listener(move |this, _, window, cx| this.branch_from(id, window, cx)))
                .into_any_element(),
        )
    }

    /// Opens a window on a new Session that starts as this one was before
    /// an Entry ran.
    fn branch_from(&mut self, entry: EntryId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let shown = &self.entries[index];
        let Some(snapshot) = shown.snapshot.clone() else {
            return;
        };
        let (source, source_text) = (shown.source.clone(), shown.source_text.clone());
        let started = match engine::spawn_branch(snapshot, self.boot.use_history) {
            Ok((engine, events)) => Started {
                engine,
                events,
                branched: true,
            },
            Err(err) => {
                log::error!("could not start a branch: {err}");
                window
                    .push_notification(Notification::error(format!("Could not branch: {err}")), cx);
                return;
            }
        };
        let mut bounds = window.bounds();
        bounds.origin += point(px(CASCADE), px(CASCADE));
        let options = crate::ui::window_options(Some(bounds), true, cx);
        let (settings, boot) = (self.settings.clone(), self.boot);
        let opened = cx.open_window(options, move |window, cx| {
            let view = cx.new(|cx| {
                let mut branch = Workspace::with_engine(settings, boot, started, window, cx);
                branch.push_branch_note(source, source_text);
                branch
            });
            cx.new(|cx| Root::new(view, window, cx))
        });
        if let Err(err) = opened {
            log::error!("could not open a branch's window: {err:#}");
            window.push_notification(Notification::error(format!("Could not branch: {err}")), cx);
        }
    }

    /// Starts a branch's Transcript with an Entry naming the pipeline its
    /// Session was copied from before.
    fn push_branch_note(&mut self, source: Vec<Line>, source_text: gpui::SharedString) {
        let note = self.append(source, source_text, EntryState::done(Duration::ZERO));
        note.kind = EntryKind::Branch;
        note.prompt.left = crate::ansi::parse("Branched from before");
        note.blocks = vec![BlockView::Note(BRANCHED.into())];
    }
}
