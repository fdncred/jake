//! Rewinding the Session to before an Entry ran, and undoing that.

use std::time::Duration;

use gpui::assets::IconName;
use gpui::{AnyElement, Context, IntoElement};

use super::{BlockView, Entry, EntryKind, EntryState, Workspace};
use crate::engine::Restored;
use crate::model::EntryId;
use crate::ui::icon_button;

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
                icon_button(("rewind", id.0), IconName::Rewind)
                    .tooltip("Rewind to here: make the Session as it was before this ran")
                    .on_click(cx.listener(move |this, _, _, cx| this.rewind(id, cx)))
                    .into_any_element(),
            ),
            EntryKind::Rewind => Some(
                icon_button(("rewind-undo", id.0), IconName::Undo2)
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
        let shown = &self.entries[index];
        let (source, source_text) = (shown.source.clone(), shown.source_text.clone());
        let rewind = self.append(source, source_text, EntryState::done(Duration::ZERO));
        rewind.kind = EntryKind::Rewind;
        rewind.prompt.left = crate::ansi::parse("Rewound to before");
        rewind.snapshot = Some(now);
        rewind.blocks = vec![BlockView::Note(REWOUND.into())];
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
    pub(super) fn on_restored(&mut self, restored: Restored, cx: &mut Context<Self>) {
        self.prompt = restored.prompt;
        self.cwd = restored.cwd.into();
        self.set_snapshot(restored.snapshot, cx);
        self.refresh_scope(cx);
        self.refresh_sources(cx);
        self.next_agent_call(cx);
    }
}
