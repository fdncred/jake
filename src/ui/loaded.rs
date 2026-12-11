//! The Loaded Files Panel: every file nushell has parsed, in sections that
//! fold, and the view that shows the source of the one picked.

use std::collections::HashSet;
use std::ops::Range;
use std::rc::Rc;

use gpui::assets::IconName;
use gpui::base::input::InputEvent;
use gpui::component::Sizable as _;
use gpui::component::input::{Input, InputState};
use gpui::component::tooltip::Tooltip;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _,
    IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, Task, UniformListScrollHandle, Window, div, px, relative, uniform_list,
};

use super::code_view::{self, Code, Marks};
use super::editor::highlight_lines;
use super::sources::chevron;
use super::{Look, MonoText as _, cards};
use crate::engine::Snapshot;
use crate::loaded::{LoadedFile, Section, files};

/// What the panel tells the panes around it.
#[derive(Clone, Copy, Debug)]
pub enum LoadedEvent {
    /// A file was picked, so its source should be in view.
    Picked,
}

/// One row of the list.
#[derive(Clone, Copy, Debug)]
enum Row {
    /// A section's heading, with how many of its files match the filter.
    Heading { section: Section, shown: usize },
    /// A file, by its place in the list nushell keeps.
    File(usize),
}

/// The Loaded Files Panel.
pub struct LoadedPanel {
    files: Vec<LoadedFile>,
    rows: Vec<Row>,
    /// Sections showing their heading alone.
    collapsed: HashSet<Section>,
    filter: Entity<InputState>,
    scroll: UniformListScrollHandle,
    /// The Session the files are listed from, which says how to highlight
    /// them.
    snapshot: Option<Snapshot>,
    source: Entity<SourceView>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<LoadedEvent> for LoadedPanel {}

impl LoadedPanel {
    /// An empty panel, until [`LoadedPanel::refresh`] fills it.
    ///
    /// # Arguments
    ///
    /// * `window` - The window, for the filter field.
    /// * `cx` - The view's context.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter by name or folder"));
        let source = cx.new(|_| SourceView::default());
        let subscriptions = [
            cx.subscribe(&filter, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.refilter(cx);
                }
            }),
            // The picked file's row is marked.
            cx.observe(&source, |_, _, cx| cx.notify()),
        ];
        Self {
            files: Vec::new(),
            rows: Vec::new(),
            collapsed: HashSet::new(),
            filter,
            scroll: UniformListScrollHandle::new(),
            snapshot: None,
            source,
            _subscriptions: subscriptions,
        }
    }

    /// What is typed in the filter, and how many rows it leaves.
    #[cfg(all(test, feature = "snapshot"))]
    pub(super) fn filtered(&self, cx: &gpui::App) -> (String, usize) {
        (self.filter.read(cx).value().to_string(), self.rows.len())
    }

    /// The view of the picked file's source.
    pub fn source(&self) -> &Entity<SourceView> {
        &self.source
    }

    /// Lists what a Session has loaded, and lets go of the picked file when
    /// the Session doesn't have it.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The Session.
    /// * `cx` - The view's context.
    pub fn refresh(&mut self, snapshot: Snapshot, cx: &mut Context<Self>) {
        self.files = files(&snapshot.engine_state);
        self.snapshot = Some(snapshot);
        let files = &self.files;
        self.source.update(cx, |source, cx| source.keep(files, cx));
        self.refilter(cx);
    }

    /// Rebuilds the rows from the files that match the filter.
    fn refilter(&mut self, cx: &mut Context<Self>) {
        let filter = self.filter.read(cx).value().trim().to_lowercase();
        self.rows.clear();
        for section in Section::ALL {
            let start = self.rows.len();
            self.rows.extend(
                self.files
                    .iter()
                    .enumerate()
                    .filter(|(_, file)| file.section == section && file.matches(&filter))
                    .map(|(index, _)| Row::File(index)),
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

    /// Shows a section's files, or hides them behind its heading.
    fn toggle_section(&mut self, section: Section, cx: &mut Context<Self>) {
        if !self.collapsed.remove(&section) {
            self.collapsed.insert(section);
        }
        self.refilter(cx);
    }

    /// Shows the source of the file at `index`.
    fn pick(&mut self, index: usize, cx: &mut Context<Self>) {
        let (Some(file), Some(snapshot)) = (self.files.get(index), self.snapshot.clone()) else {
            return;
        };
        self.source
            .update(cx, |source, cx| source.show(file.clone(), snapshot, cx));
        cx.emit(LoadedEvent::Picked);
    }

    /// The heading's text: the section, and how many it lists, of how many
    /// when filtered.
    fn heading(&self, section: Section, shown: usize) -> String {
        let label = section.label();
        let count = self
            .files
            .iter()
            .filter(|file| file.section == section)
            .count();
        match shown == count {
            true => format!("{label} {count}"),
            false => format!("{label} {shown} of {count}"),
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
                    .id(position)
                    .w_full()
                    .h(height)
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .cursor_pointer();
                Some(match *self.rows.get(position)? {
                    Row::Heading { section, shown } => row
                        .pt_1()
                        .gap_1()
                        .text_size(look.font_size * 0.78)
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(palette.muted)
                        .child(chevron(!self.collapsed.contains(&section)))
                        .child(self.heading(section, shown))
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.toggle_section(section, cx)),
                        )
                        .into_any_element(),
                    Row::File(index) => {
                        let file = self.files.get(index)?;
                        let picked = self.source.read(cx).shows(file);
                        let tooltip: SharedString = file.name.to_string().into();
                        row.map(|this| match picked {
                            true => this.bg(palette.accent_soft),
                            false => this.hover(|this| this.bg(palette.band)),
                        })
                        .child(
                            div()
                                .map(|this| match file.detail.is_empty() {
                                    true => this.flex_1().min_w_0(),
                                    false => this.flex_shrink_0().max_w(relative(0.6)),
                                })
                                .overflow_hidden()
                                .text_ellipsis()
                                .mono_text(look)
                                .text_size(look.font_size * 0.86)
                                .text_color(palette.ink)
                                .child(file.label.clone()),
                        )
                        .when(!file.detail.is_empty(), |this| {
                            this.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .text_size(look.font_size * 0.75)
                                    .text_color(palette.faint)
                                    .child(file.detail.clone()),
                            )
                        })
                        .child(
                            div()
                                .flex_none()
                                .text_size(look.font_size * 0.75)
                                .text_color(palette.muted)
                                .child(file.size.clone()),
                        )
                        .when(file.section == Section::Files, |this| {
                            this.tooltip(move |window, cx| {
                                Tooltip::new(tooltip.clone()).build(window, cx)
                            })
                        })
                        .on_click(cx.listener(move |this, _, _, cx| this.pick(index, cx)))
                        .into_any_element()
                    }
                })
            })
            .collect()
    }
}

impl Render for LoadedPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        // A Session always has files, so none means it hasn't started.
        let empty = match (self.files.is_empty(), self.rows.is_empty()) {
            (true, _) => Some("Waiting for Nushell"),
            (false, true) => Some("Nothing matches"),
            (false, false) => None,
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .font_family(look.ui_font.clone())
            .text_size(look.font_size * 0.86)
            .child(
                div()
                    .px_3()
                    .pt_2()
                    .pb_1()
                    .text_size(look.font_size * 0.75)
                    .text_color(palette.faint)
                    // A backslash at the end of a line carries the string on,
                    // without the next line's indent.
                    .child(
                        "Everything Nushell has loaded, as `view files` lists it. \
                         Click one to read it.",
                    ),
            )
            .child(div().px_3().pb_2().child(Input::new(&self.filter).small()))
            .when_some(empty, |this, empty| {
                this.child(div().px_3().text_color(palette.faint).child(empty))
            })
            .child(
                uniform_list(
                    "loaded-rows",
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

/// A picked file, and its source once it is highlighted.
struct Picked {
    file: LoadedFile,
    code: Option<Rc<Code>>,
    /// Highlights the source off the UI thread. Dropping the task, as
    /// picking another file does, stops it.
    _highlighting: Task<()>,
}

/// The source of the file picked in the Loaded Files Panel, to read.
#[derive(Default)]
pub struct SourceView {
    picked: Option<Picked>,
    scroll: UniformListScrollHandle,
}

impl SourceView {
    /// The file it shows, if any.
    pub fn file(&self) -> Option<&LoadedFile> {
        self.picked.as_ref().map(|picked| &picked.file)
    }

    /// Whether `file` is the one it shows.
    fn shows(&self, file: &LoadedFile) -> bool {
        self.file().is_some_and(|shown| shown.is_same(file))
    }

    /// Shows a file's source from the top, unless it shows it already.
    fn show(&mut self, file: LoadedFile, snapshot: Snapshot, cx: &mut Context<Self>) {
        if self.shows(&file) {
            return;
        }
        let content = file.content.clone();
        let lines = cx.background_spawn(async move {
            // A line keeps the carriage return of a file from Windows, which
            // would be drawn.
            let source = String::from_utf8_lossy(&content).replace("\r\n", "\n");
            // The newline that ends the last line doesn't start another.
            highlight_lines(&snapshot, source.strip_suffix('\n').unwrap_or(&source))
        });
        let highlighting = cx.spawn(async move |this, cx| {
            let lines = lines.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(picked) = &mut this.picked {
                    picked.code = Some(Rc::new(Code::new(lines)));
                    cx.notify();
                }
            });
        });
        self.picked = Some(Picked {
            file,
            code: None,
            _highlighting: highlighting,
        });
        self.scroll = UniformListScrollHandle::new();
        cx.notify();
    }

    /// Lets go of the file it shows unless it is one of `files`.
    fn keep(&mut self, files: &[LoadedFile], cx: &mut Context<Self>) {
        if self.picked.is_some() && !files.iter().any(|file| self.shows(file)) {
            self.picked = None;
            cx.notify();
        }
    }
}

impl Render for SourceView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let Some(picked) = &self.picked else {
            let hint = "Click a file in Loaded Files to read it";
            return cards::empty(IconName::FileCode, hint, &look);
        };
        let name = match picked.file.section {
            Section::Entries => "Entry".into(),
            Section::Files | Section::Nushell | Section::StandardLibrary => {
                SharedString::from(picked.file.name.to_string())
            }
        };
        let lines = picked.code.as_ref().map(|code| match code.len() {
            1 => "1 line".to_string(),
            lines => format!("{lines} lines"),
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .font_family(look.ui_font.clone())
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .flex()
                    .gap_2()
                    .border_b_1()
                    .border_color(palette.border)
                    .text_size(look.font_size * 0.75)
                    .text_color(palette.muted)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(name),
                    )
                    .children(lines.map(|lines| div().flex_none().child(lines))),
            )
            .children(picked.code.clone().map(|code| {
                div().flex_1().min_h_0().child(code_view::render(
                    "loaded-source",
                    code,
                    Marks::default(),
                    &self.scroll,
                    &look,
                ))
            }))
            .into_any_element()
    }
}
