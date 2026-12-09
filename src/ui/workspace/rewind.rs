//! Rewinding the Session to before an Entry ran, and undoing that.

use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{Icon, Sizable as _};
use gpui::{AnyElement, Context, IntoElement, Window};

use super::{BlockView, Entry, EntryKind, EntryState, Workspace};
use crate::engine::{Restored, Status};
use crate::model::{EntryId, Span, TextStyle};

/// What a Rewind Entry says happened.
const REWOUND: &str = "The Session is as it was before this ran: its variables, $env, working \
     directory, definitions and overlays. Files, stor, background jobs and plugin processes \
     stay as they are.";

/// What a Rewind Entry says once undone.
const UNDONE: &str = "Undone: the Session is as it was before the rewind.";

impl Workspace {
    /// The Rewind button of a pipeline's header, or the Undo button of a
    /// Rewind Entry's, while nothing runs.
    pub(super) fn rewind_button(
        &self,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.idle() || entry.snapshot.is_none() {
            return None;
        }
        let id = entry.id;
        match entry.kind {
            EntryKind::Pipeline => Some(
                Button::new(("rewind", id.0))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(gpui::assets::IconName::Rewind))
                    .tooltip("Rewind to here: make the Session as it was before this ran")
                    .on_click(cx.listener(move |this, _, _, cx| this.rewind(id, cx)))
                    .into_any_element(),
            ),
            EntryKind::Rewind => Some(
                Button::new(("rewind-undo", id.0))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(gpui::assets::IconName::Undo2))
                    .label("Undo")
                    .tooltip("Make the Session as it was before this rewind")
                    .on_click(cx.listener(move |this, _, _, cx| this.undo_rewind(id, cx)))
                    .into_any_element(),
            ),
            EntryKind::Comparison | EntryKind::Branch => None,
        }
    }

    /// Makes the Session as it was before an Entry ran, and adds a Rewind
    /// Entry that says so and keeps the Session as it is now, to undo it.
    fn rewind(&mut self, entry: EntryId, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let (Some(before), Some(now)) =
            (self.entries[index].snapshot.clone(), self.snapshot.clone())
        else {
            return;
        };
        let id = EntryId(self.next_entry);
        self.next_entry += 1;
        let shown = &self.entries[index];
        let mut rewind = Entry::new(
            id,
            shown.source.clone(),
            shown.source_text.clone(),
            EntryState::Done {
                status: Status::Done,
                exit_code: 0,
                duration: std::time::Duration::ZERO,
            },
        );
        rewind.kind = EntryKind::Rewind;
        rewind.prompt.left = vec![vec![Span {
            text: "Rewound to before".into(),
            style: TextStyle::default(),
        }]];
        rewind.snapshot = Some(now);
        rewind.blocks = vec![BlockView::Note(REWOUND.into())];
        self.entries.push(rewind);
        let count = self.entries.len();
        self.list.splice(count - 1..count - 1, 1);
        self.list.scroll_to_end();
        self.engine.restore(before);
        cx.notify();
    }

    /// Makes the Session as it was before a rewind, once.
    fn undo_rewind(&mut self, entry: EntryId, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let Some(before) = self.entries[index].snapshot.take() else {
            return;
        };
        self.entries[index].blocks = vec![BlockView::Note(UNDONE.into())];
        self.remeasure(entry);
        self.engine.restore(before);
        cx.notify();
    }

    /// Takes up a Session kept from before, as the engine made it again.
    pub(super) fn on_restored(
        &mut self,
        restored: Restored,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prompt = restored.prompt;
        self.cwd = restored.cwd.into();
        self.set_snapshot(restored.snapshot, window, cx);
        self.refresh_scope(cx);
        self.refresh_sources(cx);
        self.next_agent_call(window, cx);
        cx.notify();
    }
}
