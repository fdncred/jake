//! The Variables pane: the script's variables as a tree, each list and
//! record opening to its items and fields.

use std::collections::HashSet;
use std::ops::Range;

use gpui::assets::IconName;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, div, px, uniform_list,
};
use nu_protocol::{Config, Value};

use super::{Picked, ScriptDebugger};
use crate::model::PathStep;
use crate::stages::summarize;
use crate::ui::sources::chevron;
use crate::ui::{Look, MonoText as _, cards};

/// The most items or fields an opened value lists; a row counts the rest.
const SHOWN_CHILDREN: usize = 100;
/// How far each level of the tree is indented, in ems.
const INDENT_EMS: f32 = 1.1;

/// A value in the tree: a variable, or an item or field nested in one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Node {
    /// The variable's name, without its `$`.
    pub(super) variable: String,
    /// The steps from the variable's value to this one; empty for the
    /// variable itself.
    pub(super) path: Vec<PathStep>,
}

impl Node {
    fn child(&self, step: PathStep) -> Self {
        let mut child = self.clone();
        child.path.push(step);
        child
    }

    /// Its value among `variables`, when the variable and the path to it
    /// are still there.
    pub(super) fn value<'a>(&self, variables: &'a [(String, Value)]) -> Option<&'a Value> {
        let (_, value) = variables.iter().find(|(name, _)| *name == self.variable)?;
        self.path
            .iter()
            .try_fold(value, |value, step| match (step, value) {
                (PathStep::Row(index), Value::List { vals, .. }) => vals.get(*index),
                (PathStep::Field(field), Value::Record { val, .. }) => val.get(field),
                (PathStep::Row(_) | PathStep::Field(_), _) => None,
            })
    }
}

/// The variable and the path to the value, such as `$orders.0.price`.
impl std::fmt::Display for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "${}", self.variable)?;
        self.path.iter().try_for_each(|step| match step {
            PathStep::Row(index) => write!(f, ".{index}"),
            PathStep::Field(field) => write!(f, ".{field}"),
        })
    }
}

/// Whether a row's value opens, and whether it is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fold {
    /// Nothing inside it to show.
    Leaf,
    /// A list or record, closed.
    Closed,
    /// A list or record, open to its items or fields.
    Open,
}

/// One row of the tree.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Row {
    /// How many levels it is nested: 0 for a variable.
    pub(super) depth: usize,
    /// The value it shows; `None` for the row counting what an opened value
    /// leaves out.
    pub(super) node: Option<Node>,
    /// The variable's name, an item's position or a field's name.
    pub(super) label: SharedString,
    /// A few words for the value, or the value itself when it is plain.
    pub(super) summary: SharedString,
    pub(super) fold: Fold,
}

/// The tree's rows: every variable, and inside each one opened, its items
/// or fields, the first [`SHOWN_CHILDREN`] of them.
///
/// # Arguments
///
/// * `variables` - The script's variables, by name.
/// * `open` - The values opened.
/// * `config` - How plain values are written, such as dates.
pub(super) fn rows(
    variables: &[(String, Value)],
    open: &HashSet<Node>,
    config: &Config,
) -> Vec<Row> {
    let mut tree = Tree {
        rows: Vec::with_capacity(variables.len()),
        open,
        config,
    };
    for (name, value) in variables {
        let node = Node {
            variable: name.clone(),
            path: Vec::new(),
        };
        tree.push(node, format!("${name}"), value, 0);
    }
    tree.rows
}

/// Rows as they are being made.
struct Tree<'a> {
    rows: Vec<Row>,
    open: &'a HashSet<Node>,
    config: &'a Config,
}

impl Tree<'_> {
    /// Adds the row for `value`, then, when it is open, its children's.
    fn push(&mut self, node: Node, label: String, value: &Value, depth: usize) {
        let count = match value {
            Value::List { vals, .. } => vals.len(),
            Value::Record { val, .. } => val.len(),
            _ => 0,
        };
        let fold = match (count, self.open.contains(&node)) {
            (0, _) => Fold::Leaf,
            (_, false) => Fold::Closed,
            (_, true) => Fold::Open,
        };
        self.rows.push(Row {
            depth,
            node: Some(node.clone()),
            label: label.into(),
            summary: summary(value, self.config).into(),
            fold,
        });
        if fold != Fold::Open {
            return;
        }
        match value {
            Value::List { vals, .. } => {
                for (index, item) in vals.iter().take(SHOWN_CHILDREN).enumerate() {
                    let child = node.child(PathStep::Row(index));
                    self.push(child, index.to_string(), item, depth + 1);
                }
            }
            Value::Record { val, .. } => {
                for (field, item) in val.iter().take(SHOWN_CHILDREN) {
                    let child = node.child(PathStep::Field(field.clone()));
                    self.push(child, field.clone(), item, depth + 1);
                }
            }
            _ => {}
        }
        if count > SHOWN_CHILDREN {
            self.rows.push(Row {
                depth: depth + 1,
                node: None,
                label: format!("{} more", count - SHOWN_CHILDREN).into(),
                summary: SharedString::default(),
                fold: Fold::Leaf,
            });
        }
    }
}

/// A plain value as itself, such as `Kofi` or `2026-12-01`, and anything
/// with parts as a few words, such as `3 rows`.
fn summary(value: &Value, config: &Config) -> String {
    match value {
        Value::String { val, .. } if !val.contains('\n') => val.clone(),
        Value::Bool { .. }
        | Value::Int { .. }
        | Value::Float { .. }
        | Value::Filesize { .. }
        | Value::Duration { .. }
        | Value::Date { .. }
        | Value::Range { .. }
        | Value::Glob { .. }
        | Value::CellPath { .. } => value.to_abbreviated_string(config),
        _ => summarize(value, false),
    }
}

impl ScriptDebugger {
    /// Makes the tree's rows again, after the variables or what is open
    /// changed.
    pub(super) fn rebuild_variables(&mut self) {
        let config = self.snapshot.engine_state.get_config().clone();
        self.variable_rows = rows(&self.variables, &self.open_variables, &config);
    }

    fn toggle_variable(&mut self, node: Node, cx: &mut Context<Self>) {
        if !self.open_variables.remove(&node) {
            self.open_variables.insert(node);
        }
        self.rebuild_variables();
        cx.notify();
    }

    pub(super) fn render_variables(&self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        if self.variable_rows.is_empty() {
            return cards::empty(
                IconName::Braces,
                "The script's variables show here while it waits",
                look,
            );
        }
        uniform_list(
            "script-variables",
            self.variable_rows.len(),
            cx.processor(|this: &mut Self, range: Range<usize>, _window, cx| {
                let look = cx.global::<Look>().clone();
                this.render_variable_rows(range, &look, cx)
            }),
        )
        .track_scroll(&self.variables_scroll)
        .size_full()
        .py_1()
        .into_any_element()
    }

    fn render_variable_rows(
        &self,
        range: Range<usize>,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let palette = &look.palette;
        let indent = look.font_size * INDENT_EMS;
        range
            .filter_map(|index| Some((index, self.variable_rows.get(index)?)))
            .map(|(index, row)| {
                let line = div()
                    .id(("script-variable", index))
                    .h(look.line_height())
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_1()
                    .whitespace_nowrap()
                    .overflow_hidden();
                let Some(node) = row.node.clone() else {
                    return line
                        .pl(px(12.) + indent * (row.depth + 1) as f32)
                        .text_color(palette.faint)
                        .child(row.label.clone())
                        .into_any_element();
                };
                let picked = self.picked.as_ref() == Some(&Picked::Variable(node.clone()));
                let toggle = node.clone();
                line.pl(px(12.) + indent * row.depth as f32)
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|this| this.bg(palette.band))
                    .when(picked, |this| this.bg(palette.accent_soft))
                    .child(
                        div()
                            .id(("script-variable-fold", index))
                            .w(indent)
                            .flex_none()
                            .text_color(palette.faint)
                            .when(row.fold != Fold::Leaf, |this| {
                                this.child(chevron(row.fold == Fold::Open))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        // Opening the tree isn't a pick.
                                        cx.stop_propagation();
                                        this.toggle_variable(toggle.clone(), cx);
                                    }))
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .mono_text(look)
                            .text_color(palette.ink)
                            .child(row.label.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl_1()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_color(palette.muted)
                            .child(row.summary.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.pick(Picked::Variable(node.clone()), window, cx);
                    }))
                    .into_any_element()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn variables() -> Vec<(String, Value)> {
        let order = |customer: &str, price: i64| {
            Value::test_record(nu_protocol::record! {
                "customer" => Value::test_string(customer),
                "price" => Value::test_int(price),
            })
        };
        vec![
            ("over".into(), Value::test_int(100)),
            (
                "orders".into(),
                Value::test_list(vec![order("Ana", 40), order("Kofi", 25)]),
            ),
        ]
    }

    fn node(variable: &str, path: Vec<PathStep>) -> Node {
        Node {
            variable: variable.into(),
            path,
        }
    }

    fn outline(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|row| format!("{}{} {}", "  ".repeat(row.depth), row.label, row.summary))
            .collect()
    }

    #[test]
    fn closed_variables_show_only_themselves() {
        let rows = rows(&variables(), &HashSet::new(), &Config::default());

        assert_eq!(outline(&rows), ["$over 100", "$orders 2 rows"]);
        assert_eq!(rows[0].fold, Fold::Leaf);
        assert_eq!(rows[1].fold, Fold::Closed);
    }

    #[test]
    fn opened_values_list_their_items_and_fields() {
        let open = HashSet::from([
            node("orders", Vec::new()),
            node("orders", vec![PathStep::Row(1)]),
        ]);

        let rows = rows(&variables(), &open, &Config::default());

        assert_eq!(
            outline(&rows),
            [
                "$over 100",
                "$orders 2 rows",
                "  0 2 fields",
                "  1 2 fields",
                "    customer Kofi",
                "    price 25",
            ]
        );
        assert_eq!(
            rows[4].node,
            Some(node(
                "orders",
                vec![PathStep::Row(1), PathStep::Field("customer".into())]
            ))
        );
    }

    #[test]
    fn a_long_list_counts_what_it_leaves_out() {
        let long = vec![(
            "n".to_string(),
            Value::test_list((0..250).map(Value::test_int).collect()),
        )];
        let open = HashSet::from([node("n", Vec::new())]);

        let rows = rows(&long, &open, &Config::default());

        assert_eq!(rows.len(), 1 + SHOWN_CHILDREN + 1);
        assert_eq!(rows.last().map(|row| row.label.as_ref()), Some("150 more"));
        assert_eq!(rows.last().and_then(|row| row.node.clone()), None);
    }

    #[test]
    fn a_node_is_written_as_the_path_to_it() {
        let price = node(
            "orders",
            vec![PathStep::Row(0), PathStep::Field("price".into())],
        );

        assert_eq!(price.to_string(), "$orders.0.price");
        assert_eq!(node("over", Vec::new()).to_string(), "$over");
    }

    #[test]
    fn a_node_finds_its_value_while_the_path_is_there() {
        let variables = variables();

        let price = node(
            "orders",
            vec![PathStep::Row(0), PathStep::Field("price".into())],
        );
        let gone = node("orders", vec![PathStep::Row(5)]);

        assert_eq!(price.value(&variables), Some(&Value::test_int(40)));
        assert_eq!(gone.value(&variables), None);
        assert_eq!(node("missing", Vec::new()).value(&variables), None);
    }
}
