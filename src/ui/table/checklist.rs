//! The Value Checklist: a column's distinct values with their counts, to
//! check and uncheck, and for ordered values a range, in a menu dropped
//! down from the column's funnel. Apply writes the `where` that keeps them,
//! as a Refinement.

use std::sync::Arc;

use gpui::assets::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::{Disableable as _, Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    InteractiveElement as _, IntoElement, ParentElement, Render, StatefulInteractiveElement as _,
    Styled, Subscription, Task, Window, div, px,
};
use nu_protocol::Value;

use crate::checklist::{self, Distinct};
use crate::refine::Refinement;
use crate::ui::Look;

/// The most values listed at once; a search finds the rest.
const SHOWN: usize = 200;
/// The lines of values shown before the list scrolls.
const SHOWN_LINES: f32 = 10.0;
/// The menu's width, in multiples of the font size.
const WIDTH_EMS: f32 = 24.0;

/// What the checklist asks of its table.
#[derive(Clone, Debug)]
pub enum ChecklistEvent {
    /// The person cancelled it.
    Close,
    /// The person applied it.
    Refine(Refinement),
}

/// The column's values, once counted.
struct Counted {
    distinct: Distinct,
    /// Each value as shown, lowercased, for the search.
    lowered: Vec<String>,
    checked: Vec<bool>,
}

/// The Value Checklist of one column.
pub struct ChecklistView {
    /// The column, or `None` for a list of plain values.
    column: Option<String>,
    /// How many rows it counts when they are a dataframe's first, of more.
    first_rows: Option<usize>,
    counted: Option<Counted>,
    search: Entity<InputState>,
    low: Entity<InputState>,
    high: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
    _count: Task<()>,
}

impl EventEmitter<ChecklistEvent> for ChecklistView {}

impl ChecklistView {
    /// The checklist, saying it counts only a dataframe's first `rows`.
    pub fn of_first(mut self, rows: usize) -> Self {
        self.first_rows = Some(rows);
        self
    }

    /// A checklist that counts a column's values off the UI thread.
    ///
    /// # Arguments
    ///
    /// * `value` - The list the table draws.
    /// * `column` - The column, or `None` for a list of plain values.
    /// * `window` - For the search and range fields.
    /// * `cx` - The checklist's context.
    pub fn new(
        value: Arc<Value>,
        column: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search values"));
        let low = cx.new(|cx| InputState::new(window, cx).placeholder("lowest"));
        let high = cx.new(|cx| InputState::new(window, cx).placeholder("highest"));
        let subscriptions = vec![
            cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
                if let InputEvent::Change = event {
                    cx.notify();
                }
            }),
            cx.subscribe(&low, Self::on_range_input),
            cx.subscribe(&high, Self::on_range_input),
        ];
        let counting = {
            let column = column.clone();
            cx.background_spawn(async move {
                checklist::distinct(value.as_list().unwrap_or_default(), column.as_deref())
            })
        };
        let count = cx.spawn_in(window, async move |this, cx| {
            let distinct = counting.await;
            let _ = this.update_in(cx, |this, window, cx| this.show(distinct, window, cx));
        });
        Self {
            column,
            first_rows: None,
            counted: None,
            search,
            low,
            high,
            _subscriptions: subscriptions,
            _count: count,
        }
    }

    /// The search field's focus, which the menu gives the keyboard to when
    /// it opens, so typing narrows the list.
    ///
    /// # Arguments
    ///
    /// * `cx` - The app.
    ///
    /// # Returns
    ///
    /// The search field's focus handle.
    pub fn search_focus(&self, cx: &App) -> FocusHandle {
        self.search.read(cx).focus_handle(cx)
    }

    fn show(&mut self, distinct: Distinct, window: &mut Window, cx: &mut Context<Self>) {
        // Ends read from only some of the rows would leave the others out,
        // so the range then starts open.
        let seen_every_row = self.first_rows.is_none();
        if let Some((low, high)) = distinct.range.as_ref().filter(|_| seen_every_row) {
            let (low, high) = (low.clone(), high.clone());
            self.low
                .update(cx, |input, cx| input.set_value(low, window, cx));
            self.high
                .update(cx, |input, cx| input.set_value(high, window, cx));
        }
        self.counted = Some(Counted {
            lowered: distinct
                .choices
                .iter()
                .map(|choice| choice.shown.to_lowercase())
                .collect(),
            checked: vec![true; distinct.choices.len()],
            distinct,
        });
        cx.notify();
    }

    /// The values the search matches, by place.
    fn matching(&self, cx: &Context<Self>) -> Vec<usize> {
        let Some(counted) = &self.counted else {
            return Vec::new();
        };
        let search = self.search.read(cx).value().to_lowercase();
        counted
            .lowered
            .iter()
            .enumerate()
            .filter(|(_, shown)| shown.contains(search.as_str()))
            .map(|(index, _)| index)
            .collect()
    }

    /// Asks for the rows in the column's order, or its reverse.
    fn sort(&mut self, descending: bool, cx: &mut Context<Self>) {
        if let Some(column) = self.column.clone() {
            cx.emit(ChecklistEvent::Refine(Refinement::Sort {
                column,
                descending,
            }));
        }
    }

    /// Checks or unchecks every value the search matches.
    fn check_matching(&mut self, checked: bool, cx: &mut Context<Self>) {
        let matching = self.matching(cx);
        if let Some(counted) = &mut self.counted {
            for index in matching {
                counted.checked[index] = checked;
            }
        }
        cx.notify();
    }

    /// The `where` the checked values make, if they leave any row out.
    fn among(&self) -> Option<Refinement> {
        let counted = self.counted.as_ref()?;
        checklist::among(
            self.column.as_deref(),
            &counted.distinct,
            &counted.checked,
            self.first_rows.is_none(),
        )
    }

    /// Enter in either end keeps the range, and typing redraws **Keep**,
    /// which needs an end.
    fn on_range_input(
        &mut self,
        _input: Entity<InputState>,
        event: &InputEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::PressEnter { .. } => self.keep_range(cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        }
    }

    /// The range's ends as typed; an empty end is open.
    fn range_ends(&self, cx: &App) -> (Option<String>, Option<String>) {
        let end = |input: &Entity<InputState>| {
            Some(input.read(cx).value().trim().to_string()).filter(|text| !text.is_empty())
        };
        (end(&self.low), end(&self.high))
    }

    /// Asks for `where` between the range's ends; an empty end is open.
    /// A range open at both ends keeps every row, so it writes nothing.
    fn keep_range(&mut self, cx: &mut Context<Self>) {
        let Some(counted) = &self.counted else {
            return;
        };
        let (low, high) = self.range_ends(cx);
        if low.is_none() && high.is_none() {
            return;
        }
        cx.emit(ChecklistEvent::Refine(Refinement::Between {
            column: self.column.clone(),
            optional: counted.distinct.missing > 0,
            low,
            high,
        }));
    }

    /// The menu row that sorts the rows by the column, or in reverse.
    fn render_sort(
        &self,
        descending: bool,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (id, icon, label) = match descending {
            false => (
                "checklist-sort",
                IconName::ArrowUpNarrowWide,
                "Sort ascending",
            ),
            true => (
                "checklist-sort-descending",
                IconName::ArrowDownWideNarrow,
                "Sort descending",
            ),
        };
        div()
            .id(id)
            .flex()
            .items_center()
            .gap_2()
            .px_1()
            .py(px(3.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(|this| this.bg(look.palette.band))
            .child(Icon::new(icon).xsmall().text_color(look.palette.muted))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| this.sort(descending, cx)))
    }

    /// The range's ends, either left empty for no limit.
    fn render_range(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.range_ends(cx) == (None, None);
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.low).xsmall()),
            )
            .child("to")
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&self.high).xsmall()),
            )
            .child(
                Button::new("checklist-range")
                    .ghost()
                    .xsmall()
                    .label("Keep")
                    .disabled(open)
                    .tooltip("Write `where` that keeps values in this range")
                    .on_click(cx.listener(|this, _, _, cx| this.keep_range(cx))),
            )
    }

    /// "Select all", for the values the search matches, then those values,
    /// each with how many rows hold it.
    fn render_values(&self, matching: &[usize], look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let palette = &look.palette;
        let Some(counted) = &self.counted else {
            return div()
                .text_color(palette.muted)
                .child("Counting values...")
                .into_any_element();
        };
        let (all, some) = selection(&counted.checked, matching);
        let rows: usize = matching
            .iter()
            .map(|&index| counted.distinct.choices[index].count)
            .sum();
        let count = |count: usize| {
            div()
                .flex_shrink_0()
                .text_color(palette.faint)
                .child(count.to_string())
        };
        let hidden = matching.len().saturating_sub(SHOWN);
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pb_1()
                    .border_b_1()
                    .border_color(palette.border)
                    .child(
                        div().flex_1().min_w_0().child(
                            Checkbox::new("checklist-all")
                                .checked(all)
                                .indeterminate(some)
                                .label("Select all")
                                .disabled(matching.is_empty())
                                .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                    this.check_matching(*checked, cx);
                                })),
                        ),
                    )
                    .child(count(rows)),
            )
            .child(
                div()
                    .id("checklist-values")
                    .flex()
                    .flex_col()
                    .gap_1()
                    .max_h(look.line_height() * SHOWN_LINES)
                    .overflow_y_scroll()
                    .children(matching.iter().take(SHOWN).map(|&index| {
                        let choice = &counted.distinct.choices[index];
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div().flex_1().min_w_0().overflow_hidden().child(
                                    Checkbox::new(("value", index))
                                        .checked(counted.checked[index])
                                        .label(choice.shown.clone())
                                        .on_click(cx.listener(
                                            move |this, checked: &bool, _, cx| {
                                                if let Some(counted) = &mut this.counted {
                                                    counted.checked[index] = *checked;
                                                }
                                                cx.notify();
                                            },
                                        )),
                                ),
                            )
                            .child(count(choice.count))
                    }))
                    .when(hidden > 0, |this| {
                        this.child(
                            div()
                                .text_color(palette.faint)
                                .italic()
                                .child(format!("{hidden} more values; search to find them")),
                        )
                    }),
            )
            .into_any_element()
    }
}

/// Whether every value the search matches is checked, and whether only
/// some are, which "Select all" shows as a dash.
///
/// # Arguments
///
/// * `checked` - Whether each value is checked, by place.
/// * `matching` - The places of the values the search matches.
///
/// # Returns
///
/// (all checked, some but not all checked); both false when none match.
fn selection(checked: &[bool], matching: &[usize]) -> (bool, bool) {
    let on = matching.iter().filter(|&&index| checked[index]).count();
    (
        on > 0 && on == matching.len(),
        on > 0 && on < matching.len(),
    )
}

impl Render for ChecklistView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let matching = self.matching(cx);
        let among = self.among();
        let ranged = self
            .counted
            .as_ref()
            .is_some_and(|counted| counted.distinct.range.is_some());
        let rule = || div().h(px(1.)).bg(palette.border);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w(look.font_size * WIDTH_EMS)
            .text_size(look.font_size * 0.86)
            .text_color(palette.ink)
            .when(self.column.is_some(), |this| {
                this.child(
                    div()
                        .flex()
                        .flex_col()
                        .child(self.render_sort(false, &look, cx))
                        .child(self.render_sort(true, &look, cx)),
                )
                .child(rule())
            })
            .when(ranged, |this| {
                this.child(div().text_color(palette.muted).child("Keep a range"))
                    .child(self.render_range(cx))
                    .child(rule())
            })
            .children(self.first_rows.map(|rows| {
                div()
                    .text_color(palette.muted)
                    .child(format!("Values in the first {rows} rows; others are kept"))
            }))
            .child(Input::new(&self.search).xsmall())
            .child(self.render_values(&matching, &look, cx))
            .child(rule())
            .child(
                div()
                    .text_color(palette.muted)
                    .child(among.as_ref().map_or_else(
                        || "Uncheck a value to leave its rows out".to_string(),
                        Refinement::label,
                    )),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("checklist-cancel")
                            .ghost()
                            .xsmall()
                            .label("Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ChecklistEvent::Close))),
                    )
                    .child(
                        Button::new("checklist-apply")
                            .primary()
                            .xsmall()
                            .label("Apply")
                            .disabled(among.is_none())
                            .tooltip("Write the `where` to the Prompt Editor")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(among) = this.among() {
                                    cx.emit(ChecklistEvent::Refine(among));
                                }
                            })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn select_all_follows_the_values_the_search_matches() {
        let checked = [true, false, true, true];

        assert_eq!(selection(&checked, &[0, 2, 3]), (true, false));
        assert_eq!(selection(&checked, &[0, 1]), (false, true));
        assert_eq!(selection(&checked, &[1]), (false, false));
        assert_eq!(selection(&checked, &[]), (false, false));
    }
}
