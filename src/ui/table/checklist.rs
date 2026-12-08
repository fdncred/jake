//! The Value Checklist: a column's distinct values with their counts, to
//! check and uncheck, and for ordered values a range. Apply writes the
//! `where` that keeps them, as a Refinement.

use std::sync::Arc;

use gpui::assets::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::checkbox::Checkbox;
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::{Disableable as _, Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement as _, Styled, Subscription,
    Task, Window, div, px,
};
use nu_protocol::Value;

use crate::checklist::{self, Distinct};
use crate::refine::Refinement;
use crate::ui::Look;

/// The most values listed at once; a search finds the rest.
const SHOWN: usize = 200;
/// The lines of values shown before the list scrolls.
const SHOWN_LINES: f32 = 10.0;

/// What the checklist asks of its table.
#[derive(Clone, Debug)]
pub enum ChecklistEvent {
    /// The person closed it.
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
    title: SharedString,
    counted: Option<Counted>,
    search: Entity<InputState>,
    low: Entity<InputState>,
    high: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
    _count: Task<()>,
}

impl EventEmitter<ChecklistEvent> for ChecklistView {}

impl ChecklistView {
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
            cx.subscribe(&low, |this, _, event: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.keep_range(cx);
                }
            }),
            cx.subscribe(&high, |this, _, event: &InputEvent, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.keep_range(cx);
                }
            }),
        ];
        let counting = {
            let column = column.clone();
            cx.background_spawn(async move {
                let items = match value.as_ref() {
                    Value::List { vals, .. } => vals.as_slice(),
                    _ => &[],
                };
                checklist::distinct(items, column.as_deref())
            })
        };
        let count = cx.spawn_in(window, async move |this, cx| {
            let distinct = counting.await;
            let _ = this.update_in(cx, |this, window, cx| this.show(distinct, window, cx));
        });
        Self {
            title: column.clone().unwrap_or_else(|| "values".into()).into(),
            column,
            counted: None,
            search,
            low,
            high,
            _subscriptions: subscriptions,
            _count: count,
        }
    }

    fn show(&mut self, distinct: Distinct, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((low, high)) = &distinct.range {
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
        checklist::among(self.column.as_deref(), &counted.distinct, &counted.checked)
    }

    /// Asks for `where` between the range's ends; an empty end is open.
    fn keep_range(&mut self, cx: &mut Context<Self>) {
        let Some(counted) = &self.counted else {
            return;
        };
        let end = |input: &Entity<InputState>| {
            Some(input.read(cx).value().trim().to_string()).filter(|text| !text.is_empty())
        };
        cx.emit(ChecklistEvent::Refine(Refinement::Between {
            column: self.column.clone(),
            optional: counted.distinct.missing > 0,
            low: end(&self.low),
            high: end(&self.high),
        }));
    }

    fn render_range(&self, look: &Look, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().text_color(look.palette.muted).child("From"))
            .child(div().w(px(140.)).child(Input::new(&self.low).small()))
            .child(div().text_color(look.palette.muted).child("to"))
            .child(div().w(px(140.)).child(Input::new(&self.high).small()))
            .child(
                Button::new("checklist-range")
                    .ghost()
                    .xsmall()
                    .label("Keep range")
                    .tooltip("Write `where` that keeps values in this range")
                    .on_click(cx.listener(|this, _, _, cx| this.keep_range(cx))),
            )
    }

    fn render_values(
        &self,
        matching: &[usize],
        look: &Look,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let palette = &look.palette;
        let Some(counted) = &self.counted else {
            return div().into_any_element();
        };
        let hidden = matching.len().saturating_sub(SHOWN);
        div()
            .id("checklist-values")
            .flex()
            .flex_col()
            .max_h(look.line_height() * SHOWN_LINES)
            .overflow_y_scroll()
            .children(matching.iter().take(SHOWN).map(|&index| {
                let choice = &counted.distinct.choices[index];
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Checkbox::new(("value", index))
                            .checked(counted.checked[index])
                            .label(choice.shown.clone())
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(counted) = &mut this.counted {
                                    counted.checked[index] = *checked;
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_color(palette.faint)
                            .child(choice.count.to_string()),
                    )
            }))
            .when(hidden > 0, |this| {
                this.child(
                    div()
                        .text_color(palette.faint)
                        .italic()
                        .child(format!("{hidden} more values; search to find them")),
                )
            })
            .into_any_element()
    }
}

impl Render for ChecklistView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let matching = self.matching(cx);
        let among = self.among();
        let summary = match &self.counted {
            None => "Counting values...".to_string(),
            Some(counted) => {
                let rows: usize = counted
                    .distinct
                    .choices
                    .iter()
                    .map(|choice| choice.count)
                    .sum();
                let checked = counted.checked.iter().filter(|checked| **checked).count();
                format!(
                    "{checked} of {} values checked \u{00b7} {rows} rows",
                    counted.distinct.choices.len()
                )
            }
        };
        let ranged = self
            .counted
            .as_ref()
            .is_some_and(|counted| counted.distinct.range.is_some());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded(px(6.))
            .border_1()
            .border_color(palette.accent.opacity(0.6))
            .bg(palette.surface)
            .text_size(look.font_size * 0.86)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Funnel)
                            .xsmall()
                            .text_color(palette.accent),
                    )
                    .child(
                        div()
                            .text_color(palette.ink)
                            .child(format!("Values of {}", self.title)),
                    )
                    .child(div().flex_1().text_color(palette.muted).child(summary))
                    .child(
                        Button::new("checklist-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Close))
                            .tooltip("Close")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ChecklistEvent::Close))),
                    ),
            )
            .when(ranged, |this| this.child(self.render_range(&look, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.search).small()))
                    .child(
                        Button::new("checklist-all")
                            .ghost()
                            .xsmall()
                            .label("All")
                            .tooltip("Check every value the search finds")
                            .on_click(cx.listener(|this, _, _, cx| this.check_matching(true, cx))),
                    )
                    .child(
                        Button::new("checklist-none")
                            .ghost()
                            .xsmall()
                            .label("None")
                            .tooltip("Uncheck every value the search finds")
                            .on_click(cx.listener(|this, _, _, cx| this.check_matching(false, cx))),
                    ),
            )
            .child(self.render_values(&matching, &look, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().text_color(palette.muted).child(
                        among.as_ref().map_or_else(
                            || "Uncheck a value to leave its rows out".to_string(),
                            Refinement::label,
                        ),
                    ))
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
