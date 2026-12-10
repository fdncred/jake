//! The designer's palette: every command the Session can run, the common
//! ones first, found by name as you type and added as a new box with a
//! click, a drag or Enter.

use std::ops::Range;

use gpui::base::input::InputEvent;
use gpui::component::Sizable as _;
use gpui::component::input::{Input, InputState};
use gpui::component::tooltip::Tooltip;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement, Render, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, UniformListScrollHandle, Window, div, px, uniform_list,
};
use nucleo_matcher::pattern::CaseMatching;

use super::DesignerView;
use crate::ask::Choices;
use crate::help::Command;
use crate::ui::{Look, MonoText as _};

/// The commands listed first, with the text a new box starts with.
const COMMON: &[(&str, &str)] = &[
    ("ls", "ls"),
    ("open", "open "),
    ("where", "where "),
    ("select", "select "),
    ("reject", "reject "),
    ("get", "get "),
    ("sort-by", "sort-by "),
    ("first", "first 10"),
    ("last", "last 10"),
    ("uniq", "uniq"),
    ("group-by", "group-by "),
    ("each", "each {|row| $row }"),
    ("update", "update "),
    ("insert", "insert "),
    ("rename", "rename "),
    ("flatten", "flatten"),
    ("length", "length"),
    ("math sum", "math sum"),
    ("histogram", "histogram "),
    ("to json", "to json"),
];

/// A command the palette offers.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Entry {
    name: SharedString,
    /// The text a new box starts with.
    pub(super) template: SharedString,
    description: SharedString,
}

/// The command as it looks while dragged onto the canvas.
impl Render for Entry {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>();
        div()
            .px_2()
            .py_1()
            .rounded(px(6.))
            .border_1()
            .border_color(look.palette.accent)
            .bg(look.palette.surface)
            .mono_text(look)
            .text_color(look.palette.ink)
            .child(self.name.clone())
    }
}

/// The palette's commands and its search.
pub(super) struct Palette {
    entries: Vec<Entry>,
    /// How many of `entries` are common ones, listed first.
    common: usize,
    /// The names, for fuzzy matching.
    names: Choices,
    /// The entries the search keeps, best first.
    shown: Vec<usize>,
    field: Entity<InputState>,
    scroll: UniformListScrollHandle,
    _changed: Subscription,
}

impl Palette {
    /// A palette of `commands`, all listed until something is typed.
    ///
    /// # Arguments
    ///
    /// * `commands` - What [`crate::help::commands`] listed.
    /// * `window` - The designer's window, for the search field.
    /// * `cx` - The designer's context.
    pub(super) fn new(
        commands: Vec<Command>,
        window: &mut Window,
        cx: &mut Context<DesignerView>,
    ) -> Self {
        let field = cx.new(|cx| InputState::new(window, cx).placeholder("Search commands"));
        let changed = cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
            InputEvent::Change => this.search_palette(cx),
            InputEvent::PressEnter { .. } => this.add_first_shown(window, cx),
            InputEvent::Focus | InputEvent::Blur => {}
        });
        let (entries, common) = entries(commands);
        let names = Choices::new(
            Vec::new(),
            entries
                .iter()
                .map(|entry| vec![entry.name.to_string()])
                .collect(),
        );
        Self {
            shown: (0..entries.len()).collect(),
            entries,
            common,
            names,
            field,
            scroll: UniformListScrollHandle::new(),
            _changed: changed,
        }
    }
}

/// The common commands first, in their order, then the rest by name; a
/// common command the Session lacks is left out.
///
/// # Returns
///
/// The entries, and how many of them are common ones.
fn entries(commands: Vec<Command>) -> (Vec<Entry>, usize) {
    let mut common: Vec<Option<Entry>> = vec![None; COMMON.len()];
    let mut rest = Vec::with_capacity(commands.len());
    for command in commands {
        let at = COMMON.iter().position(|(name, _)| *name == command.name);
        let template = match at {
            Some(at) => SharedString::from(COMMON[at].1),
            None => format!("{} ", command.name).into(),
        };
        let entry = Entry {
            name: command.name.into(),
            template,
            description: command.description.into(),
        };
        match at {
            Some(at) => common[at] = Some(entry),
            None => rest.push(entry),
        }
    }
    let mut entries: Vec<Entry> = common.into_iter().flatten().collect();
    let common = entries.len();
    entries.append(&mut rest);
    (entries, common)
}

impl DesignerView {
    fn search_palette(&mut self, cx: &mut Context<Self>) {
        let filter = self.palette.field.read(cx).value();
        self.palette.shown = self
            .palette
            .names
            .matching(filter.trim(), CaseMatching::Smart, false);
        self.palette.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn add_first_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(&index) = self.palette.shown.first() {
            let template = self.palette.entries[index].template.clone();
            self.add(&template, None, window, cx);
        }
    }

    pub(super) fn render_palette(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>();
        // The line under the common commands means nothing once a search
        // has put the best matches first.
        let divided = self.palette.field.read(cx).value().trim().is_empty();
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .border_r_1()
            .border_color(look.palette.border)
            .child(
                div()
                    .text_size(look.font_size * 0.8)
                    .text_color(look.palette.faint)
                    .child("Click or drag in"),
            )
            .child(Input::new(&self.palette.field).small())
            .child(
                uniform_list(
                    "designer-palette",
                    self.palette.shown.len(),
                    cx.processor(move |this: &mut Self, range: Range<usize>, _window, cx| {
                        this.render_palette_rows(range, divided, cx)
                    }),
                )
                .track_scroll(&self.palette.scroll)
                .flex_1(),
            )
    }

    fn render_palette_rows(
        &self,
        range: Range<usize>,
        divided: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        range
            .filter_map(|row| {
                let entry = self.palette.entries.get(*self.palette.shown.get(row)?)?;
                let template = entry.template.clone();
                let tip = match entry.description.is_empty() {
                    true => entry.name.clone(),
                    false => format!("{}: {}", entry.name, entry.description).into(),
                };
                let element =
                    div()
                        .id(("palette", row))
                        .px_2()
                        .py_1()
                        .rounded(px(6.))
                        .mono_text(&look)
                        .text_size(look.font_size * 0.86)
                        .text_color(palette.ink)
                        .truncate()
                        .cursor_grab()
                        .hover(|style| style.bg(palette.band))
                        .when(divided && row == self.palette.common, |row| {
                            row.rounded_none().border_t_1().border_color(palette.border)
                        })
                        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                        .on_drag(entry.clone(), |drag, _, _, cx| cx.new(|_| drag.clone()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.add(&template, None, window, cx)
                        }))
                        .child(entry.name.clone());
                Some(element.into_any_element())
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(name: &str) -> Command {
        Command {
            name: name.to_string(),
            description: format!("{name} things"),
            category: "filters".to_string(),
        }
    }

    #[test]
    fn common_commands_come_first_in_their_order_then_the_rest() {
        let commands = ["append", "where", "ls", "zip"].map(command).to_vec();

        let (entries, common) = entries(commands);

        let names: Vec<&str> = entries.iter().map(|entry| entry.name.as_ref()).collect();
        assert_eq!(names, ["ls", "where", "append", "zip"]);
        assert_eq!(common, 2);
        assert_eq!(entries[1].template.as_ref(), "where ");
        assert_eq!(entries[2].template.as_ref(), "append ");
        assert_eq!(entries[2].description.as_ref(), "append things");
    }

    #[test]
    fn every_common_command_is_one_the_session_knows() {
        let snapshot = crate::engine::test_snapshot();

        let (_, common) = entries(crate::help::commands(&snapshot.engine_state));

        assert_eq!(common, COMMON.len());
    }
}
