//! Branching: a second window whose Session starts as this one was before
//! an Entry ran, to try another approach beside the first.

use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::notification::Notification;
use gpui::component::{Icon, Root, Sizable as _, WindowExt as _};
use gpui::{AnyElement, AppContext as _, Context, IntoElement, Window, point, px};

use super::{BlockView, Entry, EntryKind, EntryState, Started, Workspace};
use crate::engine::{self, Status};
use crate::model::{EntryId, Line, Span, TextStyle};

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
            Button::new(("branch", id.0))
                .ghost()
                .xsmall()
                .icon(Icon::new(gpui::assets::IconName::GitBranch))
                .tooltip("Branch from here: a new window on the Session as it was before this ran")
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
        let id = EntryId(self.next_entry);
        self.next_entry += 1;
        let mut note = Entry::new(
            id,
            source,
            source_text,
            EntryState::Done {
                status: Status::Done,
                exit_code: 0,
                duration: std::time::Duration::ZERO,
            },
        );
        note.kind = EntryKind::Branch;
        note.prompt.left = vec![vec![Span {
            text: "Branched from before".into(),
            style: TextStyle::default(),
        }]];
        note.blocks = vec![BlockView::Note(BRANCHED.into())];
        self.entries.push(note);
        let count = self.entries.len();
        self.list.splice(count - 1..count - 1, 1);
    }
}
