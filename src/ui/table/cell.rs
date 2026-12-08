//! The Cell Inspector: one cell of a drawn table opened under it, with its
//! whole value, its type and cell path, ways to copy it, and for a
//! pipeline's result, code that gets the cell or sets it.

use gpui::assets::IconName;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputEvent, InputState};
use gpui::component::notification::Notification;
use gpui::component::{Icon, Sizable as _, WindowExt as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    App, AppContext as _, ClipboardItem, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Window, div, px,
};
use nu_protocol::engine::EngineState;
use nu_protocol::{Config, Value};
use nuon::{ToNuonConfig, ToStyle};

use crate::model::PathStep;
use crate::refine::{self, Refinement};
use crate::ui::{Look, MonoText as _, lines_element};

/// The lines of a value shown before it scrolls.
const SHOWN_LINES: f32 = 12.0;

/// What the inspector asks of the table it belongs to.
#[derive(Clone, Debug)]
pub enum CellEvent {
    /// The person closed it.
    Close,
    /// The person asked for code that gets or sets the cell.
    Refine(Refinement),
    /// The person asked to open the cell's nested value as its own Block.
    Open,
}

/// One cell, opened.
pub struct CellInspector {
    path: Option<Vec<PathStep>>,
    kind: SharedString,
    /// The whole value as text: a string as itself, anything else as NUON.
    shown: SharedString,
    /// The value as NUON, when it has a NUON form.
    nuon: Option<String>,
    /// Whether the edit box holds a string's own text, quoted when written,
    /// rather than nushell code.
    raw_string: bool,
    /// Whether code for the cell can go to the Prompt Editor.
    refinable: bool,
    /// Whether the cell holds a list or record that opens as a Block.
    nested: bool,
    editor: Entity<InputState>,
    _editing: Subscription,
}

impl EventEmitter<CellEvent> for CellInspector {}

/// Where an inspector comes from.
pub struct Opened<'a> {
    /// The cell path from the table's value, when the value is known.
    pub path: Option<Vec<PathStep>>,
    /// The cell's value, when the table keeps one.
    pub value: Option<&'a Value>,
    /// The cell as drawn, for a table with no value.
    pub drawn: &'a str,
    /// Whether code for the cell can go to the Prompt Editor.
    pub refinable: bool,
    /// Whether the cell opens as a Block.
    pub nested: bool,
}

impl CellInspector {
    /// An inspector for one cell.
    ///
    /// # Arguments
    ///
    /// * `opened` - The cell, and what the table knows of it.
    /// * `window` - For the edit box.
    /// * `cx` - The inspector's context.
    pub fn new(opened: Opened<'_>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (kind, shown, nuon, (edit, raw_string)) = match opened.value {
            Some(value) => (
                value.get_type().to_string(),
                copy_text(value),
                to_nuon(value, ToStyle::Spaces(2)),
                editable(value),
            ),
            None => (
                String::from("text"),
                opened.drawn.to_string(),
                None,
                (opened.drawn.to_string(), true),
            ),
        };
        let editor = cx.new(|cx| InputState::new(window, cx).default_value(edit));
        let editing = cx.subscribe_in(&editor, window, |this, _, event: &InputEvent, _, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.write_update(cx);
            }
        });
        Self {
            path: opened.path,
            kind: kind.into(),
            shown: shown.into(),
            nuon,
            raw_string,
            refinable: opened.refinable,
            nested: opened.nested,
            editor,
            _editing: editing,
        }
    }

    /// Asks for `update <path> <edited value>` in the Prompt Editor.
    fn write_update(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let text = self.editor.read(cx).value();
        cx.emit(CellEvent::Refine(Refinement::SetCell {
            path,
            literal: literal(&text, self.raw_string),
        }));
    }

    fn button(id: &'static str, icon: IconName, label: &'static str) -> Button {
        Button::new(id)
            .ghost()
            .xsmall()
            .icon(Icon::new(icon))
            .label(label)
    }
}

impl Render for CellInspector {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let path = self.path.as_deref().map(refine::cell_path);
        let shown = crate::ansi::parse(&self.shown);
        let editable = self.refinable && path.is_some();
        div()
            .flex()
            .flex_col()
            .gap_1()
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
                    .children(path.clone().map(|path| {
                        div()
                            .flex_shrink_0()
                            .mono_text(&look)
                            .text_color(palette.accent)
                            .child(path)
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(palette.muted)
                            .child(self.kind.clone()),
                    )
                    .child(
                        Self::button("cell-copy", IconName::Copy, "Copy")
                            .tooltip("Copy the value: a string as itself, anything else as NUON")
                            .on_click(cx.listener(|this, _, window, cx| {
                                let text = this.nuon.clone().filter(|_| !this.raw_string);
                                copy(
                                    text.unwrap_or_else(|| this.shown.to_string()),
                                    "the value",
                                    window,
                                    cx,
                                );
                            })),
                    )
                    .when(self.nuon.is_some() && self.raw_string, |this| {
                        this.child(
                            Self::button("cell-nuon", IconName::Braces, "NUON")
                                .tooltip("Copy the value as a NUON literal")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(nuon) = this.nuon.clone() {
                                        copy(nuon, "as NUON", window, cx);
                                    }
                                })),
                        )
                    })
                    .children(path.map(|path| {
                        Self::button("cell-path", IconName::Route, "Path")
                            .tooltip("Copy the cell path")
                            .on_click(move |_, window, cx| {
                                copy(path.clone(), "the cell path", window, cx);
                            })
                    }))
                    .when(self.nested, |this| {
                        this.child(
                            Self::button("cell-open", IconName::ExternalLink, "Open")
                                .tooltip("Open the value as its own Block")
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(CellEvent::Open))),
                        )
                    })
                    .child(
                        Button::new("cell-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Close))
                            .tooltip("Close")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(CellEvent::Close))),
                    ),
            )
            .child(
                div()
                    .id("cell-value")
                    .max_h(look.line_height() * SHOWN_LINES)
                    .overflow_scroll()
                    .mono_text(&look)
                    .text_color(palette.ink)
                    .child(lines_element("cell-value", &shown, &look)),
            )
            .when(editable, |this| {
                this.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.editor).small()),
                        )
                        .child(
                            Self::button("cell-set", IconName::Pencil, "Set")
                                .tooltip(if self.raw_string {
                                    "Write `update` with this text to the Prompt Editor"
                                } else {
                                    "Write `update` with this nushell value to the Prompt Editor"
                                })
                                .on_click(cx.listener(|this, _, _, cx| this.write_update(cx))),
                        )
                        .child(
                            Self::button("cell-get", IconName::ArrowDownToLine, "Get")
                                .tooltip("Write `get` for this cell to the Prompt Editor")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(path) = this.path.clone() {
                                        cx.emit(CellEvent::Refine(Refinement::GetCell { path }));
                                    }
                                })),
                        ),
                )
            })
    }
}

/// Puts `text` on the clipboard and says so, naming `what` was copied.
pub(super) fn copy(text: String, what: &str, window: &mut Window, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    window.push_notification(Notification::success(format!("Copied {what}")), cx);
}

/// A value as text to copy: a string as itself, anything else as NUON, or
/// as it prints when it has no NUON form.
pub(super) fn copy_text(value: &Value) -> String {
    match value {
        Value::String { val, .. } => val.clone(),
        _ => to_nuon(value, ToStyle::Spaces(2))
            .unwrap_or_else(|| value.to_expanded_string(", ", &Config::default())),
    }
}

/// `value` as NUON in `style`, or `None` when it has no NUON form, as a
/// closure has none.
fn to_nuon(value: &Value, style: ToStyle) -> Option<String> {
    // NUON needs an engine only to write closures, which it refuses here.
    nuon::to_nuon(
        &EngineState::new(),
        value,
        ToNuonConfig::default().style(style),
    )
    .ok()
}

/// What the edit box starts with, and whether that is a string's own text
/// rather than nushell code. A string over several lines is edited as a
/// quoted literal, since the box holds one line.
fn editable(value: &Value) -> (String, bool) {
    let code = match value {
        Value::String { val, .. } if !val.contains(['\n', '\r']) => return (val.clone(), true),
        Value::String { val, .. } => nu_utils::escape_quote_string(val),
        _ => to_nuon(value, ToStyle::Raw)
            .unwrap_or_else(|| value.to_expanded_string(", ", &Config::default())),
    };
    // Compact NUON breaks no lines of its own, so a line break can only sit
    // in a quoted string, where its escape means the same.
    (code.replace('\n', "\\n").replace('\r', "\\r"), false)
}

/// The nushell code an edit writes: a string's text quoted, or the code as
/// typed.
fn literal(text: &str, raw_string: bool) -> String {
    if raw_string {
        nu_utils::escape_quote_string(text)
    } else {
        text.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_show_and_edit_as_their_own_text() {
        let value = Value::test_string("it's \"here\"");

        let (edit, raw) = editable(&value);

        assert_eq!(copy_text(&value), "it's \"here\"");
        assert!(raw);
        assert_eq!(literal(&edit, raw), "\"it's \\\"here\\\"\"");
    }

    #[test]
    fn other_values_show_as_nuon_and_edit_as_code() {
        let record = Value::test_record(nu_protocol::record! {
            "a" => Value::test_int(1),
            "b" => Value::test_list(vec![Value::test_int(2)]),
        });
        let lines = Value::test_string("one\ntwo");

        let (edit, raw) = editable(&record);
        let (multi, multi_raw) = editable(&lines);

        assert_eq!(copy_text(&record), "{\n  a: 1,\n  b: [\n    2\n  ]\n}");
        assert_eq!((edit.as_str(), raw), ("{a:1,b:[2]}", false));
        assert_eq!(literal(&edit, raw), "{a:1,b:[2]}");
        assert_eq!((multi.as_str(), multi_raw), ("\"one\\ntwo\"", false));
    }

    #[test]
    fn values_without_nuon_still_show() {
        let closure = Value::test_closure(nu_protocol::engine::Closure {
            block_id: nu_protocol::BlockId::new(0),
            captures: Vec::new(),
        });

        assert_eq!(to_nuon(&closure, ToStyle::Raw), None);
        assert!(!copy_text(&closure).is_empty());
    }
}
