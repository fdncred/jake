//! Comparisons in the Transcript: the Compare button on an Entry, the line
//! above the prompt while one result waits for another, and the Entry that
//! shows what differs.

use std::time::Instant;

use gpui::assets::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{Selectable as _, Sizable as _};
use gpui::{
    AnyElement, App, AppContext as _, Context, IntoElement, ParentElement, SharedString, Styled,
    Window, div,
};

use super::{BlockView, EntryKind, EntryState, Workspace};
use crate::diff::{self, Comparison, Side, TableComparison};
use crate::model::{EntryId, Line, Paint, Span, TextStyle, plain_text};
use crate::ui::text::{TextKind, TextView};
use crate::ui::{Look, MonoText as _, icon_button};

/// What a line above the prompt says about an Entry picked for something.
pub(super) struct PickBar {
    /// The Cancel button's id.
    pub(super) id: &'static str,
    /// What the pick is for, such as `Comparing`.
    pub(super) doing: &'static str,
    /// The Entry picked.
    pub(super) entry: EntryId,
    /// What to do next.
    pub(super) hint: SharedString,
}

/// A result picked to compare, waiting for the one to compare it with.
pub(super) struct Pick {
    pub(super) entry: EntryId,
    /// The result as it was when picked.
    side: Side,
}

/// The ANSI colors the two sources are marked in, as a text Comparison
/// marks lines.
const OLD_COLOR: u8 = 1;
const NEW_COLOR: u8 = 2;

/// A Comparison Entry's source: the old Entry's source marked `-` and the
/// new one's marked `+`.
fn comparison_source(old: &[Line], new: &[Line]) -> Vec<Line> {
    let marked = |lines: &[Line], mark: &'static str, color: u8| -> Vec<Line> {
        lines
            .iter()
            .enumerate()
            .map(|(row, line)| {
                let mut marked = Vec::with_capacity(line.len() + 1);
                marked.push(Span {
                    text: if row == 0 { mark } else { "  " }.into(),
                    style: TextStyle {
                        fg: Some(Paint::Ansi(color)),
                        ..TextStyle::default()
                    },
                });
                marked.extend(line.iter().cloned());
                marked
            })
            .collect()
    };
    let mut source = marked(old, "- ", OLD_COLOR);
    source.extend(marked(new, "+ ", NEW_COLOR));
    source
}

impl Workspace {
    /// An Entry's result as one side of a Comparison: its table, even when
    /// shown as text or a chart, else its text.
    fn result_side(&self, entry: EntryId, cx: &App) -> Option<Side> {
        let result = self.entries[self.position(entry)?].result?;
        if let Some(table) = self.table(entry, result, cx) {
            return Some(Side::Table(table.read(cx).table().clone()));
        }
        self.text(entry, result, cx)
            .map(|text| Side::Text(text.read(cx).plain_text()))
    }

    /// The Compare button of an Entry that finished with a table or text:
    /// picks its result, or compares the one picked before with it.
    pub(super) fn compare_button(
        &self,
        entry: EntryId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let result = self.entries[self.position(entry)?].result?;
        if self.table(entry, result, cx).is_none() && self.text(entry, result, cx).is_none() {
            return None;
        }
        let picked = self.comparing.as_ref().map(|pick| pick.entry);
        let (label, tooltip) = match picked {
            Some(picked) if picked == entry => ("Comparing", "Pick it again to stop comparing"),
            Some(_) => (
                "Compare with",
                "Show what differs from the result picked first",
            ),
            None => (
                "Compare",
                "Pick this result, then another to compare it with",
            ),
        };
        Some(
            icon_button(("compare", entry.0), IconName::GitCompare)
                .label(label)
                .selected(picked == Some(entry))
                .tooltip(tooltip)
                .on_click(cx.listener(move |this, _, _, cx| this.pick_to_compare(entry, cx)))
                .into_any_element(),
        )
    }

    /// Picks an Entry's result to compare. The second pick compares the
    /// two; picking the first again forgets it.
    fn pick_to_compare(&mut self, entry: EntryId, cx: &mut Context<Self>) {
        match self.comparing.take() {
            Some(pick) if pick.entry == entry => {}
            Some(pick) => {
                if let Some(side) = self.result_side(entry, cx) {
                    self.compare(pick, entry, side, cx);
                }
            }
            None => {
                self.comparing = self.result_side(entry, cx).map(|side| Pick { entry, side });
            }
        }
        cx.notify();
    }

    /// Compares the picked result with `new` off the UI thread, then adds
    /// a Comparison Entry.
    fn compare(&mut self, old: Pick, new: EntryId, side: Side, cx: &mut Context<Self>) {
        let (Some(old_index), Some(new_index)) = (self.position(old.entry), self.position(new))
        else {
            return;
        };
        let source = comparison_source(
            &self.entries[old_index].source,
            &self.entries[new_index].source,
        );
        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let found = cx
                .background_executor()
                .spawn(async move { diff::compare(&old.side, &side) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.push_comparison(source, found, started, cx);
            });
        })
        .detach();
    }

    /// Adds an Entry showing what a Comparison found: a line saying how
    /// much differs, then the rows or lines that do.
    fn push_comparison(
        &mut self,
        source: Vec<Line>,
        found: Comparison,
        started: Instant,
        cx: &mut Context<Self>,
    ) {
        let source_text = plain_text(&source).into();
        let entry = self.append(source, source_text, EntryState::done(started.elapsed()));
        entry.kind = EntryKind::Comparison;
        entry.prompt.left = crate::ansi::parse("Comparison");
        let id = entry.id;
        let index = self.entries.len() - 1;
        let blocks = match found {
            Comparison::Tables(found) => {
                let mut blocks = vec![BlockView::Note(found.summary().into())];
                let TableComparison { table, marks, .. } = *found;
                if !table.rows.is_empty() {
                    let block = self.local_ids.next();
                    let view = self.table_block_view(id, index, block, table, None, cx);
                    if let BlockView::Table(table) = &view {
                        table.update(cx, |table, _| table.set_marks(marks));
                    }
                    blocks.push(view);
                }
                blocks
            }
            Comparison::Texts(found) => {
                let mut blocks = vec![BlockView::Note(found.summary().into())];
                if !found.lines.is_empty() {
                    let block = self.local_ids.next();
                    blocks.push(BlockView::Text(
                        cx.new(|_| TextView::new(block, TextKind::Plain, found.lines, None)),
                    ));
                }
                blocks
            }
        };
        self.entries[index].blocks = blocks;
        self.list.scroll_to_end();
        cx.notify();
    }

    /// The line above the prompt while a picked result waits for another.
    pub(super) fn comparing_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pick = self.comparing.as_ref()?;
        self.pick_bar(
            PickBar {
                id: "compare-cancel",
                doing: "Comparing",
                entry: pick.entry,
                hint: "pick Compare on another Entry".into(),
            },
            |this, _, _| this.comparing = None,
            cx,
        )
    }

    /// A line above the prompt naming an Entry picked for something that
    /// waits for a second pick, with a Cancel button.
    pub(super) fn pick_bar(
        &self,
        bar: PickBar,
        cancel: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let source: SharedString = self.entries[self.position(bar.entry)?]
            .source_text
            .lines()
            .next()
            .unwrap_or_default()
            .to_string()
            .into();
        let look = cx.global::<Look>();
        let palette = &look.palette;
        Some(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(look.font_size * 0.8)
                .text_color(palette.muted)
                .child(div().text_color(palette.accent).child(bar.doing))
                .child(div().mono_text(look).text_color(palette.ink).child(source))
                .child(format!("\u{00b7} {}", bar.hint))
                .child(
                    Button::new(bar.id)
                        .ghost()
                        .xsmall()
                        .label("Cancel")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cancel(this, window, cx);
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str) -> Line {
        vec![Span {
            text: text.to_string().into(),
            style: TextStyle::default(),
        }]
    }

    #[test]
    fn the_source_marks_the_old_pipeline_and_the_new() {
        let old = [line("ls"), line("| where size > 1kb")];
        let new = [line("ls")];

        let source = comparison_source(&old, &new);

        assert_eq!(plain_text(&source), "- ls\n  | where size > 1kb\n+ ls");
        assert_eq!(source[0][0].style.fg, Some(Paint::Ansi(OLD_COLOR)));
        assert_eq!(source[2][0].style.fg, Some(Paint::Ansi(NEW_COLOR)));
    }
}
