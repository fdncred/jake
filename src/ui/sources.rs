//! The Sources Panel: the data files in the Session's directory, SQLite
//! tables, the `stor` database and polars dataframes, as a tree beside the
//! Transcript. A click writes the code that opens one.

use std::collections::HashSet;
use std::ops::Range;

use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Context, EventEmitter, InteractiveElement as _, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement as _, Styled, UniformListScrollHandle, Window, div,
    px, uniform_list,
};

use super::{Look, MonoText as _};
use crate::sources::{Listing, Section, Source};

/// How wide the panel is.
pub const WIDTH: f32 = 380.;

/// How far each level of the tree is indented.
const INDENT: f32 = 14.;

/// What the panel tells the workspace.
#[derive(Clone, Debug)]
pub enum SourcesEvent {
    /// Put this text in the prompt.
    Insert(String),
    /// The person allowed asking polars for dataframes' columns.
    ReadFrames,
    /// Close the panel.
    Close,
}

/// One row of the list.
#[derive(Clone, Debug)]
enum Row {
    /// A section's heading, with how many Sources it has.
    Heading { section: Section, count: usize },
    /// The line under the Dataframes heading that asks to read columns.
    AskPolars,
    /// A Source, by its place in the tree.
    Source { section: Section, path: Vec<usize> },
}

/// The Sources Panel.
pub struct SourcesPanel {
    listing: Option<Listing>,
    rows: Vec<Row>,
    /// Sections showing their heading alone.
    collapsed: HashSet<Section>,
    /// Sources showing their parts, by [`SourcesPanel::key`].
    expanded: HashSet<String>,
    scroll: UniformListScrollHandle,
}

impl EventEmitter<SourcesEvent> for SourcesPanel {}

impl SourcesPanel {
    /// An empty panel, until [`SourcesPanel::set_listing`] fills it.
    pub fn new() -> Self {
        Self {
            listing: None,
            rows: Vec::new(),
            collapsed: HashSet::new(),
            expanded: HashSet::new(),
            scroll: UniformListScrollHandle::new(),
        }
    }

    /// Shows what a scan found.
    ///
    /// # Arguments
    ///
    /// * `listing` - What [`crate::sources::scan`] listed.
    /// * `cx` - The view's context.
    pub fn set_listing(&mut self, listing: Listing, cx: &mut Context<Self>) {
        self.listing = Some(listing);
        self.rebuild(cx);
    }

    /// The Sources of a section.
    fn section(&self, section: Section) -> &[Source] {
        self.listing
            .iter()
            .flat_map(|listing| &listing.sections)
            .find(|(listed, _)| *listed == section)
            .map_or(&[], |(_, sources)| sources.as_slice())
    }

    /// The Source at a place in a section's tree.
    fn source(&self, section: Section, path: &[usize]) -> Option<&Source> {
        let (first, rest) = path.split_first()?;
        rest.iter()
            .try_fold(self.section(section).get(*first)?, |source, &place| {
                source.children.get(place)
            })
    }

    /// What names a Source across scans, where its place may change: its
    /// section and the names on the way to it.
    fn key(&self, section: Section, path: &[usize]) -> String {
        let mut key = format!("{section:?}");
        for end in 1..=path.len() {
            if let Some(source) = self.source(section, &path[..end]) {
                key.push('\u{1f}');
                key.push_str(&source.name);
            }
        }
        key
    }

    /// Rebuilds the rows from the listing and what is collapsed.
    fn rebuild(&mut self, cx: &mut Context<Self>) {
        let mut rows = Vec::new();
        for section in Section::ALL {
            let count = self.section(section).len();
            if count == 0 {
                continue;
            }
            rows.push(Row::Heading { section, count });
            if self.collapsed.contains(&section) {
                continue;
            }
            let unread = self
                .listing
                .as_ref()
                .is_some_and(|listing| listing.frames_unread);
            if section == Section::Frames && unread {
                rows.push(Row::AskPolars);
            }
            let mut path = Vec::new();
            self.push_rows(section, &mut path, &mut rows);
        }
        self.rows = rows;
        cx.notify();
    }

    /// Adds the rows of a Source's parts, and of theirs when expanded.
    fn push_rows(&self, section: Section, path: &mut Vec<usize>, rows: &mut Vec<Row>) {
        let count = match path.is_empty() {
            true => self.section(section).len(),
            false => self
                .source(section, path)
                .map_or(0, |source| source.children.len()),
        };
        for place in 0..count {
            path.push(place);
            rows.push(Row::Source {
                section,
                path: path.clone(),
            });
            if self.expanded.contains(&self.key(section, path)) {
                self.push_rows(section, path, rows);
            }
            path.pop();
        }
    }

    fn toggle_section(&mut self, section: Section, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&section) {
            self.collapsed.insert(section);
        }
        self.rebuild(cx);
    }

    fn toggle_source(&mut self, section: Section, path: &[usize], cx: &mut Context<Self>) {
        let key = self.key(section, path);
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        self.rebuild(cx);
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
                    .id(("sources-row", position))
                    .w_full()
                    .h(height)
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .whitespace_nowrap()
                    .overflow_hidden();
                Some(match self.rows.get(position)?.clone() {
                    Row::Heading { section, count } => row
                        .pt_1()
                        .gap_1()
                        .cursor_pointer()
                        .text_size(look.font_size * 0.78)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.muted)
                        .child(chevron(!self.collapsed.contains(&section)))
                        .child(format!("{} {count}", section.label()))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.toggle_section(section, cx)),
                        )
                        .into_any_element(),
                    Row::AskPolars => row
                        .text_size(look.font_size * 0.78)
                        .text_color(palette.faint)
                        .child("Their columns come from the polars plugin.")
                        .child(
                            Button::new("sources-read-frames")
                                .ghost()
                                .xsmall()
                                .label("Ask it")
                                .tooltip("Run polars schema on each dataframe")
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(SourcesEvent::ReadFrames)),
                                ),
                        )
                        .into_any_element(),
                    Row::Source { section, path } => {
                        let source = self.source(section, &path)?;
                        let expandable = !source.children.is_empty();
                        let expanded = self.expanded.contains(&self.key(section, &path));
                        let code = source.code.clone();
                        let tooltip: SharedString = format!("Click to insert {code}").into();
                        let indent = px(INDENT * (path.len() - 1) as f32);
                        row.cursor_pointer()
                            .hover(|this| this.bg(palette.band))
                            .child(
                                div()
                                    .id(("sources-expand", position))
                                    .pl(indent)
                                    .w(indent + px(INDENT))
                                    .flex_none()
                                    .text_color(palette.faint)
                                    .when(expandable, |this| {
                                        let path = path.clone();
                                        this.child(chevron(expanded)).on_click(cx.listener(
                                            move |this, _, _, cx| {
                                                // Opening the tree isn't a click on the row.
                                                cx.stop_propagation();
                                                this.toggle_source(section, &path, cx);
                                            },
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px(WIDTH * 0.55))
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .mono_text(look)
                                    .text_size(look.font_size * 0.86)
                                    .text_color(palette.ink)
                                    .child(source.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(look.font_size * 0.75)
                                    .text_color(palette.faint)
                                    .child(source.detail.clone()),
                            )
                            .tooltip(move |window, cx| {
                                gpui::component::tooltip::Tooltip::new(tooltip.clone())
                                    .build(window, cx)
                            })
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(SourcesEvent::Insert(code.clone()))
                            }))
                            .into_any_element()
                    }
                })
            })
            .collect()
    }
}

impl Default for SourcesPanel {
    fn default() -> Self {
        Self::new()
    }
}

/// A chevron pointing down when what it heads is open, else right.
pub(super) fn chevron(open: bool) -> Icon {
    Icon::new(match open {
        true => gpui::assets::IconName::ChevronDown,
        false => gpui::assets::IconName::ChevronRight,
    })
    .xsmall()
}

impl Render for SourcesPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let empty = match &self.listing {
            None => Some("Looking..."),
            Some(_) if self.rows.is_empty() => {
                Some("No data files, databases, stor tables or dataframes here")
            }
            Some(_) => None,
        };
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
                            .child("Sources"),
                    )
                    .child(
                        Button::new("sources-close")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(gpui::assets::IconName::Close))
                            .tooltip("Hide the Sources Panel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SourcesEvent::Close))),
                    ),
            )
            .child(
                div()
                    .px_3()
                    .pb_2()
                    .text_size(look.font_size * 0.75)
                    .text_color(palette.faint)
                    .child("Data in this directory and the Session. Click to insert the code that opens it."),
            )
            .children(empty.map(|empty| div().px_3().text_color(palette.faint).child(empty)))
            .child(
                uniform_list(
                    "sources-rows",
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
