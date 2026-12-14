//! The Pivot Builder: pick the columns to group by, one to spread across,
//! and what to work out over others. Apply writes the grouping as a
//! Refinement.

use std::sync::Arc;

use gpui::assets::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{Disableable as _, Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, EventEmitter, IntoElement, ParentElement, Render, Styled,
    Task, Window, div,
};
use nu_protocol::Value;

use crate::pivot::{self, Column, NotReady, Op, Pivot};
use crate::refine::Refinement;
use crate::ui::chips::{chip, chip_row};
use crate::ui::{Look, close_button, panel};

/// What the builder asks of its table.
#[derive(Clone, Debug)]
pub enum PivotEvent {
    /// The person closed it.
    Close,
    /// The person applied it.
    Refine(Refinement),
}

/// Where a column chip sits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Role {
    Key,
    Spread,
    Measure,
}

impl Role {
    fn label(self) -> &'static str {
        match self {
            Self::Key => "Group by",
            Self::Spread => "Across",
            Self::Measure => "Measure",
        }
    }

    fn tooltip(self) -> &'static str {
        match self {
            Self::Key => "Make one row for each different value of these columns",
            Self::Spread => "Make one column for each different value of this column",
            Self::Measure => "Work out the operations below over these columns",
        }
    }
}

/// The Pivot Builder of one table.
pub struct PivotView {
    /// The table's columns, once read.
    columns: Option<Vec<Column>>,
    /// The columns to group by, by place, in the order picked.
    keys: Vec<usize>,
    spread: Option<usize>,
    measures: Vec<usize>,
    ops: Vec<Op>,
    /// Whether the table is a dataframe's, so the grouping is written as
    /// polars commands.
    polars: bool,
    _read: Task<()>,
}

impl EventEmitter<PivotEvent> for PivotView {}

impl PivotView {
    /// A builder that reads the table's columns off the UI thread.
    ///
    /// # Arguments
    ///
    /// * `value` - The list the table draws.
    /// * `first` - A column to group by from the start, such as the header
    ///   the builder was opened from.
    /// * `polars` - Whether the table is a dataframe's.
    /// * `window` - The window the builder shows in.
    /// * `cx` - The builder's context.
    pub fn new(
        value: Arc<Value>,
        first: Option<String>,
        polars: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let reading =
            cx.background_spawn(async move { pivot::columns(value.as_list().unwrap_or_default()) });
        let read = cx.spawn_in(window, async move |this, cx| {
            let columns = reading.await;
            let _ = this.update(cx, |this, cx| {
                this.keys = first
                    .and_then(|first| columns.iter().position(|column| column.name == first))
                    .into_iter()
                    .collect();
                this.columns = Some(columns);
                cx.notify();
            });
        });
        Self {
            columns: None,
            keys: Vec::new(),
            spread: None,
            measures: Vec::new(),
            ops: Vec::new(),
            polars,
            _read: read,
        }
    }

    /// Why the grouping can't be written yet, if it can't, which for a
    /// dataframe includes groupings polars has no commands for.
    fn not_ready(&self, pivot: &Pivot) -> Option<NotReady> {
        pivot.not_ready().or_else(|| match self.polars {
            true => crate::polars::grouping(pivot).err().map(NotReady::Polars),
            false => None,
        })
    }

    /// The grouping as picked so far.
    fn pivot(&self) -> Option<Pivot> {
        let columns = self.columns.as_ref()?;
        let picked =
            |places: &[usize]| places.iter().map(|&place| columns[place].clone()).collect();
        Some(Pivot {
            keys: picked(&self.keys),
            spread: self.spread.map(|place| columns[place].clone()),
            measures: picked(&self.measures),
            ops: self.ops.clone(),
        })
    }

    /// Picks or unpicks a column for a role; a column has one role at most.
    fn toggle(&mut self, role: Role, place: usize, cx: &mut Context<Self>) {
        let was = self.role(place);
        self.keys.retain(|&key| key != place);
        self.measures.retain(|&measure| measure != place);
        if self.spread == Some(place) {
            self.spread = None;
        }
        if was != Some(role) {
            match role {
                Role::Key => self.keys.push(place),
                Role::Spread => self.spread = Some(place),
                Role::Measure => self.measures.push(place),
            }
        }
        cx.notify();
    }

    fn role(&self, place: usize) -> Option<Role> {
        if self.keys.contains(&place) {
            Some(Role::Key)
        } else if self.spread == Some(place) {
            Some(Role::Spread)
        } else if self.measures.contains(&place) {
            Some(Role::Measure)
        } else {
            None
        }
    }

    fn toggle_op(&mut self, op: Op, cx: &mut Context<Self>) {
        // Kept in the order the builder offers them, so the columns are.
        self.ops = Op::ALL
            .into_iter()
            .filter(|offered| self.ops.contains(offered) != (*offered == op))
            .collect();
        cx.notify();
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        let Some(pivot) = self.pivot().filter(|pivot| self.not_ready(pivot).is_none()) else {
            return;
        };
        cx.emit(PivotEvent::Refine(Refinement::Pivot(pivot)));
        cx.emit(PivotEvent::Close);
    }

    fn column_chips(&self, role: Role, look: &Look, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.columns
            .iter()
            .flatten()
            .enumerate()
            .map(|(place, column)| {
                let picked = self.role(place);
                // A column picked in another row stays put, dimmed, so the
                // chips don't move under the pointer; a click moves it here.
                chip(
                    (role.label(), place),
                    &column.name,
                    picked == Some(role),
                    look,
                    cx,
                )
                .when(picked.is_some_and(|picked| picked != role), |chip| {
                    chip.opacity(0.4)
                })
                .tooltip(role.tooltip())
                .on_click(cx.listener(move |this, _, _, cx| this.toggle(role, place, cx)))
                .into_any_element()
            })
            .collect()
    }

    fn op_chips(&self, look: &Look, cx: &mut Context<Self>) -> Vec<AnyElement> {
        Op::ALL
            .into_iter()
            .map(|op| {
                let picked = self.ops.contains(&op);
                chip(("pivot-op", op as usize), op.name(), picked, look, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_op(op, cx)))
                    .into_any_element()
            })
            .collect()
    }
}

impl Render for PivotView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let pivot = self.pivot();
        let not_ready = pivot.as_ref().and_then(|pivot| self.not_ready(pivot));
        let summary = match (&pivot, &not_ready) {
            (None, _) => "Reading columns...".to_string(),
            (Some(_), Some(not_ready)) => not_ready.to_string(),
            (Some(pivot), None) => pivot.label(),
        };
        let measuring = !self.measures.is_empty();
        let icon = Icon::new(IconName::Sigma).text_color(palette.accent);
        let close = close_button("pivot-close", "Close")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(PivotEvent::Close)));
        panel(icon, "Pivot", close, &look)
            .border_color(palette.accent.opacity(0.6))
            .children(
                [Role::Key, Role::Spread, Role::Measure]
                    .map(|role| chip_row(role.label(), &look, self.column_chips(role, &look, cx))),
            )
            .when(measuring, |this| {
                this.child(chip_row("With", &look, self.op_chips(&look, cx)))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_color(if not_ready.is_some() {
                                palette.muted
                            } else {
                                palette.ink
                            })
                            .child(summary),
                    )
                    .child(
                        Button::new("pivot-apply")
                            .primary()
                            .xsmall()
                            .label("Apply")
                            .disabled(pivot.is_none() || not_ready.is_some())
                            .tooltip("Write the grouping to the Prompt Editor")
                            .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
                    ),
            )
    }
}
