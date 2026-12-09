//! Joins in the Transcript: the Join button on an Entry, the line above the
//! prompt while one result waits for another, and the Join Builder that
//! opens under the second.

use std::time::Duration;

use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{Icon, Selectable as _, Sizable as _};
use gpui::{AnyElement, App, AppContext as _, Context, IntoElement, Window};

use super::compare::PickBar;
use super::{EntryKind, EntryState, Workspace};
use crate::join::{self, Join};
use crate::model::EntryId;
use crate::refine::{self, Refinement};
use crate::ui::join::{JoinEvent, JoinRequest, JoinSide, JoinView};

/// A join applied, to write once an Entry has kept its second table in a
/// variable.
pub(super) struct PendingJoin {
    /// The Entry that keeps the second table, if one was run.
    pub(super) prepare: Option<EntryId>,
    /// The Entry whose pipeline the join follows.
    left: EntryId,
    join: Join,
}

/// How long a table may have taken to make before a join keeps it in a
/// variable rather than making it again.
const SLOW: Duration = Duration::from_secs(2);

impl Workspace {
    /// An Entry's result as one side of a join: a list of records.
    fn join_side(&self, entry: EntryId, cx: &App) -> Option<JoinSide> {
        let shown = &self.entries[self.position(entry)?];
        if shown.kind != EntryKind::Pipeline || !matches!(shown.state, EntryState::Done { .. }) {
            return None;
        }
        let table = self.table(entry, shown.result?, cx)?;
        let table = table.read(cx);
        if !table.pivotable() {
            return None;
        }
        Some(JoinSide {
            source: shown.source_text.clone(),
            value: table.value()?.clone(),
        })
    }

    /// The Join button: picks this Entry's result, or opens the Join
    /// Builder for the one picked before and this one.
    pub(super) fn join_button(&self, entry: EntryId, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.join_side(entry, cx)?;
        let picked = self.joining;
        let (label, tooltip) = match picked {
            Some(picked) if picked == entry => ("Joining", "Pick it again to stop joining"),
            Some(_) => ("Join with", "Join the result picked first with this one"),
            None => ("Join", "Pick this result, then another to join it with"),
        };
        Some(
            Button::new(("join", entry.0))
                .ghost()
                .xsmall()
                .icon(Icon::new(gpui::assets::IconName::Combine))
                .label(label)
                .selected(picked == Some(entry))
                .tooltip(tooltip)
                .on_click(
                    cx.listener(move |this, _, window, cx| this.pick_to_join(entry, window, cx)),
                )
                .into_any_element(),
        )
    }

    /// Picks an Entry's result to join. The second pick opens the Join
    /// Builder under it; picking the first again forgets it.
    fn pick_to_join(&mut self, entry: EntryId, window: &mut Window, cx: &mut Context<Self>) {
        match self.joining.take() {
            Some(picked) if picked == entry => {}
            Some(picked) => self.open_join(picked, entry, window, cx),
            None => self.joining = Some(entry),
        }
        cx.notify();
    }

    /// Opens the Join Builder for `left` joined with `right`, under `right`.
    fn open_join(
        &mut self,
        left: EntryId,
        right: EntryId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(left_side), Some(right_side), Some(index)) = (
            self.join_side(left, cx),
            self.join_side(right, cx),
            self.position(right),
        ) else {
            return;
        };
        let shown = &self.entries[index];
        let base = refine::base(&shown.source_text, shown.pipeline.as_deref(), None).to_string();
        let slow = matches!(shown.state, EntryState::Done { duration, .. } if duration >= SLOW);
        let (right_code, prepare) = match slow {
            true => {
                let name = join::variable_for(&base);
                (format!("${name}"), Some(format!("let {name} = {base}")))
            }
            false => (join::argument(&base).into_owned(), None),
        };
        let request = JoinRequest {
            left: left_side,
            right: right_side,
            right_code,
            prepare,
        };
        let view = cx.new(|cx| JoinView::new(request, window, cx));
        cx.subscribe_in(
            &view,
            window,
            move |this, _, event: &JoinEvent, window, cx| {
                match event {
                    JoinEvent::Close => {
                        if let Some(index) = this.position(right) {
                            this.entries[index].join = None;
                        }
                    }
                    JoinEvent::Apply { join, prepare } => {
                        let ran = prepare
                            .clone()
                            .and_then(|prepare| this.run(prepare, window, cx));
                        let pending = PendingJoin {
                            prepare: ran,
                            left,
                            join: join.clone(),
                        };
                        match ran {
                            Some(_) => this.pending_join = Some(pending),
                            None => this.write_join(&pending, cx),
                        }
                    }
                }
                this.remeasure(right);
                cx.notify();
            },
        )
        .detach();
        self.entries[index].join = Some(view);
        self.remeasure(right);
    }

    /// Writes a join after its first Entry's pipeline in the Prompt Editor.
    pub(super) fn write_join(&mut self, pending: &PendingJoin, cx: &mut Context<Self>) {
        let block = self
            .position(pending.left)
            .and_then(|index| self.entries[index].result);
        if let Some(block) = block {
            self.refine(
                pending.left,
                block,
                &Refinement::Join(pending.join.clone()),
                cx,
            );
        }
    }

    /// The line above the prompt while a picked result waits for another
    /// to join with.
    pub(super) fn joining_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.pick_bar(
            PickBar {
                id: "join-cancel",
                doing: "Joining",
                entry: self.joining?,
                hint: "pick Join on another Entry",
            },
            |this| this.joining = None,
            cx,
        )
    }
}
