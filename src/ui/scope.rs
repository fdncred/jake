//! The Scope Panel: the Session's variables, environment, modules and
//! overlays beside the Transcript, with what the last Entry changed marked.

use std::collections::HashSet;
use std::ops::Range;

use gpui::base::input::InputEvent;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::input::{Input, InputState};
use gpui::component::{Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, UniformListScrollHandle, Window, div, px, uniform_list,
};

use super::Look;
use crate::scope::{Change, Item, Section};

/// How wide the panel is.
pub const WIDTH: f32 = 380.;

/// What the panel tells the workspace.
#[derive(Clone, Debug)]
pub enum ScopeEvent {
    /// Put this text in the prompt.
    Insert(String),
    /// Close the panel.
    Close,
}

/// One row of the list: a section's heading or an Item.
#[derive(Clone, Copy, Debug)]
enum Row {
    /// A section's heading, with how many of its Items match the filter.
    Heading {
        section: Section,
        shown: usize,
    },
    Item(usize),
}

/// The Scope Panel.
pub struct ScopePanel {
    items: Vec<Item>,
    rows: Vec<Row>,
    /// Sections showing their heading alone.
    collapsed: HashSet<Section>,
    filter: Entity<InputState>,
    scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ScopeEvent> for ScopePanel {}

impl ScopePanel {
    /// An empty panel, until [`ScopePanel::set_items`] fills it.
    ///
    /// # Arguments
    ///
    /// * `window` - The window, for the filter field.
    /// * `cx` - The view's context.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter by name"));
        let subscription = cx.subscribe(&filter, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.refilter(cx);
            }
        });
        Self {
            items: Vec::new(),
            rows: Vec::new(),
            collapsed: HashSet::new(),
            filter,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: vec![subscription],
        }
    }

    /// Shows the Session's Items.
    ///
    /// # Arguments
    ///
    /// * `items` - What [`crate::scope::items`] listed.
    /// * `cx` - The view's context.
    pub fn set_items(&mut self, items: Vec<Item>, cx: &mut Context<Self>) {
        self.items = items;
        self.refilter(cx);
    }

    /// Rebuilds the rows from the Items whose names match the filter.
    fn refilter(&mut self, cx: &mut Context<Self>) {
        let filter = self.filter.read(cx).value().trim().to_lowercase();
        self.rows.clear();
        for section in Section::ALL {
            let start = self.rows.len();
            self.rows.extend(
                self.items
                    .iter()
                    .enumerate()
                    .filter(|(_, item)| item.section == section && item.matches(&filter))
                    .map(|(index, _)| Row::Item(index)),
            );
            let shown = self.rows.len() - start;
            if shown > 0 {
                if self.collapsed.contains(&section) {
                    self.rows.truncate(start);
                }
                self.rows.insert(start, Row::Heading { section, shown });
            }
        }
        cx.notify();
    }

    /// Shows a section's Items, or hides them behind its heading.
    fn toggle_section(&mut self, section: Section, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&section) {
            self.collapsed.insert(section);
        }
        self.refilter(cx);
    }

    /// The heading's text: the section, how many it lists, of how many
    /// when filtered, and how many the last Entry touched.
    fn heading(&self, section: Section, shown: usize) -> String {
        let (count, touched) = self
            .items
            .iter()
            .filter(|item| item.section == section)
            .fold((0, 0), |(count, touched), item| {
                (count + 1, touched + usize::from(item.change.is_some()))
            });
        let label = section.label();
        let listed = if shown == count {
            format!("{label} {count}")
        } else {
            format!("{label} {shown} of {count}")
        };
        match touched {
            0 => listed,
            touched => format!("{listed} \u{00b7} {touched} new or changed"),
        }
    }

    fn render_rows(
        &mut self,
        range: Range<usize>,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let palette = &look.palette;
        let height = look.line_height() + px(6.);
        range
            .filter_map(|position| {
                let row = div()
                    .id(("scope-row", position))
                    .w_full()
                    .h(height)
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .whitespace_nowrap()
                    .overflow_hidden();
                Some(match *self.rows.get(position)? {
                    Row::Heading { section, shown } => row
                        .pt_1()
                        .gap_1()
                        .cursor_pointer()
                        .text_size(look.font_size * 0.78)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.muted)
                        .child(
                            Icon::new(if self.collapsed.contains(&section) {
                                gpui::assets::IconName::ChevronRight
                            } else {
                                gpui::assets::IconName::ChevronDown
                            })
                            .xsmall(),
                        )
                        .child(self.heading(section, shown))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.toggle_section(section, cx)),
                        )
                        .into_any_element(),
                    Row::Item(index) => {
                        let item = self.items.get(index)?;
                        let mark = match item.change {
                            Some(Change::Added) => palette.success,
                            Some(Change::Changed) => palette.changed,
                            None => gpui::transparent_black(),
                        };
                        let insertion = item.insertion();
                        let tooltip: SharedString = match item.change {
                            Some(Change::Added) => {
                                format!("New in the last Entry. Click to insert {insertion}")
                            }
                            Some(Change::Changed) => {
                                format!("Changed by the last Entry. Click to insert {insertion}")
                            }
                            None => format!("Click to insert {insertion}"),
                        }
                        .into();
                        row.cursor_pointer()
                            .hover(|this| this.bg(palette.band))
                            .child(div().w(px(3.)).h(height * 0.6).rounded(px(2.)).bg(mark))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px(WIDTH * 0.45))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .font_family(look.mono_font.clone())
                                    .text_size(look.font_size * 0.86)
                                    .text_color(palette.ink)
                                    .child(item.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px(WIDTH * 0.3))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(look.font_size * 0.75)
                                    .text_color(palette.faint)
                                    .child(item.detail.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .font_family(look.mono_font.clone())
                                    .text_size(look.font_size * 0.8)
                                    .text_color(palette.muted)
                                    .child(item.preview.clone()),
                            )
                            .tooltip(move |window, cx| {
                                gpui::component::tooltip::Tooltip::new(tooltip.clone())
                                    .build(window, cx)
                            })
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(ScopeEvent::Insert(insertion.clone()))
                            }))
                            .into_any_element()
                    }
                })
            })
            .collect()
    }
}

impl Render for ScopePanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        div()
            .w(px(WIDTH))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(palette.border)
            .bg(palette.surface)
            .font_family(look.ui_font.clone())
            .text_size(look.font_size * 0.86)
            .child(
                div()
                    .px_3()
                    .pt_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(palette.ink)
                            .child("Scope"),
                    )
                    .child(
                        Button::new("scope-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(gpui::assets::IconName::Close))
                            .tooltip("Hide the Scope Panel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ScopeEvent::Close))),
                    ),
            )
            .child(
                div()
                    .px_3()
                    .pb_1()
                    .text_size(look.font_size * 0.75)
                    .text_color(palette.faint)
                    .child("What the Session holds. Marks show what the last Entry added or changed; click to insert."),
            )
            .child(div().px_3().pb_2().child(Input::new(&self.filter).small()))
            .when(self.rows.is_empty(), |this| {
                this.child(
                    div()
                        .px_3()
                        .text_color(palette.faint)
                        .child("Nothing matches"),
                )
            })
            .child(
                uniform_list(
                    "scope-rows",
                    self.rows.len(),
                    cx.processor(|this: &mut Self, range: Range<usize>, _window, cx| {
                        let look = cx.global::<Look>().clone();
                        this.render_rows(range, &look, cx)
                    }),
                )
                .track_scroll(&self.scroll)
                .w_full()
                .flex_1()
                .min_h_0()
                .pb_2(),
            )
    }
}
