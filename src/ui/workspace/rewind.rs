//! Rewind on an Entry. It takes back the Entry's last edit, or for one never
//! edited, rewinds the Session to before it ran, which the Entry then says
//! where it stands and can undo.

use gpui::assets::IconName;
use gpui::base::SelectableText;
use gpui::component::Disableable as _;
use gpui::{
    AnyElement, AppContext as _, Context, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement, Pixels, SharedString, Styled, Task, div, px,
};

use super::{Entry, EntryKind, Workspace};
use crate::engine::{Prompt, Restored, Snapshot};
use crate::model::EntryId;
use crate::ui::{Look, MonoText as _, icon_button};

/// What an Entry says once the Session was rewound to before it ran.
const REWOUND: &str = "Rewound to before this ran";

/// What a rewind leaves alone.
const KEPT: &str = "Files, stor, background jobs and plugin processes stay as they are.";

/// What an Entry says when its rewind has no change to name.
const UNCHANGED: &str = "Nothing in the Session was different.";

/// The room an Entry's header and the strip under it take, about.
const STRIP_ROOM: Pixels = px(180.);

/// A rewind to before an Entry ran, which the Entry shows until it is undone,
/// the Entry runs again, or the Session is rewound to another.
pub(super) struct Rewound {
    /// The Session as it was before the rewind, which Undo brings back.
    before: Snapshot,
    /// A line for each thing that changed, once they are worked out.
    changes: Vec<String>,
    /// Works out `changes`. Dropping a `Task` stops it, so an undone rewind
    /// takes it along.
    _comparing: Task<()>,
}

impl Rewound {
    /// What the Entry says, as plain text.
    pub(super) fn plain_text(&self) -> String {
        format!("{REWOUND}\n{}\n", self.changes.join("\n"))
    }
}

/// What an edit of an Entry replaced.
pub(super) struct Edit {
    /// The source before the edit.
    pub(super) replaced: SharedString,
    /// The prompt and the Session before the edited source ran, or `None`
    /// once nushell restarted.
    pub(super) before: Option<(Prompt, Snapshot)>,
}

/// What Rewind goes back to on an Entry.
#[derive(Debug, PartialEq, Eq)]
enum Target<'a> {
    /// The source before the last edit of `entry`, which is the Entry itself
    /// or the one above whose edit broke it.
    Edit { entry: EntryId, source: &'a str },
    /// The Session as it was before the Entry ran, since it was never
    /// edited.
    Session,
    /// Nothing more: each of its edits is taken back.
    Spent,
}

impl<'a> Target<'a> {
    /// What Rewind goes back to on `entry`, one of `entries`.
    fn of(entry: &'a Entry, entries: &'a [Entry]) -> Self {
        let last_edit = |edited: &'a Entry| {
            let edit = edited.edits.as_ref()?.last()?;
            Some(Self::Edit {
                entry: edited.id,
                source: &edit.replaced,
            })
        };
        entry
            .broken_by
            .filter(|_| !entry.state.went_well())
            .and_then(|breaker| entries.iter().find(|other| other.id == breaker))
            .and_then(last_edit)
            .or_else(|| last_edit(entry))
            .unwrap_or(match entry.edits {
                Some(_) => Self::Spent,
                None => Self::Session,
            })
    }
}

impl Workspace {
    /// The Rewind button of a pipeline's header, while nothing runs.
    pub(super) fn rewind_button(
        &self,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if entry.kind != EntryKind::Pipeline || entry.snapshot.is_none() || !self.idle() {
            return None;
        }
        let id = entry.id;
        let button = icon_button(("rewind", id.0), IconName::Rewind);
        let button = match Target::of(entry, &self.entries) {
            Target::Edit { entry, source } => button
                .tooltip(format!(
                    "Take back the edit: run {} again, then the Entries after it",
                    source.lines().next().unwrap_or_default()
                ))
                .on_click(cx.listener(move |this, _, _, cx| this.take_back_edit(entry, cx))),
            Target::Session => button
                // Again would change nothing but what Undo brings back.
                .disabled(self.rewound_to == Some(id))
                .tooltip("Rewind to here: make the Session as it was before this ran")
                .on_click(cx.listener(move |this, _, _, cx| this.rewind(id, cx))),
            Target::Spent => button
                .disabled(true)
                .tooltip("Back to its first source; each edit is taken back"),
        };
        Some(button.into_any_element())
    }

    /// Puts back the source an Entry had before its last edit, and the
    /// Session as it was before the edit ran, then runs the Entry again and
    /// the ones after it. After a restart they run on the new Session, not
    /// the one it replaced.
    fn take_back_edit(&mut self, entry: EntryId, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let edited = &mut self.entries[index];
        let Some(edit) = edited.edits.as_mut().and_then(Vec::pop) else {
            return;
        };
        edited.source_text = edit.replaced;
        if let Some((prompt, snapshot)) = edit.before {
            // Set here too, since the Entry starts again before the engine
            // says it has restored them.
            self.prompt = prompt;
            self.set_snapshot(snapshot.clone(), cx);
            self.engine.restore(snapshot);
        }
        self.drop_rewound();
        self.rerun_from(entry, None, true, cx);
    }

    /// Makes the Session as it was before an Entry ran, and has the Entry
    /// say so and keep the Session as it is now, to undo it.
    fn rewind(&mut self, entry: EntryId, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        let (Some(to), Some(before)) =
            (self.entries[index].snapshot.clone(), self.snapshot.clone())
        else {
            return;
        };
        self.engine.restore(to.clone());
        self.drop_rewound();
        let from = before.clone();
        // Off the main thread: it compares whole values, such as a big table
        // in a variable.
        let changes = cx.background_spawn(async move {
            crate::scope::restored(
                (&from.engine_state, &from.stack),
                (&to.engine_state, &to.stack),
            )
        });
        let comparing = cx.spawn(async move |this, cx| {
            let mut changes = changes.await;
            if changes.is_empty() {
                changes.push(UNCHANGED.into());
            }
            let _ = this.update(cx, |this, cx| {
                if let Some(index) = this.position(entry)
                    && let Some(rewound) = &mut this.entries[index].rewound
                {
                    rewound.changes = changes;
                    this.remeasure(entry);
                    cx.notify();
                }
            });
        });
        self.entries[index].rewound = Some(Rewound {
            before,
            changes: Vec::new(),
            _comparing: comparing,
        });
        self.rewound_to = Some(entry);
        // The header clicked may be the last thing in sight, with what it
        // says now past the end of the Transcript's part of the window.
        if let Some(bounds) = self.list.bounds_for_item(index) {
            let past = bounds.top() + STRIP_ROOM - self.list.viewport_bounds().bottom();
            self.list.scroll_by(past.max(px(0.)));
        }
        self.remeasure(entry);
        cx.notify();
    }

    /// Takes the strip off the Entry the Session was last rewound to, if one
    /// has it, since the Session goes elsewhere now.
    fn drop_rewound(&mut self) {
        let rewound = self
            .entries
            .iter_mut()
            .find_map(|entry| entry.rewound.take().map(|_| entry.id));
        if let Some(rewound) = rewound {
            self.remeasure(rewound);
        }
    }

    /// The prompt and the Session as they are now, for an edit to keep.
    pub(super) fn now(&self) -> Option<(Prompt, Snapshot)> {
        Some((self.prompt.clone(), self.snapshot.clone()?))
    }

    /// Makes the Session as it was before a rewind, and the Entry look as it
    /// did.
    fn undo_rewind(&mut self, entry: EntryId, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        if let Some(rewound) = self.entries[index].rewound.take() {
            self.engine.restore(rewound.before);
            self.rewound_to = None;
            self.remeasure(entry);
            cx.notify();
        }
    }

    /// The Session as it was before the rewind that last changed it, unless
    /// an Entry changed it since.
    pub(super) fn before_rewind(&self) -> Option<&Snapshot> {
        let index = self.position(self.rewound_to?)?;
        Some(&self.entries[index].rewound.as_ref()?.before)
    }

    /// The strip under an Entry's source once the Session was rewound to
    /// before it ran: what went back, and Undo.
    pub(super) fn rewound_strip(
        &self,
        entry: &Entry,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let rewound = entry.rewound.as_ref()?;
        let id = entry.id;
        let look = cx.global::<Look>();
        let palette = &look.palette;
        let undo = icon_button(("rewind-undo", id.0), IconName::Undo2)
            .label("Undo")
            .disabled(!self.idle())
            .tooltip("Make the Session as it was before this rewind");
        let changes = rewound.changes.iter().enumerate().map(|(line, change)| {
            div()
                .mono_text(look)
                .text_color(palette.ink)
                .child(SelectableText::new(("change", line), change.clone()))
        });
        Some(
            div()
                .id(("rewound", id.0))
                .flex()
                .flex_col()
                .gap_1()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .border_1()
                .border_color(palette.border)
                .bg(palette.surface)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_color(palette.success)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(REWOUND),
                        )
                        .child(
                            undo.on_click(
                                cx.listener(move |this, _, _, cx| this.undo_rewind(id, cx)),
                            ),
                        ),
                )
                .children(changes)
                .child(
                    div()
                        .text_size(look.font_size * 0.86)
                        .text_color(palette.faint)
                        .child(KEPT),
                )
                .into_any_element(),
        )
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::super::EntryState;
    use super::*;
    use crate::engine::Status;

    /// An Entry that went well or failed, and the sources its edits replaced.
    fn entry(id: u64, went_well: bool, replaced: Option<&[&'static str]>) -> Entry {
        let edit = |source: &&'static str| Edit {
            replaced: (*source).into(),
            before: None,
        };
        let state = EntryState::Done {
            status: if went_well {
                Status::Done
            } else {
                Status::Failed
            },
            exit_code: i64::from(!went_well),
            duration: Duration::ZERO,
        };
        Entry {
            edits: replaced.map(|sources| sources.iter().map(edit).collect()),
            ..Entry::new(EntryId(id), Vec::new(), "now".into(), state)
        }
    }

    #[test]
    fn rewind_takes_back_edits_newest_first_and_then_stops() {
        let edited = entry(1, true, Some(&["first", "second"]));
        let spent = entry(2, true, Some(&[]));
        let untouched = entry(3, true, None);

        assert_eq!(
            Target::of(&edited, &[]),
            Target::Edit {
                entry: EntryId(1),
                source: "second"
            }
        );
        assert_eq!(Target::of(&spent, &[]), Target::Spent);
        assert_eq!(Target::of(&untouched, &[]), Target::Session);
    }

    #[test]
    fn rewind_on_an_entry_an_edit_above_broke_takes_that_edit_back() {
        let above = [entry(1, true, Some(&["let rate = 0.25"]))];
        let broken = Entry {
            broken_by: Some(EntryId(1)),
            ..entry(2, false, None)
        };
        let fine = Entry {
            broken_by: Some(EntryId(1)),
            ..entry(2, true, None)
        };

        assert_eq!(
            Target::of(&broken, &above),
            Target::Edit {
                entry: EntryId(1),
                source: "let rate = 0.25"
            }
        );
        assert_eq!(Target::of(&fine, &above), Target::Session);
    }

    #[test]
    fn a_saved_transcript_says_what_a_rewind_changed() {
        let rewound = Rewound {
            before: crate::engine::test_snapshot(),
            changes: vec!["$a is 1 again. It was 2.".into(), "$b is gone.".into()],
            _comparing: Task::ready(()),
        };

        assert_eq!(
            rewound.plain_text(),
            "Rewound to before this ran\n$a is 1 again. It was 2.\n$b is gone.\n"
        );
    }
}
