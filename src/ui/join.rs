//! The Join Builder: under the second of two Entries picked to join, pick
//! a key column on each side and the kind of join, see how many rows
//! match, and Apply to write the `join` after the first Entry's pipeline.

use std::sync::Arc;

use gpui::assets::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{Disableable as _, Icon, Sizable as _};
use gpui::{
    AnyElement, AppContext as _, Context, EventEmitter, IntoElement, ParentElement, Render,
    SharedString, Styled, Task, Window, div, px,
};
use nu_protocol::Value;

use super::chips::{chip, chip_row};
use super::{Look, MonoText as _};
use crate::frame::Frame;
use crate::join::{self, Join, Kind};
use crate::{pivot, polars};

/// What the builder asks of the workspace.
#[derive(Clone, Debug)]
pub enum JoinEvent {
    /// The person closed it.
    Close,
    /// The person applied it: run `prepare`, such as `let orders = (...)`,
    /// if any, then write the join after the first Entry's pipeline.
    Apply {
        /// The code the join adds to the first Entry's pipeline.
        code: String,
        /// An Entry to run first, which keeps the second table in a
        /// variable.
        prepare: Option<String>,
    },
}

/// One of the two tables.
#[derive(Clone)]
pub struct JoinSide {
    /// Its pipeline, for the builder's labels.
    pub source: SharedString,
    /// The list it holds: a dataframe's first rows when it is one.
    pub value: Arc<Value>,
    /// The polars dataframe it shows, if any.
    pub frame: Option<Arc<Frame>>,
}

/// The two tables, and how the second is written in the join.
pub struct JoinRequest {
    /// The table joined to.
    pub left: JoinSide,
    /// The table joined with.
    pub right: JoinSide,
    /// The second table as an argument, such as `$orders` or
    /// `(open orders.csv)`.
    pub right_code: String,
    /// An Entry to run before writing the join, such as
    /// `let orders = open orders.csv`, when the second table is slow to make
    /// again.
    pub prepare: Option<String>,
}

/// Each side's columns, once read.
struct Columns {
    left: Vec<String>,
    right: Vec<String>,
}

/// The Join Builder for two tables.
pub struct JoinView {
    request: JoinRequest,
    columns: Option<Columns>,
    kind: Kind,
    left_key: Option<usize>,
    right_key: Option<usize>,
    /// How many rows of each side have a partner under the keys picked.
    matched: Option<(usize, usize)>,
    _work: Task<()>,
}

impl EventEmitter<JoinEvent> for JoinView {}

/// The names of a list's columns.
fn column_names(value: &Value) -> Vec<String> {
    pivot::columns(rows(value))
        .into_iter()
        .map(|column| column.name)
        .collect()
}

fn rows(value: &Value) -> &[Value] {
    value.as_list().unwrap_or_default()
}

impl JoinView {
    /// A builder that reads both tables' columns, and the keys most rows
    /// match under, off the UI thread.
    pub fn new(request: JoinRequest, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (left, right) = (request.left.value.clone(), request.right.value.clone());
        let reading = cx.background_spawn(async move {
            let columns = Columns {
                left: column_names(&left),
                right: column_names(&right),
            };
            let keys = join::likely_keys(rows(&left), &columns.left, rows(&right), &columns.right);
            (columns, keys)
        });
        let read = cx.spawn_in(window, async move |this, cx| {
            let (columns, keys) = reading.await;
            let _ = this.update(cx, |this, cx| {
                if let Some((left, right)) = keys {
                    this.left_key = columns.left.iter().position(|name| *name == left);
                    this.right_key = columns.right.iter().position(|name| *name == right);
                }
                this.columns = Some(columns);
                this.count(cx);
            });
        });
        Self {
            request,
            columns: None,
            kind: Kind::default(),
            left_key: None,
            right_key: None,
            matched: None,
            _work: read,
        }
    }

    /// The keys picked, by name.
    fn keys(&self) -> Option<(String, String)> {
        let columns = self.columns.as_ref()?;
        Some((
            columns.left.get(self.left_key?)?.clone(),
            columns.right.get(self.right_key?)?.clone(),
        ))
    }

    /// Counts the rows that match under the keys picked, off the UI thread.
    fn count(&mut self, cx: &mut Context<Self>) {
        self.matched = None;
        cx.notify();
        let Some((left_key, right_key)) = self.keys() else {
            return;
        };
        let (left, right) = (
            self.request.left.value.clone(),
            self.request.right.value.clone(),
        );
        let counting = cx.background_spawn(async move {
            join::matches(rows(&left), &left_key, rows(&right), &right_key)
        });
        self._work = cx.spawn(async move |this, cx| {
            let matched = counting.await;
            let _ = this.update(cx, |this, cx| {
                this.matched = Some(matched);
                cx.notify();
            });
        });
    }

    fn pick_key(&mut self, left: bool, place: usize, cx: &mut Context<Self>) {
        match left {
            true => self.left_key = Some(place),
            false => self.right_key = Some(place),
        }
        self.count(cx);
    }

    fn join(&self) -> Option<Join> {
        let (left_key, right_key) = self.keys()?;
        Some(Join {
            kind: self.kind,
            left_key,
            right_key,
            right: self.request.right_code.clone(),
        })
    }

    /// The code the join adds: polars commands when either table is a
    /// dataframe, which Nushell's `join` can't take.
    fn code(&self) -> Option<String> {
        let join = self.join()?;
        match (&self.request.left.frame, &self.request.right.frame) {
            (None, None) => Some(join.code()),
            (left, Some(_)) | (left @ Some(_), None) => polars::join(&join, left.is_some()),
        }
    }

    /// The kinds of join it offers: polars has no right or anti join.
    fn kinds(&self) -> impl Iterator<Item = Kind> + use<> {
        let polars = self.request.left.frame.is_some() || self.request.right.frame.is_some();
        Kind::ALL
            .into_iter()
            .filter(move |kind| !polars || !matches!(kind, Kind::Right | Kind::Anti))
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        let Some(code) = self.code() else {
            return;
        };
        cx.emit(JoinEvent::Apply {
            code,
            prepare: self.request.prepare.clone(),
        });
        cx.emit(JoinEvent::Close);
    }

    fn key_chips(&self, left: bool, look: &Look, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(columns) = &self.columns else {
            return Vec::new();
        };
        let (names, picked, side) = match left {
            true => (&columns.left, self.left_key, "join-left"),
            false => (&columns.right, self.right_key, "join-right"),
        };
        names
            .iter()
            .enumerate()
            .map(|(place, name)| {
                chip((side, place), name, picked == Some(place), look, cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_key(left, place, cx)))
                    .into_any_element()
            })
            .collect()
    }

    fn kind_chips(&self, look: &Look, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.kinds()
            .map(|kind| {
                chip(
                    ("join-kind", kind as usize),
                    kind.name(),
                    self.kind == kind,
                    look,
                    cx,
                )
                .tooltip(kind.tooltip())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.kind = kind;
                    cx.notify();
                }))
                .into_any_element()
            })
            .collect()
    }

    /// The line that counts the rows that match, such as `2 of 3 rows on
    /// the left match, 4 of 9 on the right`.
    fn summary(&self) -> String {
        let (left, right) = (
            rows(&self.request.left.value).len(),
            rows(&self.request.right.value).len(),
        );
        match (&self.columns, self.keys(), self.matched) {
            (None, ..) => "Reading columns...".to_string(),
            (Some(_), None, _) => "Pick a key column on each side".to_string(),
            (Some(_), Some(_), None) => "Counting matches...".to_string(),
            (Some(_), Some(_), Some((left_matched, right_matched))) => {
                // A dataframe's side counts only the rows its Block shows.
                let of = |side: &JoinSide, rows: usize| match &side.frame {
                    Some(frame) if frame.partial(rows) => format!("the first {rows}"),
                    Some(_) | None => rows.to_string(),
                };
                format!(
                    "{left_matched} of {} rows on the left match, {right_matched} of {} on the \
                     right",
                    of(&self.request.left, left),
                    of(&self.request.right, right)
                )
            }
        }
    }
}

impl Render for JoinView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let code = self.code();
        let label = |prefix: &str, source: &SharedString| {
            div()
                .flex()
                .items_baseline()
                .gap_2()
                .child(
                    div()
                        .w(px(72.))
                        .flex_none()
                        .text_color(palette.muted)
                        .child(prefix.to_string()),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .mono_text(&look)
                        .text_color(palette.ink)
                        // A table's label is its pipeline's first line.
                        .child(source.lines().next().unwrap_or_default().to_string()),
                )
        };
        let icon = Icon::new(IconName::Combine).text_color(palette.accent);
        let close = super::close_button("join-close", "Close")
            .on_click(cx.listener(|_, _, _, cx| cx.emit(JoinEvent::Close)));
        super::panel(icon, "Join", close, &look)
            .border_color(palette.accent.opacity(0.6))
            .child(label("Left", &self.request.left.source))
            .child(chip_row("Key", &look, self.key_chips(true, &look, cx)))
            .child(label("Right", &self.request.right.source))
            .child(chip_row("Key", &look, self.key_chips(false, &look, cx)))
            .child(chip_row("Keep", &look, self.kind_chips(&look, cx)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(div().text_color(palette.ink).child(self.summary()))
                            .children(code.map(|code| {
                                div().mono_text(&look).text_color(palette.muted).child(code)
                            })),
                    )
                    .child(
                        Button::new("join-apply")
                            .primary()
                            .xsmall()
                            .label("Apply")
                            .disabled(self.keys().is_none())
                            .tooltip("Write the join to the Prompt Editor")
                            .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
                    ),
            )
    }
}
