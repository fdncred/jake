//! Tables: a header and virtualized rows in a capped, self-scrolling card,
//! with rectangular cell selection for copying. With `table --expand`,
//! nested lists and records are tables drawn inside their cells.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use gpui::assets::IconName;
use gpui::base::TextSelection;
use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::hover_card::HoverCard;
use gpui::component::menu::{ContextMenuExt as _, PopupMenu, PopupMenuItem};
use gpui::component::popover::Popover;
use gpui::component::{Selectable as _, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyElement, AppContext as _, Context, Div, Entity, EventEmitter, FontWeight, Hsla,
    InteractiveElement as _, IntoElement, ListAlignment, ListState, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, Pixels, Render, ScrollStrategy, SharedString, Size,
    StatefulInteractiveElement as _, Styled, Task, TextRun, UniformListScrollHandle, WeakEntity,
    Window, div, list, px, relative, size, uniform_list,
};
use nu_protocol::Value;
use unicode_width::UnicodeWidthStr;

use super::{Look, MonoText as _, icon_button};
use crate::chart::Extent;
use crate::diff::{Mark, Marks};
use crate::engine::Snapshot;
use crate::format::Formatter;
use crate::frame::{Frame, FrameKind};
use crate::model::{
    Align, BlockId, Cell, CellRange, Column, PathStep, Row, Table, TableKind, ValueKind,
};
use crate::picture::{self, Cut};
use crate::profile::{self, Profile};
use crate::reads_as::{self, ReadsAs};
use crate::refine::{self, Conversion, Refinement};
use crate::settings::{NestedDoubleClick, TableStyle};

mod cell;
mod checklist;
mod pivot;

use cell::{CellEvent, CellInspector, Opened};
use checklist::{ChecklistEvent, ChecklistView};
use pivot::{PivotEvent, PivotView};

use super::strings::{StringsEvent, StringsView};

/// The rows measured for column widths before the table is first drawn.
/// Rows further down are measured as they scroll into view, and their
/// columns widen then.
const MEASURED_ROWS: usize = 2000;
/// Space either side of a cell's text.
const CELL_PADDING: f32 = 10.0;
/// Space above and below a table drawn inside a cell.
const NESTED_INSET: f32 = 4.0;
/// The border around a table drawn inside a cell.
const NESTED_BORDER: f32 = 1.0;
/// The most items or fields a nested value shows inside its cell, or in a
/// peek, above an "N more" line.
const NESTED_ROWS: usize = 10;
/// Until the user chooses, nested values show inside their cells when the
/// whole value is known and they add no more rows than this in all.
const FEW_NESTED_ROWS: usize = 40;
/// The most nested values opened on the UI thread at once; more open in
/// the background, so the window never waits on a long table.
const NESTED_IN_PLACE: usize = 200;
/// The room a peek's card leaves on each side of it in the window; a value
/// larger than the rest is cut off.
const PEEK_MARGIN: f32 = 40.0;

/// What a table tells the workspace.
#[derive(Clone, Debug)]
pub enum TableEvent {
    /// The user selected cells here; other selections should clear.
    Selected,
    /// The user opened a nested value, to show as its own block.
    Open {
        /// Where it came from, such as `[3].files`.
        title: SharedString,
        /// The value.
        value: Arc<Value>,
    },
    /// The user asked to see this table as `table` prints it.
    ShowText,
    /// The user asked to see this table as a chart.
    ShowChart,
    /// The user picked a refinement from a header or cell menu.
    Refine(Refinement),
    /// The user asked to follow a row, by its index, through the Stages
    /// after the one whose output this is.
    TraceRow(usize),
    /// The pointer, with alt held, is over a cell whose value has this
    /// span, or has left it.
    Origin(Option<nu_protocol::Span>),
    /// The user showed the nested values inside their cells, or folded
    /// them back to summaries.
    Nesting(bool),
}

/// What a column, or a record field, can be made into, for its Convert
/// submenu.
struct Conversions {
    /// The submenu's title, such as `Convert mem to`.
    title: String,
    /// The column or field, or `None` for a list of plain values.
    column: Option<String>,
    /// What it can be made into, in menu order.
    to: Vec<Conversion>,
    /// Detect every column's type, offered when rows are records and some
    /// column holds text.
    every: Option<Refinement>,
    /// What every value of the column reads as, which the detected type
    /// would make it.
    reads_as: Option<ReadsAs>,
}

/// What a right click landed on, which decides what its menu offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuTarget {
    /// A header, by display column.
    Header(usize),
    /// A cell, as (data row, display column).
    Cell(usize, usize),
}

/// One table block.
pub struct TableView {
    id: BlockId,
    table: Table,
    value: Option<Arc<Value>>,
    title: Option<SharedString>,
    /// Content widths of the display columns, index first.
    widths: Vec<Pixels>,
    measured_rows: usize,
    /// The style and size the widths were measured in.
    measured_in: Option<(TableStyle, Pixels)>,
    /// The sizes of the tables drawn inside cells, by row and display
    /// column, for the rows measured so far.
    nested: HashMap<(usize, usize), Nested>,
    /// Whether some row is taller than one line, so rows differ in height.
    variable: bool,
    /// Each row's height, when rows differ in height.
    heights: Vec<Pixels>,
    /// The drawn rows' total height.
    body_height: Pixels,
    /// The row count and drawn row count `body_height` was summed for.
    body_for: Option<(usize, usize)>,
    /// Rows of differing heights scroll in a list that knows each one's
    /// height; rows of one height use `scroll`.
    rows_list: Option<ListState>,
    scroll: UniformListScrollHandle,
    expanded: bool,
    selection: Option<CellRange>,
    anchor: Option<(usize, usize)>,
    dragging: bool,
    abbreviated: Option<usize>,
    /// Whether its header and cell menus offer refinements, which only the
    /// result of a pipeline can take.
    refinable: bool,
    menu_target: Option<MenuTarget>,
    /// Where each data column's data bars start and end.
    bars: Vec<Option<Extent>>,
    /// The last profile shown, as (data column, rows it counted, profile).
    profile: Option<(usize, usize, Arc<Profile>)>,
    /// Cells marked as changed by a Live Entry's last run, or as added or
    /// removed in a Comparison.
    marks: Marks,
    /// Set when `explore` opened it, so nested values open in its place:
    /// the levels above the one shown, outermost first.
    explorer: Option<Vec<TableView>>,
    /// Scroll to the last row at the next draw, as `explore --tail` asks.
    to_end: bool,
    /// Drawn for a picture: every row shown, with no footer.
    picture: bool,
    /// The open Cell Inspector, and the cell it shows as (data row,
    /// display column).
    inspector: Option<((usize, usize), Entity<CellInspector>)>,
    /// The Value Checklist open under a header's funnel, and its display
    /// column.
    checklist: Option<(usize, Entity<ChecklistView>)>,
    /// The Pivot Builder, when open below the table.
    pivot: Option<Entity<PivotView>>,
    /// The String Builder, when open below the table.
    strings: Option<Entity<StringsView>>,
    /// Whether its source asked for it as `table` prints it, so its Block
    /// opened as Text.
    asked_for_text: bool,
    /// Whether it shows a Stage's output with Stages after it, so a row
    /// can be traced through them.
    traceable: bool,
    /// The cell alt-hovered for its origin.
    origin_cell: Option<(usize, usize)>,
    /// The tallest it grows before scrolling, when set by whoever shows it
    /// rather than by the Transcript's height.
    cap: Option<Pixels>,
    /// The Session it was drawn in, which formats the values nested in its
    /// cells for Nested and peeks.
    snapshot: Option<Snapshot>,
    /// Whether nested values are drawn inside their cells.
    nesting: bool,
    /// The rows whose nested values were opened, or are opening, while
    /// `nesting` is on: those above this one.
    opened_to: usize,
    /// Whether some cell holds a nested value.
    has_nested: bool,
    /// The value a peek shows, kept while its card is open.
    peek: Option<Peek>,
    /// What each data column of text reads as, once worked out in the
    /// background for a result's list.
    reads_as: Option<Arc<[Option<ReadsAs>]>>,
    /// Working out `reads_as`, kept once done so it runs once a value.
    reading: Option<Task<()>>,
    /// Whether some column held nothing but text, and how many rows there
    /// were then. The footer asks on every frame, and finding out reads
    /// every row. A `Cell` lets `&self` methods keep it.
    has_text_at: std::cell::Cell<Option<(usize, bool)>>,
}

/// A nested value as a peek shows it, formatted and measured once.
#[derive(Clone)]
struct Peek {
    value: Arc<Value>,
    table: Arc<Table>,
    layout: Arc<Nested>,
    /// The style and size it was measured in.
    measured_in: (TableStyle, Pixels),
}

/// A nested value to open inside its cell: (data row, data column, value).
type Wanted = (usize, usize, Arc<Value>);

/// Where a peeked value sits, which heads its card.
#[derive(Clone)]
enum PeekPath {
    /// A cell of the view's own table, as (data row, data column), whose
    /// path is written only once its card opens.
    Cell(usize, usize),
    /// A cell of a table drawn inside a cell, its path written out.
    Written(SharedString),
}

/// What lets a table drawn inside a cell peek at the values nested in its
/// own cells.
#[derive(Clone)]
struct PeekFrom {
    view: WeakEntity<TableView>,
    /// The cell path from the outer table's value to this table's, such as
    /// `[2].items`.
    path: SharedString,
}

impl EventEmitter<TableEvent> for TableView {}

impl TableView {
    /// A table block.
    ///
    /// # Arguments
    ///
    /// * `id` - The block's id.
    /// * `table` - What to draw.
    /// * `value` - The value it shows, if any.
    /// * `abbreviated` - `table.abbreviated_row_count` from the config;
    ///   the table's own `--abbreviated` wins over it.
    pub fn new(
        id: BlockId,
        table: Table,
        value: Option<Arc<Value>>,
        abbreviated: Option<usize>,
    ) -> Self {
        Self {
            id,
            value,
            title: None,
            widths: Vec::new(),
            measured_rows: 0,
            measured_in: None,
            nested: HashMap::new(),
            variable: table.has_tall_rows(),
            heights: Vec::new(),
            body_height: Pixels::ZERO,
            body_for: None,
            rows_list: None,
            scroll: UniformListScrollHandle::new(),
            expanded: false,
            selection: None,
            anchor: None,
            dragging: false,
            abbreviated: table.request.abbreviated().or(abbreviated),
            refinable: false,
            menu_target: None,
            bars: bar_extents(&table),
            profile: None,
            marks: Marks::new(),
            explorer: None,
            to_end: false,
            picture: false,
            cap: None,
            inspector: None,
            checklist: None,
            pivot: None,
            strings: None,
            asked_for_text: false,
            traceable: false,
            origin_cell: None,
            snapshot: None,
            nesting: false,
            opened_to: 0,
            has_nested: has_nested(&table.rows),
            peek: None,
            reads_as: None,
            reading: None,
            has_text_at: std::cell::Cell::new(None),
            table,
        }
    }

    /// A copy to draw whole in a picture, with no footer: the rows that fit
    /// in `room`, and what that leaves out.
    ///
    /// # Arguments
    ///
    /// * `room` - The most height it may take, title and header included.
    /// * `look` - The look it is drawn in, which sets the rows' heights.
    pub fn picture(&self, room: Pixels, look: &Look) -> (Self, Option<Cut>) {
        let line = row_height(look);
        let room = room - self.chrome_height(look);
        let height = |row: usize| match self.variable {
            true => row_height_of(&self.table.rows[row], look),
            false => line,
        };
        let shown: Pixels = (0..self.display_rows())
            .map(|display| self.data_row(display).map_or(line, height))
            .sum();
        let (table, abbreviated, cut) = if shown <= room {
            (self.table.clone(), self.abbreviated, None)
        } else {
            let total = self.table.rows.len();
            let fit = picture::rows_within(
                (0..total).map(|row| f32::from(height(row))),
                f32::from(room),
            );
            (self.table.head(fit), None, Cut::of(fit, total, "rows"))
        };
        let mut copy = Self::new(self.id, table, self.value.clone(), abbreviated);
        copy.title = self.title.clone();
        copy.picture = true;
        (copy, cut)
    }

    /// Measures it and gives the size it is drawn at, uncapped.
    ///
    /// # Arguments
    ///
    /// * `look` - The look it is drawn in.
    /// * `window` - A window, whose text system measures its text.
    pub fn natural_size(&mut self, look: &Look, window: &mut Window) -> Size<Pixels> {
        self.measure(look, window);
        size(
            frame_width(&self.widths) + px(2.),
            self.chrome_height(look) + self.body_height,
        )
    }

    /// The height of what surrounds its rows: the title, the header and a
    /// point of border above and below.
    fn chrome_height(&self, look: &Look) -> Pixels {
        let header = if self.table.header {
            row_height(look)
        } else {
            Pixels::ZERO
        };
        let title = if self.title.is_some() {
            look.line_height()
        } else {
            Pixels::ZERO
        };
        title + header + px(2.)
    }

    /// Opens nested values in its place rather than as Blocks of their own,
    /// with the way back above it, as `explore` does.
    ///
    /// # Arguments
    ///
    /// * `tail` - Start at the last row.
    pub fn explore(&mut self, tail: bool) {
        self.explorer = Some(Vec::new());
        self.to_end = tail;
    }

    /// Whether `explore` opened it.
    pub fn exploring(&self) -> bool {
        self.explorer.is_some()
    }

    /// Shows a nested value in its place, one level down, keeping the
    /// level it leaves to go back to.
    ///
    /// # Arguments
    ///
    /// * `title` - Where the value came from, such as `[3].files`.
    /// * `table` - The value as a table.
    /// * `value` - The value.
    pub fn enter(
        &mut self,
        title: SharedString,
        table: Table,
        value: Arc<Value>,
        cx: &mut Context<Self>,
    ) {
        let Some(mut above) = self.explorer.take() else {
            return;
        };
        let mut level = Self::new(self.id, table, Some(value), self.abbreviated).with_title(title);
        level.expanded = self.expanded;
        level.snapshot = self.snapshot.clone();
        level.nesting = self.nesting && level.nestable();
        above.push(std::mem::replace(self, level));
        self.explorer = Some(above);
        cx.notify();
    }

    /// Goes back up to the level at `depth`, the top being 0.
    fn leave_to(&mut self, depth: usize, cx: &mut Context<Self>) {
        let Some(mut above) = self.explorer.take() else {
            return;
        };
        above.truncate(depth + 1);
        let Some(mut level) = above.pop() else {
            return;
        };
        level.explorer = Some(above);
        level.expanded = self.expanded;
        *self = level;
        cx.notify();
    }

    /// The way back up, above an explored table: each level a link, the
    /// one shown last.
    fn render_trail(&self, above: &[TableView], look: &Look, cx: &mut Context<Self>) -> Div {
        let palette = &look.palette;
        let titles: Vec<&str> = above
            .iter()
            .map(|level| level.title.as_deref().unwrap_or(""))
            .chain([self.title.as_deref().unwrap_or("")])
            .collect();
        // Each title is its whole path, so a level's step is what it adds
        // to the title above it.
        let step = |depth: usize| -> SharedString {
            match depth.checked_sub(1) {
                None => "top".into(),
                Some(parent) => {
                    let title = titles[depth];
                    title
                        .strip_prefix(titles[parent])
                        .unwrap_or(title)
                        .to_string()
                        .into()
                }
            }
        };
        let depth = above.len();
        let separator = || div().text_color(palette.faint).child(">");
        let mut trail = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .mono_text(look)
            .text_size(look.font_size * 0.85);
        for level in 0..depth {
            trail = trail
                .child(
                    Button::new(("trail", level))
                        .ghost()
                        .xsmall()
                        .label(step(level))
                        .tooltip("Go back to this level")
                        .on_click(cx.listener(move |this, _, _, cx| this.leave_to(level, cx))),
                )
                .child(separator());
        }
        trail
            .child(div().text_color(palette.accent).child(step(depth)))
            .when(depth == 0, |this| {
                this.child(
                    div()
                        .pl_2()
                        .font_family(look.ui_font.clone())
                        .text_color(palette.faint)
                        .child("Click a nested value to open it here"),
                )
            })
    }

    /// Shows `table` in place of what it showed, as a Live Entry's new
    /// result, with `marks` on its cells. Everything measured from the old
    /// rows is measured again; the scroll position, size and menus stay.
    ///
    /// # Arguments
    ///
    /// * `table` - The new rows.
    /// * `value` - The value they show.
    /// * `marks` - The cells to mark.
    pub fn replace(&mut self, table: Table, value: Option<Arc<Value>>, marks: Marks) {
        let mut fresh = Self::new(self.id, table, value, self.abbreviated);
        fresh.title = self.title.take();
        fresh.expanded = self.expanded;
        fresh.snapshot = self.snapshot.take();
        fresh.nesting = self.nesting && fresh.nestable();
        fresh.refinable = self.refinable;
        fresh.asked_for_text = self.asked_for_text;
        fresh.scroll = self.scroll.clone();
        fresh.marks = marks;
        *self = fresh;
    }

    /// Marks cells, as a Comparison does.
    pub fn set_marks(&mut self, marks: Marks) {
        self.marks = marks;
    }

    /// Caps its height at `rows` rows, header included, for a table shown
    /// outside the Transcript, whose height means nothing to it.
    pub fn cap_rows(&mut self, rows: usize, look: &Look) {
        self.cap = Some(row_height(look) * rows as f32);
    }

    /// A data column's profile, worked out again only when rows have
    /// arrived since it was last asked for.
    fn profile(&mut self, column: usize) -> Arc<Profile> {
        let rows = self.table.rows.len();
        match &self.profile {
            Some((cached, counted, profile)) if *cached == column && *counted == rows => {
                profile.clone()
            }
            Some(_) | None => {
                let profile = Arc::new(Profile::of(&self.table, column));
                self.profile = Some((column, rows, profile.clone()));
                profile
            }
        }
    }

    /// A cell's path and value, by data row and display column, when the
    /// table keeps the value it draws.
    fn value_at(&self, row: usize, column: usize) -> Option<(Vec<PathStep>, &Value)> {
        self.table.cell_value(self.value.as_deref()?, row, column)
    }

    /// Says which cell the pointer is over with alt held, so the Entry can
    /// mark the code that made its value.
    fn point_at(&mut self, cell: Option<(usize, usize)>, cx: &mut Context<Self>) {
        if self.origin_cell == cell {
            return;
        }
        self.origin_cell = cell;
        let span = cell
            .and_then(|(row, column)| self.value_at(row, column))
            .map(|(_, value)| value.span());
        cx.emit(TableEvent::Origin(span));
    }

    /// Lets the rows of a Stage's output be traced through the Stages after
    /// it.
    pub fn set_traceable(&mut self, traceable: bool) {
        self.traceable = traceable;
    }

    /// Lets it format the values nested in its cells, which Nested shows
    /// inside them and a peek shows on hover.
    ///
    /// # Arguments
    ///
    /// * `snapshot` - The Session it was drawn in, for its config and colors.
    pub fn with_snapshot(mut self, snapshot: Option<Snapshot>) -> Self {
        self.snapshot = snapshot;
        self
    }

    /// Notes that its source asked for it as `table` prints it.
    ///
    /// # Arguments
    ///
    /// * `asked` - Whether its Block opened as Text.
    pub fn with_text_asked(mut self, asked: bool) -> Self {
        self.asked_for_text = asked;
        self
    }

    /// Whether its source asked for it as `table` prints it.
    pub fn asked_for_text(&self) -> bool {
        self.asked_for_text
    }

    /// Shows its nested values inside their cells as `choice` says or,
    /// when the user hasn't chosen, when they are few.
    ///
    /// # Arguments
    ///
    /// * `choice` - What the user last chose for the Entry's tables, if
    ///   anything.
    pub fn apply_nesting(&mut self, choice: Option<bool>, cx: &mut Context<Self>) {
        if self.nestable() && choice.unwrap_or_else(|| self.few_nested()) {
            self.set_nesting(true, cx);
        }
    }

    /// Whether Nested has something to show: a cell holds a nested value
    /// that `table --expand` didn't already draw, and there is a Session to
    /// format it in.
    fn nestable(&self) -> bool {
        self.has_nested && self.snapshot.is_some() && self.table.request.expand_depth() == 0
    }

    /// Whether the whole value is known and its nested values add at most
    /// [`FEW_NESTED_ROWS`] rows, counting an "N more" line for each one cut.
    /// Never in an Explorer, which opens one level at a click.
    fn few_nested(&self) -> bool {
        if self.value.is_none() || self.exploring() {
            return false;
        }
        let mut added = 0;
        for value in self
            .table
            .rows
            .iter()
            .flat_map(|row| &row.cells)
            .filter_map(|cell| cell.nested.as_deref())
        {
            let items = match value {
                Value::List { vals, .. } => vals.len(),
                Value::Record { val, .. } => val.len(),
                _ => 0,
            };
            added += items.min(NESTED_ROWS) + usize::from(items > NESTED_ROWS);
            if added > FEW_NESTED_ROWS {
                return false;
            }
        }
        true
    }

    fn toggle_nesting(&mut self, cx: &mut Context<Self>) {
        let shown = !self.nesting;
        self.set_nesting(shown, cx);
        cx.emit(TableEvent::Nesting(shown));
    }

    fn set_nesting(&mut self, shown: bool, cx: &mut Context<Self>) {
        if self.nesting == shown {
            return;
        }
        self.nesting = shown;
        if shown {
            self.open_pending(cx);
        } else {
            self.fold();
        }
        cx.notify();
    }

    /// Opens the nested values of rows not opened yet while Nested is on:
    /// here and now when they are few, else in the background.
    fn open_pending(&mut self, cx: &mut Context<Self>) {
        let rows = self.opened_to..self.table.rows.len();
        if !self.nesting || rows.is_empty() {
            return;
        }
        self.opened_to = rows.end;
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let wanted: Vec<Wanted> = self.table.rows[rows.clone()]
            .iter()
            .zip(rows)
            .flat_map(|(row, index)| {
                row.cells
                    .iter()
                    .enumerate()
                    .filter_map(move |(column, cell)| {
                        let value = cell.nested.as_ref().filter(|_| cell.expanded.is_none())?;
                        Some((index, column, value.clone()))
                    })
            })
            .collect();
        if wanted.len() <= NESTED_IN_PLACE {
            let opened = previews(&snapshot, wanted);
            self.put_previews(opened);
            return;
        }
        let opening = cx.background_spawn(async move { previews(&snapshot, wanted) });
        cx.spawn(async move |this, cx| {
            let opened = opening.await;
            let _ = this.update(cx, |this, cx| {
                this.put_previews(opened);
                cx.notify();
            });
        })
        .detach();
    }

    /// Works out in the background what each column of text in a result's
    /// list reads as, once its value is whole, so its header can flag it.
    /// A dataframe's columns already have types, and `detect type` has no
    /// polars form.
    fn read_columns(&mut self, cx: &mut Context<Self>) {
        if self.reading.is_some() || !self.listed() || self.frame().is_some() {
            return;
        }
        let (Some(value), Some(snapshot)) = (self.value.clone(), self.snapshot.clone()) else {
            return;
        };
        let index = usize::from(self.table.index);
        let width = self.table.columns.len();
        // Only columns of nothing but text are read, named as `column_name`
        // names them.
        let columns: Vec<(usize, Option<String>)> = (0..width)
            .filter(|&data| {
                let kinds = self.table.kind_counts(data);
                !kinds.is_empty() && kinds.iter().all(|(kind, _)| *kind == ValueKind::String)
            })
            .map(|data| (data, self.column_name(data + index)))
            .collect();
        let reading = cx.background_spawn(async move {
            let mut found = vec![None; width];
            for (data, name) in columns {
                found[data] = reads_as::column_texts(&value, name.as_deref())
                    .and_then(|texts| reads_as::reads_as(&snapshot, &texts));
            }
            Arc::<[Option<ReadsAs>]>::from(found)
        });
        self.reading = Some(cx.spawn(async move |this, cx| {
            let found = reading.await;
            let _ = this.update(cx, |this, cx| {
                this.reads_as = Some(found);
                cx.notify();
            });
        }));
    }

    /// What a data column of text reads as, once worked out.
    fn column_reads_as(&self, data: usize) -> Option<ReadsAs> {
        self.reads_as.as_ref()?.get(data).copied().flatten()
    }

    /// Puts opened values in their cells, unless Nested was turned off or
    /// the cell holds another value by now.
    fn put_previews(&mut self, opened: Vec<(Wanted, Table)>) {
        if !self.nesting {
            return;
        }
        let mut put = false;
        for ((row, column, value), table) in opened {
            let Some(cell) = self
                .table
                .rows
                .get_mut(row)
                .and_then(|row| row.cells.get_mut(column))
            else {
                continue;
            };
            if cell
                .nested
                .as_ref()
                .is_some_and(|held| Arc::ptr_eq(held, &value))
            {
                cell.expanded = Some(Arc::new(table));
                put = true;
            }
        }
        if put {
            self.variable = true;
            self.remeasure();
        }
    }

    /// Folds every nested value back to its summary. Only Nested opens
    /// them, since it isn't offered once `table --expand` has.
    fn fold(&mut self) {
        for cell in self.table.rows.iter_mut().flat_map(|row| &mut row.cells) {
            if cell.nested.is_some() {
                cell.expanded = None;
            }
        }
        self.opened_to = 0;
        self.variable = self.table.has_tall_rows();
        self.remeasure();
    }

    /// Forgets every width and height measured, to measure them again at
    /// the next draw.
    fn remeasure(&mut self) {
        self.measured_in = None;
    }

    /// A nested value as its peek shows it, formatted and measured the first
    /// time its card asks.
    fn peek(&mut self, value: &Arc<Value>, look: &Look, window: &mut Window) -> Option<Peek> {
        let measured_in = (look.table_style, look.font_size);
        if let Some(peek) = self
            .peek
            .as_ref()
            .filter(|peek| Arc::ptr_eq(&peek.value, value) && peek.measured_in == measured_in)
        {
            return Some(peek.clone());
        }
        let snapshot = self.snapshot.as_ref()?;
        let table = Formatter::new(&snapshot.engine_state, &snapshot.stack, None)
            .preview(value, NESTED_ROWS)?;
        let peek = Peek {
            value: value.clone(),
            layout: Arc::new(Nested::measure(&table, look, window)),
            table: Arc::new(table),
            measured_in,
        };
        self.peek = Some(peek.clone());
        Some(peek)
    }

    /// The cell path to a cell's value from the value the Entry made, such
    /// as `[3].files`, or from this table's own value when it has no title.
    ///
    /// # Arguments
    ///
    /// * `row` - The data row.
    /// * `column` - The data column, not counting the index.
    fn cell_path(&self, row: usize, column: usize) -> SharedString {
        let step = self.table.cell_step(row, column);
        match &self.title {
            Some(parent) => format!("{parent}{step}").into(),
            None => step.into(),
        }
    }

    /// Offers refinements on right click, for a table that is the result of
    /// a pipeline.
    pub fn set_refinable(&mut self, cx: &mut Context<Self>) {
        self.refinable = true;
        cx.notify();
    }

    /// Opens the Cell Inspector on a cell, or closes it when it shows that
    /// cell already.
    ///
    /// # Arguments
    ///
    /// * `row` - A data row.
    /// * `column` - A display column, counting the index.
    /// * `window` - For the inspector's edit box.
    /// * `cx` - The table's context.
    fn inspect(&mut self, row: usize, column: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .inspector
            .take()
            .is_some_and(|(cell, _)| cell == (row, column))
        {
            cx.notify();
            return;
        }
        let (path, value) = self.value_at(row, column).unzip();
        let opened = Opened {
            path,
            value,
            drawn: self.table.display_text(row, column),
            refinable: self.refinable,
            nested: self
                .table
                .display_cell(row, column)
                .is_some_and(|cell| cell.nested.is_some()),
        };
        let inspector = cx.new(|cx| CellInspector::new(opened, window, cx));
        cx.subscribe(
            &inspector,
            move |this, _, event: &CellEvent, cx| match event {
                CellEvent::Close => {
                    this.inspector = None;
                    cx.notify();
                }
                CellEvent::Refine(refinement) => cx.emit(TableEvent::Refine(refinement.clone())),
                CellEvent::Open => this.open_nested(row, column, cx),
            },
        )
        .detach();
        self.inspector = Some(((row, column), inspector));
        cx.notify();
    }

    /// Whether the table draws a result's list, which a Value Checklist or
    /// the Pivot Builder can refine.
    fn listed(&self) -> bool {
        self.refinable
            && self.table.kind == TableKind::List
            && matches!(self.value.as_deref(), Some(Value::List { .. }))
    }

    /// Whether a column can open a Value Checklist: a column of a result's
    /// list, not the index.
    fn checkable(&self, column: usize) -> bool {
        self.listed() && column >= usize::from(self.table.index)
    }

    /// Whether the rows are records, with columns to group by.
    pub(crate) fn pivotable(&self) -> bool {
        self.listed()
            && self
                .table
                .columns
                .iter()
                .any(|column| !column.name.is_empty())
    }

    /// A display column's name, or `None` for the index or the column of a
    /// list of plain values.
    fn column_name(&self, column: usize) -> Option<String> {
        column
            .checked_sub(usize::from(self.table.index))
            .and_then(|column| self.table.columns.get(column))
            .map(|column| column.name.to_string())
            .filter(|name| !name.is_empty())
    }

    /// The display column whose Value Checklist is open.
    fn checklist_column(&self) -> Option<usize> {
        self.checklist.as_ref().map(|(column, _)| *column)
    }

    /// Opens the Value Checklist of a display column under its funnel, in
    /// place of any other column's, with the search field focused.
    fn open_checklist(&mut self, column: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.checklist = None;
        cx.notify();
        if !self.checkable(column) {
            return;
        }
        let Some(value) = self.value.clone() else {
            return;
        };
        let name = self.column_name(column);
        let first_rows = self.partial_frame().then_some(self.table.rows.len());
        let view = cx.new(|cx| {
            let view = ChecklistView::new(value, name, window, cx);
            match first_rows {
                Some(rows) => view.of_first(rows),
                None => view,
            }
        });
        cx.subscribe(&view, |this, _, event: &ChecklistEvent, cx| {
            this.close_checklist(cx);
            if let ChecklistEvent::Refine(refinement) = event {
                cx.emit(TableEvent::Refine(refinement.clone()));
            }
        })
        .detach();
        view.read(cx).search_focus(cx).focus(window, cx);
        self.checklist = Some((column, view));
    }

    fn close_checklist(&mut self, cx: &mut Context<Self>) {
        self.checklist = None;
        cx.notify();
    }

    /// Opens the Pivot Builder, grouping by `first` from the start; with no
    /// column to start from, closes it when it is open already.
    fn toggle_pivot(&mut self, first: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.pivot.is_some();
        self.pivot = None;
        cx.notify();
        if (open && first.is_none()) || !self.pivotable() {
            return;
        }
        let Some(value) = self.value.clone() else {
            return;
        };
        let polars = self.frame().is_some();
        let view = cx.new(|cx| PivotView::new(value, first, polars, window, cx));
        cx.subscribe(&view, |this, _, event: &PivotEvent, cx| match event {
            PivotEvent::Close => this.close_pivot(cx),
            PivotEvent::Refine(refinement) => cx.emit(TableEvent::Refine(refinement.clone())),
        })
        .detach();
        self.pivot = Some(view);
    }

    fn close_pivot(&mut self, cx: &mut Context<Self>) {
        self.pivot = None;
        cx.notify();
    }

    /// Whether a result's list has a column of nothing but text, for the
    /// String Builder to work on.
    fn has_text(&self) -> bool {
        if !self.listed() || self.snapshot.is_none() {
            return false;
        }
        let rows = self.table.rows.len();
        if let Some((counted, found)) = self.has_text_at.get()
            && counted == rows
        {
            return found;
        }
        let width = self.table.rows.first().map_or(0, |row| row.cells.len());
        let found = (0..width).any(|data| self.all_text(data));
        self.has_text_at.set(Some((rows, found)));
        found
    }

    /// Whether every cell of a display column of a result's list is text,
    /// as the String Builder needs to offer it.
    fn column_has_text(&self, column: usize) -> bool {
        self.checkable(column)
            && self.snapshot.is_some()
            && self.all_text(column - usize::from(self.table.index))
    }

    /// Whether every row has text in data column `data`, so each `str`
    /// command can work on it.
    fn all_text(&self, data: usize) -> bool {
        self.table.rows.iter().all(|row| {
            row.cells
                .get(data)
                .is_some_and(|cell| cell.kind == ValueKind::String)
        })
    }

    /// Opens the String Builder on `first`; with no column to start on,
    /// closes it when it is open already.
    fn toggle_strings(
        &mut self,
        first: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = self.strings.is_some();
        self.strings = None;
        cx.notify();
        if (open && first.is_none()) || !self.has_text() {
            return;
        }
        let (Some(value), Some(snapshot)) = (self.value.clone(), self.snapshot.clone()) else {
            return;
        };
        let view = cx.new(|cx| StringsView::new(value, snapshot, first, window, cx));
        cx.subscribe(&view, |this, _, event: &StringsEvent, cx| match event {
            StringsEvent::Close => {
                this.strings = None;
                cx.notify();
            }
            StringsEvent::Refine(refinement) => cx.emit(TableEvent::Refine(refinement.clone())),
        })
        .detach();
        self.strings = Some(view);
    }

    /// A cell's value as text to copy: a string as itself, anything else as
    /// NUON, or the cell as drawn when the table keeps no value.
    fn cell_text(&self, row: usize, column: usize) -> String {
        self.value_at(row, column)
            .map(|(_, value)| cell::copy_text(value))
            .unwrap_or_else(|| self.table.display_text(row, column).to_string())
    }

    /// Whether the menus offer `refinement`: on a polars frame's rows, only
    /// when polars has commands for it.
    fn offers(&self, refinement: &Refinement) -> bool {
        match (self.frame(), &self.snapshot) {
            (None, _) => true,
            (Some(frame), Some(snapshot)) => matches!(
                crate::polars::code(refinement, frame, &snapshot.engine_state),
                Ok(Some(_))
            ),
            (Some(_), None) => false,
        }
    }

    /// What the menu at the last right click offers, in groups.
    fn refinements(&self) -> Vec<Vec<Refinement>> {
        let Some(target) = self.menu_target else {
            return Vec::new();
        };
        match (self.table.kind, target) {
            (TableKind::List, MenuTarget::Header(column)) => self
                .column_name(column)
                .map(|name| vec![refine::for_column(&name)])
                .unwrap_or_default(),
            (TableKind::List, MenuTarget::Cell(row, column)) => {
                if column < usize::from(self.table.index) {
                    return Vec::new();
                }
                let name = self.column_name(column);
                let shown = self.table.display_text(row, column);
                let rows = self
                    .value_at(row, column)
                    .map(|(_, value)| refine::for_cell(name.as_deref(), value, shown))
                    .unwrap_or_default();
                let columns = name
                    .map(|name| refine::for_column(&name))
                    .unwrap_or_default();
                vec![rows, columns]
            }
            (TableKind::Record, MenuTarget::Cell(row, _)) => match self.value.as_deref() {
                Some(Value::Record { val, .. }) => val
                    .iter()
                    .nth(row)
                    .map(|(field, _)| vec![refine::for_field(field)])
                    .unwrap_or_default(),
                _ => Vec::new(),
            },
            (TableKind::Record, MenuTarget::Header(_)) => Vec::new(),
        }
    }

    /// What the column, or record field, at the last right click can be
    /// made into, for its Convert submenu: a column of a result's list,
    /// from its header or a cell, or a field of a result's record.
    fn conversions(&self) -> Option<Conversions> {
        let target = self.menu_target?;
        let (column, kinds, every, reads_as) = match (self.table.kind, target) {
            (TableKind::List, MenuTarget::Header(column) | MenuTarget::Cell(_, column))
                if self.checkable(column) =>
            {
                let kinds = self
                    .table
                    .kind_counts(column - usize::from(self.table.index));
                // Records' columns can all be detected at once; a list of
                // plain values has just the one.
                let has_text = |column: usize| {
                    self.table
                        .kind_counts(column)
                        .iter()
                        .any(|(kind, _)| *kind == ValueKind::String)
                };
                let every = (self.pivotable() && (0..self.table.columns.len()).any(has_text))
                    .then_some(Refinement::DetectAll);
                let reads_as = self.column_reads_as(column - usize::from(self.table.index));
                (self.column_name(column), kinds, every, reads_as)
            }
            (TableKind::Record, MenuTarget::Cell(row, _)) => match self.value.as_deref() {
                Some(Value::Record { val, .. }) => {
                    let (field, value) = val.iter().nth(row)?;
                    // As `kind_counts` does, an empty value counts as no
                    // kind.
                    let kinds: Vec<(ValueKind, usize)> = Some((ValueKind::of(value), 1))
                        .filter(|(kind, _)| *kind != ValueKind::Nothing)
                        .into_iter()
                        .collect();
                    (Some(field.clone()), kinds, None, None)
                }
                _ => return None,
            },
            (TableKind::List, MenuTarget::Header(_) | MenuTarget::Cell(..))
            | (TableKind::Record, MenuTarget::Header(_)) => return None,
        };
        let to: Vec<Conversion> = refine::conversions(&kinds)
            .into_iter()
            .filter(|&to| {
                self.offers(&Refinement::Convert {
                    column: column.clone(),
                    to,
                })
            })
            .collect();
        let every = every.filter(|every| self.offers(every));
        if to.is_empty() && every.is_none() {
            return None;
        }
        Some(Conversions {
            title: format!("Convert {} to", column.as_deref().unwrap_or("values")),
            column,
            to,
            every,
            reads_as,
        })
    }

    /// What clicking a menu item asks of the pipeline: `refinement`.
    fn refine_on_click(
        this: &gpui::WeakEntity<Self>,
        refinement: Refinement,
    ) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static {
        let this = this.clone();
        move |_, _, cx| {
            let refinement = refinement.clone();
            let _ = this.update(cx, |_, cx| cx.emit(TableEvent::Refine(refinement)));
        }
    }

    /// Adds the Convert submenu, and Detect every column's type, to a
    /// right-click menu.
    fn add_conversions(
        this: &gpui::WeakEntity<Self>,
        menu: PopupMenu,
        conversions: Conversions,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let Conversions {
            title,
            column,
            to,
            every,
            reads_as,
        } = conversions;
        let target = this.clone();
        let menu = menu.submenu(title, window, cx, move |submenu, _, _| {
            to.iter().fold(submenu, |submenu, &to| {
                let refinement = Refinement::Convert {
                    column: column.clone(),
                    to,
                };
                let label = match reads_as.filter(|_| to == Conversion::Detected) {
                    Some(reads_as) => format!("{}: {}", to.label(), reads_as.label()),
                    None => to.label().to_string(),
                };
                let item =
                    PopupMenuItem::new(label).on_click(Self::refine_on_click(&target, refinement));
                match to {
                    // A detected type is each value's own, set apart from
                    // the one type the rest make every value.
                    Conversion::Detected => submenu.item(item).separator(),
                    Conversion::String
                    | Conversion::Int
                    | Conversion::Float
                    | Conversion::Bool
                    | Conversion::Datetime
                    | Conversion::Duration
                    | Conversion::Filesize => submenu.item(item),
                }
            })
        });
        match every {
            Some(every) => menu.item(
                PopupMenuItem::new(every.label()).on_click(Self::refine_on_click(this, every)),
            ),
            None => menu,
        }
    }

    /// Fills the right-click menu with what the click landed on offers: a
    /// cell opens or copies, and on a pipeline's result, refines it.
    fn build_menu(
        this: &gpui::WeakEntity<Self>,
        menu: PopupMenu,
        window: &mut Window,
        cx: &mut Context<PopupMenu>,
    ) -> PopupMenu {
        let Some(view) = this.upgrade() else {
            return menu;
        };
        let view = view.read(cx);
        let menu = match view.menu_target {
            Some(MenuTarget::Cell(row, column)) => {
                let (inspect, copy) = (this.clone(), this.clone());
                let menu = menu
                    .item(
                        PopupMenuItem::new("Inspect Cell").on_click(move |_, window, cx| {
                            let _ = inspect
                                .update(cx, |this, cx| this.inspect(row, column, window, cx));
                        }),
                    )
                    .item(
                        PopupMenuItem::new("Copy Cell").on_click(move |_, window, cx| {
                            if let Ok(text) =
                                copy.read_with(cx, |this, _| this.cell_text(row, column))
                            {
                                cell::copy(text, "the cell", window, cx);
                            }
                        }),
                    );
                let menu = match view.traceable && view.listed() {
                    true => {
                        let trace = this.clone();
                        menu.item(PopupMenuItem::new("Trace Row").on_click(move |_, _, cx| {
                            let _ = trace.update(cx, |_, cx| cx.emit(TableEvent::TraceRow(row)));
                        }))
                    }
                    false => menu,
                };
                if view.refinable {
                    menu.separator()
                } else {
                    menu
                }
            }
            Some(MenuTarget::Header(column)) if view.checkable(column) => {
                let name = view.column_name(column);
                // The String Builder writes Nushell's string commands,
                // which polars frames don't take.
                let text =
                    (view.column_has_text(column) && view.frame().is_none()).then(|| name.clone());
                let (checklist, pivot, strings) = (this.clone(), this.clone(), this.clone());
                let menu = menu
                    .item(
                        PopupMenuItem::new("Value Checklist").on_click(move |_, window, cx| {
                            let _ = checklist
                                .update(cx, |this, cx| this.open_checklist(column, window, cx));
                        }),
                    )
                    .item(PopupMenuItem::new("Frequency").on_click({
                        let this = this.clone();
                        let column = name.clone();
                        move |_, _, cx| {
                            let refinement = Refinement::Frequency {
                                column: column.clone(),
                            };
                            let _ =
                                this.update(cx, |_, cx| cx.emit(TableEvent::Refine(refinement)));
                        }
                    }));
                let menu = match name {
                    Some(name) if view.pivotable() => {
                        menu.item(PopupMenuItem::new(format!("Pivot by {name}")).on_click(
                            move |_, window, cx| {
                                let first = Some(name.clone());
                                let _ = pivot
                                    .update(cx, |this, cx| this.toggle_pivot(first, window, cx));
                            },
                        ))
                    }
                    Some(_) | None => menu,
                };
                match text {
                    Some(name) => {
                        let label = match &name {
                            Some(name) => format!("Work on {name}'s text"),
                            None => "Work on the text".to_string(),
                        };
                        menu.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                            // A list of strings has no column to start on,
                            // and opens the builder on the list.
                            let first = name.clone().or_else(|| Some(String::new()));
                            let _ = strings
                                .update(cx, |this, cx| this.toggle_strings(first, window, cx));
                        }))
                    }
                    None => menu,
                }
                .separator()
            }
            Some(MenuTarget::Header(_)) | None => menu,
        };
        if !view.refinable {
            return menu;
        }
        let groups: Vec<Vec<Refinement>> = view
            .refinements()
            .into_iter()
            .map(|group| {
                group
                    .into_iter()
                    .filter(|refinement| view.offers(refinement))
                    .collect::<Vec<_>>()
            })
            .filter(|group| !group.is_empty())
            .collect();
        let conversions = view.conversions();
        if groups.is_empty() && conversions.is_none() {
            return menu.label("Nothing to refine here");
        }
        let menu = groups
            .into_iter()
            .enumerate()
            .fold(menu, |menu, (number, group)| {
                let menu = if number > 0 { menu.separator() } else { menu };
                group.into_iter().fold(menu, |menu, refinement| {
                    menu.item(
                        PopupMenuItem::new(refinement.label())
                            .on_click(Self::refine_on_click(this, refinement)),
                    )
                })
            });
        match conversions {
            Some(conversions) => {
                Self::add_conversions(this, menu.separator(), conversions, window, cx)
            }
            None => menu,
        }
    }

    /// Shows `title` above the table, for a nested value opened from another.
    pub fn with_title(mut self, title: SharedString) -> Self {
        self.title = Some(title);
        self
    }

    /// The block's id.
    pub fn id(&self) -> BlockId {
        self.id
    }

    /// The table as drawn.
    pub fn table(&self) -> &Table {
        &self.table
    }

    /// The polars frame its rows come from, if any.
    pub fn frame(&self) -> Option<&Arc<Frame>> {
        self.table.frame.as_ref()
    }

    /// Whether its rows are the first of a dataframe that holds more.
    fn partial_frame(&self) -> bool {
        self.frame()
            .is_some_and(|frame| frame.partial(self.table.rows.len()))
    }

    /// The value it shows, once known.
    pub fn value(&self) -> Option<&Arc<Value>> {
        self.value.as_ref()
    }

    /// Sets the value, once a stream has finished.
    pub fn set_value(&mut self, value: Arc<Value>) {
        self.value = Some(value);
        // Dropping the task cancels a read of the old value.
        self.reads_as = None;
        self.reading = None;
    }

    /// The selected cells.
    pub fn selection(&self) -> Option<CellRange> {
        self.selection
    }

    /// Clears the cell selection.
    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        if self.selection.take().is_some() {
            self.dragging = false;
            cx.notify();
        }
    }

    /// Adds streamed rows, and the columns when new ones appeared.
    pub fn append(&mut self, columns: Option<Vec<Column>>, rows: Vec<Row>) {
        let new_columns = columns.is_some();
        if let Some(columns) = columns {
            self.table.columns = columns;
        }
        self.variable |= rows.iter().any(Row::is_tall);
        self.has_nested |= has_nested(&rows);
        if !new_columns {
            // Only the new rows can move a column's ends.
            for row in &rows {
                for (extent, cell) in self.bars.iter_mut().zip(&row.cells) {
                    if let Some(number) = profile::bar_number(cell) {
                        *extent = Some(extent.map_or(
                            Extent {
                                low: number,
                                high: number,
                            },
                            |extent| extent.with(number),
                        ));
                    }
                }
            }
        }
        self.table.rows.extend(rows);
        if new_columns {
            self.bars = bar_extents(&self.table);
        }
    }

    /// Grows the block to the viewport, or shrinks it back.
    pub fn toggle_expanded(&mut self, cx: &mut Context<Self>) {
        self.expanded = !self.expanded;
        cx.notify();
    }

    /// How many rows are drawn, counting the "more rows" gap.
    fn display_rows(&self) -> usize {
        match self.abbreviation() {
            Some(keep) => keep * 2 + 1,
            None => self.table.rows.len(),
        }
    }

    /// When rows are abbreviated, how many are kept at each end.
    fn abbreviation(&self) -> Option<usize> {
        self.abbreviated
            .filter(|keep| self.table.rows.len() > keep * 2 + 1)
    }

    /// The data row a drawn row shows, or `None` for the gap.
    fn data_row(&self, display: usize) -> Option<usize> {
        match self.abbreviation() {
            None => Some(display),
            Some(keep) if display < keep => Some(display),
            Some(keep) if display == keep => None,
            Some(keep) => Some(self.table.rows.len() + display - (keep * 2 + 1)),
        }
    }

    /// Measures column widths for rows not measured yet, in the table's
    /// font, and the heights of tall rows.
    fn measure(&mut self, look: &Look, window: &mut Window) {
        let key = (look.table_style, look.font_size);
        if self.measured_in != Some(key) {
            self.measured_in = Some(key);
            self.measured_rows = 0;
            self.widths.clear();
            self.nested.clear();
            self.heights.clear();
            self.body_for = None;
            if let Some(rows) = &self.rows_list {
                rows.remeasure();
            }
        }
        self.measure_heights(look);
        let columns = self.table.column_count();
        if self.widths.len() < columns {
            self.widths.resize(columns, Pixels::ZERO);
            // A new column may sit left of measured ones; measure again.
            self.measured_rows = 0;
            for (column, header) in self.table.header_texts().into_iter().enumerate() {
                let width = text_width(header, look, window, true);
                self.widths[column] = self.widths[column].max(width);
            }
        }
        let end = self.table.rows.len().min(MEASURED_ROWS);
        self.measure_rows(self.measured_rows..end, look, window);
        self.measured_rows = self.measured_rows.max(end);
    }

    /// Widens the columns to fit `rows`, measuring the tables inside their
    /// cells once. Returns whether a column grew.
    fn measure_rows(&mut self, rows: Range<usize>, look: &Look, window: &mut Window) -> bool {
        let mut grew = false;
        for row in rows {
            for column in 0..self.table.column_count() {
                let width = match self.table.expanded(row, column) {
                    Some(inner) => self
                        .nested
                        .entry((row, column))
                        .or_insert_with(|| Nested::measure(inner, look, window))
                        .width(),
                    None => text_width(self.table.display_text(row, column), look, window, false),
                };
                if width > self.widths[column] {
                    self.widths[column] = width;
                    grew = true;
                }
            }
        }
        grew
    }

    /// Works out the heights of rows added since the last call, and keeps
    /// the list of rows of differing heights in step.
    fn measure_heights(&mut self, look: &Look) {
        let line = row_height(look);
        if self.variable && self.heights.len() < self.table.rows.len() {
            let added = row_heights(&self.table.rows[self.heights.len()..], look);
            self.heights.extend(added);
        }
        let display_rows = self.display_rows();
        let counts = (self.table.rows.len(), display_rows);
        if self.body_for == Some(counts) {
            return;
        }
        self.body_for = Some(counts);
        self.body_height = if self.variable {
            (0..display_rows)
                .map(|display| self.data_row(display).map_or(line, |row| self.heights[row]))
                .sum()
        } else {
            line * display_rows as f32
        };
        if !self.variable {
            return;
        }
        match &self.rows_list {
            Some(rows) if rows.item_count() == display_rows && self.abbreviation().is_none() => {}
            // Streamed rows join the end, so the scroll position holds.
            Some(rows) if rows.item_count() < display_rows && self.abbreviation().is_none() => {
                let listed = rows.item_count();
                rows.splice(listed..listed, display_rows - listed);
            }
            // Abbreviated rows change places as rows stream in, so the list
            // forgets every height it measured.
            Some(rows) => rows.reset(display_rows),
            None => {
                self.rows_list = Some(ListState::new(display_rows, ListAlignment::Top, px(400.)));
            }
        }
    }

    fn start_selection(
        &mut self,
        cell: (usize, usize),
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        TextSelection::clear(window, cx);
        let anchor = self.anchor.filter(|_| extend).unwrap_or(cell);
        self.anchor = Some(anchor);
        self.selection = Some(CellRange::spanning(anchor, cell));
        self.dragging = true;
        cx.emit(TableEvent::Selected);
        cx.notify();
    }

    fn drag_to(&mut self, cell: (usize, usize), cx: &mut Context<Self>) {
        let Some(anchor) = self.anchor.filter(|_| self.dragging) else {
            return;
        };
        let range = CellRange::spanning(anchor, cell);
        if self.selection != Some(range) {
            self.selection = Some(range);
            cx.notify();
        }
    }

    fn select_column(
        &mut self,
        column: usize,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(bottom) = self.table.rows.len().checked_sub(1) else {
            return;
        };
        TextSelection::clear(window, cx);
        let (left, right) = self
            .selection
            .filter(|_| extend)
            .map_or((column, column), |range| {
                (range.left.min(column), range.right.max(column))
            });
        self.anchor = Some((0, column));
        self.selection = Some(CellRange::spanning((0, left), (bottom, right)));
        cx.emit(TableEvent::Selected);
        cx.notify();
    }

    fn open_nested(&self, row: usize, column: usize, cx: &mut Context<Self>) {
        let data_column = column - usize::from(self.table.index);
        let Some(cell) = self
            .table
            .rows
            .get(row)
            .and_then(|r| r.cells.get(data_column))
        else {
            return;
        };
        let Some(value) = cell.nested.clone() else {
            return;
        };
        cx.emit(TableEvent::Open {
            title: self.cell_path(row, data_column),
            value,
        });
    }

    /// Draws the rows in `range` of drawn rows, first measuring any of them
    /// past the rows measured so far.
    fn render_rows(
        &mut self,
        range: Range<usize>,
        look: &Look,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let unmeasured: Vec<usize> = range
            .clone()
            .filter_map(|display| self.data_row(display))
            .filter(|row| *row >= self.measured_rows)
            .collect();
        let mut grew = false;
        for row in unmeasured {
            grew |= self.measure_rows(row..row + 1, look, window);
            // Scrolling down in order extends the rows measured for good.
            if row == self.measured_rows {
                self.measured_rows += 1;
            }
        }
        if grew {
            // The header and rows drawn before now are narrower.
            cx.notify();
        }
        range
            .map(|display| match self.data_row(display) {
                Some(row) => self.render_row(row, display, look, cx),
                None => {
                    let hidden = self.table.rows.len() - self.display_rows() + 1;
                    div()
                        .h(row_height(look))
                        .flex()
                        .items_center()
                        .px(px(CELL_PADDING))
                        .text_color(look.palette.faint)
                        .child(format!("... {hidden} more rows"))
                        .into_any_element()
                }
            })
            .collect()
    }

    fn render_row(
        &self,
        row: usize,
        display: usize,
        look: &Look,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = &look.palette;
        let rule = look.table_lines;
        let lines = look.table_style == TableStyle::Lines;
        let zebra = !lines && display % 2 == 1;
        let height = match self.variable {
            true => self.heights[row],
            false => row_height(look),
        };
        let inspected = self.inspector.as_ref().map(|(cell, _)| *cell);
        let cells = (0..self.table.column_count()).map(|column| {
            let selected = self
                .selection
                .is_some_and(|range| range.contains(row, column));
            let data_column = column.checked_sub(usize::from(self.table.index));
            let data = self.table.display_cell(row, column);
            let nested = data.is_some_and(|cell| cell.nested.is_some());
            let width = self.widths.get(column).copied().unwrap_or_default();
            // A nested value shows itself on hover, as do those nested in it
            // when it is drawn inside the cell.
            let peekable =
                data_column.filter(|_| nested && !self.picture && self.snapshot.is_some());
            let content = match (
                self.table.expanded(row, column),
                self.nested.get(&(row, column)),
            ) {
                (Some(inner), Some(layout)) => {
                    let peek = peekable.map(|data_column| PeekFrom {
                        view: cx.entity().downgrade(),
                        path: self.cell_path(row, data_column),
                    });
                    div()
                        .pt(px(NESTED_INSET))
                        .child(render_nested(inner, layout, look, peek.as_ref()))
                        .into_any_element()
                }
                _ => {
                    let text = cell_text(&self.table, row, column, look)
                        .when(nested, |this| this.hover(|this| this.underline()));
                    match (peekable, data.and_then(|cell| cell.nested.clone())) {
                        (Some(data_column), Some(value)) => peek_card(
                            cx.entity().downgrade(),
                            value,
                            PeekPath::Cell(row, data_column),
                            Some(peek_hint(self.explorer.is_some(), look.nested_double_click)),
                            text,
                        ),
                        _ => text.into_any_element(),
                    }
                }
            };
            let bar = data_column
                .filter(|_| look.data_bars)
                .and_then(|data_column| {
                    let extent = (*self.bars.get(data_column)?)?;
                    Some(extent.bar(profile::bar_number(data?)?))
                });
            cell_frame(&self.table, row, column, width, look)
                .id(column)
                .when_some(bar, |this, reach| {
                    this.relative().child(
                        div()
                            .absolute()
                            .left_0()
                            .top(px(4.))
                            .bottom(px(4.))
                            .w(relative(reach))
                            .rounded(px(2.))
                            .bg(palette.accent.opacity(0.2)),
                    )
                })
                .when(lines && rule.vertical && column > 0, |this| {
                    this.border_l(px(rule.weight)).border_color(palette.border)
                })
                .when_some(
                    data_column
                        .and_then(|data_column| self.marks.get(&(row, data_column)))
                        .filter(|_| !selected),
                    |this, mark| {
                        this.bg(match mark {
                            Mark::Changed => palette.changed,
                            Mark::Added => palette.added,
                            Mark::Removed => palette.removed,
                        })
                    },
                )
                .when(selected, |this| this.bg(palette.accent_soft))
                .when(inspected == Some((row, column)), |this| {
                    // An overlay, so the outline moves no text.
                    this.relative().child(
                        div()
                            .absolute()
                            .inset_0()
                            .border_1()
                            .border_color(palette.accent),
                    )
                })
                .when(nested, |this| this.cursor_pointer())
                .child(content)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let explorer = this.explorer.is_some();
                        let double_click = cx.global::<Look>().nested_double_click;
                        let secondary = event.modifiers.secondary(cx);
                        let clicks = event.click_count;
                        match Press::of(clicks, secondary, nested, explorer, double_click) {
                            Press::Open => this.open_nested(row, column, cx),
                            Press::Inspect => this.inspect(row, column, window, cx),
                            Press::Select => this.start_selection(
                                (row, column),
                                event.modifiers.shift,
                                window,
                                cx,
                            ),
                        }
                    }),
                )
                .on_mouse_move(
                    cx.listener(move |this, event: &MouseMoveEvent, _window, cx| {
                        if event.pressed_button == Some(MouseButton::Left) {
                            this.drag_to((row, column), cx);
                        }
                        let pointed = (event.modifiers.alt
                            && event.pressed_button.is_none()
                            && cx.global::<Look>().cell_origin)
                            .then_some((row, column));
                        this.point_at(pointed, cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, _, _, _| {
                        this.menu_target = Some(MenuTarget::Cell(row, column));
                    }),
                )
                .into_any_element()
        });
        div()
            .id(("row", row))
            .h(height)
            .flex()
            .flex_row()
            .when(zebra, |this| this.bg(palette.zebra))
            .when(lines && rule.rows && display > 0, |this| {
                this.border_t(px(rule.weight)).border_color(palette.border)
            })
            .children(cells)
            .into_any_element()
    }

    /// A header's funnel, which drops its column's Value Checklist down under
    /// it. With funnels turned off, only the open checklist's column has one,
    /// for the checklist to hang from.
    fn funnel(&self, column: usize, look: &Look, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.checklist.as_ref().filter(|(at, _)| *at == column);
        if !look.column_funnels && open.is_none() {
            return None;
        }
        let this = cx.entity().downgrade();
        let checklist = open.map(|(_, view)| view.clone());
        let focus = checklist
            .as_ref()
            .map(|view| view.read(cx).search_focus(cx));
        let trigger = icon_button(("funnel", column), IconName::Funnel)
            .text_color(match open {
                Some(_) => look.palette.accent,
                None => look.palette.muted,
            })
            .tooltip("Filter by value");
        Some(
            Popover::new(("checklist", column))
                .anchor(Anchor::TopLeft)
                .open(checklist.is_some())
                .on_open_change(move |open, window, cx| {
                    let _ = this.update(cx, |this, cx| match open {
                        true => this.open_checklist(column, window, cx),
                        // A click on another column's funnel may have opened
                        // that one first.
                        false if this.checklist_column() == Some(column) => {
                            this.close_checklist(cx);
                        }
                        false => {}
                    });
                })
                .when_some(focus, |this, focus| this.track_focus(&focus))
                .trigger(trigger)
                .content(move |_, _, _| match &checklist {
                    Some(view) => view.clone().into_any_element(),
                    None => div().into_any_element(),
                })
                .into_any_element(),
        )
    }

    fn render_header(&self, look: &Look, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = &look.palette;
        let this = cx.entity().downgrade();
        let profiled = self.table.kind == TableKind::List;
        let index = usize::from(self.table.index);
        let rule = look.table_lines;
        let lines = look.table_style == TableStyle::Lines;
        let checklist = self.checklist_column();
        let headers = self.table.header_texts();
        div()
            .h(row_height(look))
            .flex()
            .flex_row()
            .when(!lines, |this| this.bg(palette.band))
            .when(lines && rule.header, |this| {
                this.border_b(px(rule.weight)).border_color(palette.border)
            })
            .text_color(palette.muted)
            .font_weight(FontWeight::SEMIBOLD)
            .children(headers.into_iter().enumerate().map(|(column, text)| {
                let text = SharedString::from(text.to_string());
                let width =
                    self.widths.get(column).copied().unwrap_or_default() + px(CELL_PADDING * 2.);
                let align = self.table.display_align(column);
                div()
                    .id(("header", column))
                    .h_full()
                    .w(width)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .px(px(CELL_PADDING))
                    .when(align == Align::Right, |this| this.justify_end())
                    .when(lines && rule.vertical && column > 0, |this| {
                        this.border_l(px(rule.weight)).border_color(palette.border)
                    })
                    .cursor_pointer()
                    // A column of text that reads as one type gets a dot,
                    // and its profile card offers the conversion.
                    .when(
                        column
                            .checked_sub(index)
                            .and_then(|data| self.column_reads_as(data))
                            .is_some(),
                        |this| {
                            this.relative().child(
                                div()
                                    .absolute()
                                    .top(px(4.))
                                    .right(px(2.))
                                    .size(px(5.))
                                    .rounded_full()
                                    .bg(palette.accent),
                            )
                        },
                    )
                    .when_some(
                        self.checkable(column)
                            .then(|| self.funnel(column, look, cx))
                            .flatten(),
                        |this, funnel| {
                            let group: SharedString = format!("header-{column}").into();
                            this.relative().group(group.clone()).child(
                                div()
                                    .absolute()
                                    .right_0()
                                    .top_0()
                                    .bottom_0()
                                    .flex()
                                    .items_center()
                                    .bg(palette.band)
                                    .when(checklist != Some(column), |this| {
                                        this.invisible().group_hover(group, |this| this.visible())
                                    })
                                    .child(funnel),
                            )
                        },
                    )
                    .child({
                        let label = div().whitespace_nowrap().child(text.clone());
                        // The profile card would cover the column's open checklist.
                        let profiled = profiled && checklist != Some(column);
                        match column.checked_sub(index).filter(|_| profiled) {
                            Some(data_column) => {
                                let this = this.clone();
                                HoverCard::new(("profile", column))
                                    .trigger(label)
                                    .content(move |_, _, cx| {
                                        profile_card(&this, data_column, &text, cx)
                                    })
                                    .into_any_element()
                            }
                            None => label.into_any_element(),
                        }
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.select_column(column, event.modifiers.shift, window, cx);
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, _, _| {
                            this.menu_target = Some(MenuTarget::Header(column));
                        }),
                    )
            }))
    }

    fn summary(&self) -> String {
        let rows = self.table.rows.len();
        let count = |count: usize, one: &str, many: &str| {
            format!("{count} {}", if count == 1 { one } else { many })
        };
        match self.frame() {
            Some(frame) if frame.kind == FrameKind::Lazyframe => {
                return format!(
                    "lazyframe \u{00b7} {}",
                    count(frame.dtypes.len(), "column", "columns")
                );
            }
            Some(frame) => {
                let all = frame.rows.unwrap_or(rows);
                let shown = match all > rows {
                    true => format!(" \u{00b7} first {rows} shown"),
                    false => String::new(),
                };
                return format!(
                    "dataframe \u{00b7} {} \u{00b7} {}{shown}",
                    count(all, "row", "rows"),
                    count(self.table.columns.len(), "column", "columns")
                );
            }
            None => {}
        }
        match self.table.kind {
            TableKind::List => format!(
                "{rows} {} \u{00b7} {} {}",
                if rows == 1 { "row" } else { "rows" },
                self.table.columns.len(),
                if self.table.columns.len() == 1 {
                    "column"
                } else {
                    "columns"
                },
            ),
            TableKind::Record => format!(
                "record \u{00b7} {rows} {}",
                if rows == 1 { "field" } else { "fields" }
            ),
        }
    }
}

/// Whether a cell of `rows` holds a nested list or record.
fn has_nested(rows: &[Row]) -> bool {
    rows.iter()
        .flat_map(|row| &row.cells)
        .any(|cell| cell.nested.is_some())
}

/// Nested values as tables to draw inside their cells, cut to
/// [`NESTED_ROWS`], with one formatter for them all.
fn previews(snapshot: &Snapshot, wanted: Vec<Wanted>) -> Vec<(Wanted, Table)> {
    let formatter = Formatter::new(&snapshot.engine_state, &snapshot.stack, None);
    wanted
        .into_iter()
        .filter_map(|wanted| {
            let table = formatter.preview(&wanted.2, NESTED_ROWS)?;
            Some((wanted, table))
        })
        .collect()
}

/// A nested value's summary, which shows the value itself on hover.
///
/// # Arguments
///
/// * `view` - The table, which formats the value and keeps it while the
///   card is open.
/// * `value` - The nested value.
/// * `path` - Where it sits, such as `[2].items`, which heads the card.
/// * `hint` - What a click on it does, for the card to say, if anything.
/// * `trigger` - The summary.
fn peek_card(
    view: WeakEntity<TableView>,
    value: Arc<Value>,
    path: PeekPath,
    hint: Option<&'static str>,
    trigger: Div,
) -> AnyElement {
    HoverCard::new("peek")
        .trigger(trigger)
        .content(move |_, window, cx| {
            let look = cx.global::<Look>().clone();
            let Some(view) = view.upgrade() else {
                return div().into_any_element();
            };
            let (peek, path) = view.update(cx, |view, _| {
                let path = match &path {
                    PeekPath::Cell(row, column) => view.cell_path(*row, *column),
                    PeekPath::Written(path) => path.clone(),
                };
                (view.peek(&value, &look, window), path)
            });
            let margin = px(PEEK_MARGIN * 2.);
            let room = window.viewport_size().map(|side| side - margin);
            match peek {
                Some(peek) => render_peek(&path, &peek, hint, room, &look),
                None => div().into_any_element(),
            }
        })
        .into_any_element()
}

/// A peek's card, no larger than `room`: where the value sits, the value,
/// and what a click on it does.
fn render_peek(
    path: &SharedString,
    peek: &Peek,
    hint: Option<&'static str>,
    room: Size<Pixels>,
    look: &Look,
) -> AnyElement {
    let palette = &look.palette;
    div()
        .flex()
        .flex_col()
        .gap_1()
        .max_w(room.width)
        .max_h(room.height)
        .overflow_hidden()
        .child(
            div()
                .mono_text(look)
                .text_size(look.font_size * 0.85)
                .text_color(palette.muted)
                .child(path.clone()),
        )
        .child(
            div()
                .font(look.table_font())
                .text_size(look.font_size)
                .line_height(look.line_height())
                .text_color(palette.ink)
                .child(render_nested(&peek.table, &peek.layout, look, None)),
        )
        .when_some(hint, |this, hint| {
            this.child(
                div()
                    .text_size(look.font_size * 0.8)
                    .text_color(palette.faint)
                    .child(hint),
            )
        })
        .into_any_element()
}

/// What a peek card says a click on its nested value does.
///
/// # Arguments
///
/// * `explorer` - Whether the table is an Explorer's, which opens the value
///   in its place at one click.
/// * `double_click` - What the settings make a double-click on it do.
fn peek_hint(explorer: bool, double_click: NestedDoubleClick) -> &'static str {
    match (explorer, double_click) {
        (true, _) => "Click to open it",
        (false, NestedDoubleClick::Inspect) => "Double-click to inspect it",
        (false, NestedDoubleClick::Open) => "Double-click to open it as its own Block",
    }
}

/// What a left press on a table cell does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
    /// Opens the cell's nested value: as its own Block, or in an Explorer,
    /// in the table's place.
    Open,
    /// Opens the Cell Inspector on the cell, or closes it there.
    Inspect,
    /// Starts a selection, or extends it with shift.
    Select,
}

impl Press {
    /// What a press does on a cell.
    ///
    /// # Arguments
    ///
    /// * `clicks` - How many clicks it makes in a row.
    /// * `secondary` - Whether cmd is held, or ctrl off macOS, which opens a
    ///   nested value whatever `double_click` is.
    /// * `nested` - Whether the cell holds a list or record.
    /// * `explorer` - Whether the table is an Explorer's, which opens a nested
    ///   value at one click.
    /// * `double_click` - What the settings make a double-click on a nested
    ///   value do.
    fn of(
        clicks: usize,
        secondary: bool,
        nested: bool,
        explorer: bool,
        double_click: NestedDoubleClick,
    ) -> Self {
        let double = clicks == 2;
        let opens = explorer || secondary || (double && double_click == NestedDoubleClick::Open);
        match (nested && opens, double && !explorer) {
            (true, _) => Self::Open,
            (false, true) => Self::Inspect,
            (false, false) => Self::Select,
        }
    }
}

/// Where each data column's data bars start and end; records get none.
fn bar_extents(table: &Table) -> Vec<Option<Extent>> {
    match table.kind {
        TableKind::List => (0..table.columns.len())
            .map(|column| profile::bar_extent(table, column))
            .collect(),
        TableKind::Record => Vec::new(),
    }
}

/// The card a header shows on hover: what its column holds.
fn profile_card(
    table: &WeakEntity<TableView>,
    column: usize,
    name: &SharedString,
    cx: &mut gpui::App,
) -> AnyElement {
    let Some((profile, reads_as, column_name, partial, dtype)) = table.upgrade().map(|table| {
        table.update(cx, |table, _| {
            let index = usize::from(table.table.index);
            let column_name = table.column_name(column + index);
            let dtype = table.frame().and_then(|frame| {
                let dtype = frame.dtype(column_name.as_deref()?)?;
                Some(format!("polars type {dtype}"))
            });
            (
                table.profile(column),
                table.column_reads_as(column),
                column_name,
                table.partial_frame(),
                dtype,
            )
        })
    }) else {
        return div().into_any_element();
    };
    let look = cx.global::<Look>();
    let palette = &look.palette;
    let tallest = profile.bins.iter().copied().max().unwrap_or(0).max(1);
    // A dataframe's profile counts only the rows its Block shows.
    let rows = match (partial, profile.rows == 1) {
        (true, _) => format!("first {} rows", profile.rows),
        (false, true) => "1 row".to_string(),
        (false, false) => format!("{} rows", profile.rows),
    };
    let counts = format!(
        "{rows} \u{00b7} {} distinct \u{00b7} {} empty",
        profile.unique, profile.empty,
    );
    div()
        .w(px(240.))
        .flex()
        .flex_col()
        .gap_1()
        .text_size(look.font_size * 0.85)
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.ink)
                .child(name.clone()),
        )
        .child(div().text_color(palette.muted).child(counts))
        .child(div().text_color(palette.muted).child(profile.kinds_line()))
        .children(dtype.map(|dtype| div().text_color(palette.muted).child(dtype)))
        .children(
            profile
                .extremes
                .clone()
                .map(|line| div().text_color(palette.ink).child(line)),
        )
        .children(reads_as.map(|reads_as| {
            let table = table.clone();
            let refinement = Refinement::Convert {
                column: column_name,
                to: Conversion::Detected,
            };
            div()
                .mt_1()
                .flex()
                .flex_col()
                .items_start()
                .gap_1()
                .child(
                    div()
                        .text_color(palette.ink)
                        .child(format!("Every value reads as {}", reads_as.label())),
                )
                .child(
                    Button::new("convert-read-type")
                        .xsmall()
                        .primary()
                        .label(format!("Convert to {}", reads_as.label()))
                        .on_click(move |_, _, cx| {
                            let refinement = refinement.clone();
                            let _ =
                                table.update(cx, |_, cx| cx.emit(TableEvent::Refine(refinement)));
                        }),
                )
        }))
        .when(!profile.bins.is_empty(), |this| {
            this.child(
                div()
                    .mt_1()
                    .h(px(36.))
                    .flex()
                    .items_end()
                    .gap(px(2.))
                    .children(profile.bins.iter().map(|&count| {
                        // `as f32` is exact for any count a table holds.
                        let reach = count as f32 / tallest as f32;
                        div()
                            .flex_1()
                            .h(relative(reach.max(0.04)))
                            .rounded_t(px(2.))
                            .bg(if count == 0 {
                                palette.border
                            } else {
                                palette.accent
                            })
                    })),
            )
        })
        .into_any_element()
}

/// The height of a one-line row in the table's style.
fn row_height(look: &Look) -> Pixels {
    text_height(look, 1)
}

/// The height of a cell of `lines` lines of text in the table's style.
fn text_height(look: &Look, lines: usize) -> Pixels {
    let pad = match look.table_style {
        TableStyle::Card | TableStyle::CardMono => 10.,
        TableStyle::Lines => 4.,
    };
    look.line_height() * lines as f32 + px(pad)
}

/// The sizes of a table drawn inside a cell, and of the tables inside its
/// own cells, measured once.
#[derive(Debug, Default)]
struct Nested {
    /// Content widths of the display columns, index first.
    widths: Vec<Pixels>,
    /// Each row's height.
    heights: Vec<Pixels>,
    /// The tables inside its cells, by row and display column.
    cells: HashMap<(usize, usize), Nested>,
    /// The width of its "N more" line, when it was cut short.
    more: Pixels,
}

impl Nested {
    /// Measures `table` and every table inside it.
    fn measure(table: &Table, look: &Look, window: &mut Window) -> Self {
        let columns = table.column_count();
        let mut widths = vec![Pixels::ZERO; columns];
        if table.header {
            for (column, header) in table.header_texts().into_iter().enumerate() {
                widths[column] = text_width(header, look, window, true);
            }
        }
        let mut cells = HashMap::new();
        for row in 0..table.rows.len() {
            for (column, widest) in widths.iter_mut().enumerate() {
                let width = match table.expanded(row, column) {
                    Some(inner) => {
                        let nested = Self::measure(inner, look, window);
                        let width = nested.width();
                        cells.insert((row, column), nested);
                        width
                    }
                    None => text_width(table.display_text(row, column), look, window, false),
                };
                *widest = (*widest).max(width);
            }
        }
        let more = table.omitted_line().map_or(Pixels::ZERO, |line| {
            text_width(&line, look, window, false) + px(CELL_PADDING * 2.)
        });
        Self {
            widths,
            heights: row_heights(&table.rows, look),
            cells,
            more,
        }
    }

    /// The width of its frame, border included.
    fn width(&self) -> Pixels {
        frame_width(&self.widths).max(self.more) + px(NESTED_BORDER * 2.)
    }
}

/// The width of a row of columns whose content is `widths` wide.
fn frame_width(widths: &[Pixels]) -> Pixels {
    widths
        .iter()
        .map(|width| *width + px(CELL_PADDING * 2.))
        .sum()
}

/// Each row's height: its tallest cell, as lines of text or as a table
/// drawn inside it. Heights follow from line counts and how tables nest, so
/// they need no measuring.
fn row_heights(rows: &[Row], look: &Look) -> Vec<Pixels> {
    rows.iter().map(|row| row_height_of(row, look)).collect()
}

/// One row's height, as [`row_heights`] works it out.
fn row_height_of(row: &Row, look: &Look) -> Pixels {
    row.cells
        .iter()
        .map(|cell| match cell.expanded.as_deref() {
            Some(inner) => frame_height(inner, look) + px(NESTED_INSET * 2.),
            None => text_height(look, cell.line_count()),
        })
        .fold(row_height(look), Pixels::max)
}

/// The height of a table drawn inside a cell, its header, "N more" line
/// and border included.
fn frame_height(table: &Table, look: &Look) -> Pixels {
    let lines = usize::from(table.header) + usize::from(table.omitted > 0);
    row_height(look) * lines as f32
        + row_heights(&table.rows, look).into_iter().sum::<Pixels>()
        + px(NESTED_BORDER * 2.)
}

/// A cell's box: its column's width, its padding and its alignment.
fn cell_frame(table: &Table, row: usize, column: usize, width: Pixels, look: &Look) -> Div {
    let cell = table.display_cell(row, column);
    let align = cell
        .and_then(|cell| cell.align)
        .unwrap_or_else(|| table.display_align(column));
    div()
        .h_full()
        .w(width + px(CELL_PADDING * 2.))
        .flex_shrink_0()
        .flex()
        .items_start()
        .px(px(CELL_PADDING))
        .overflow_hidden()
        .when(align == Align::Right, |this| this.justify_end())
        .when(align == Align::Center, |this| this.justify_center())
        .when_some(cell.and_then(|cell| cell.style.bg), |this, bg| {
            this.bg(look.palette.paint(bg))
        })
}

/// A cell's text, on as many lines as it has, in its color and weight.
fn cell_text(table: &Table, row: usize, column: usize, look: &Look) -> Div {
    let palette = &look.palette;
    let cell = table.display_cell(row, column);
    let height = text_height(look, cell.map_or(1, Cell::line_count));
    let style = cell.map(|cell| cell.style).unwrap_or_default();
    let key = table.kind == TableKind::Record && column == usize::from(table.index);
    let color = if table.index && column == 0 {
        palette.faint
    } else if cell.is_some_and(|cell| cell.nested.is_some()) {
        palette.accent
    } else if key {
        palette.muted
    } else {
        palette.text_color(&style).unwrap_or(palette.ink)
    };
    div()
        .h(height)
        .flex()
        .items_center()
        .whitespace_nowrap()
        .text_color(color)
        .when(style.bold || key, |this| {
            this.font_weight(FontWeight::SEMIBOLD)
        })
        .when(style.italic, |this| this.italic())
        .child(SharedString::from(
            table.display_text(row, column).to_string(),
        ))
}

/// A table drawn inside a cell, with every table inside it, as `layout`
/// measured them. With `peek`, the values nested in its cells show
/// themselves on hover.
fn render_nested(
    table: &Table,
    layout: &Nested,
    look: &Look,
    peek: Option<&PeekFrom>,
) -> AnyElement {
    let palette = &look.palette;
    let rule = look.table_lines;
    let lines = look.table_style == TableStyle::Lines;
    let line = row_height(look);
    let width = |column: usize| layout.widths.get(column).copied().unwrap_or_default();
    let header = table.header.then(|| {
        div()
            .h(line)
            .flex()
            .flex_row()
            .when(!lines, |this| this.bg(palette.band))
            .when(lines, |this| {
                this.border_b(px(rule.weight.max(1.)))
                    .border_color(palette.border)
            })
            .text_color(palette.muted)
            .font_weight(FontWeight::SEMIBOLD)
            .children(
                table
                    .header_texts()
                    .into_iter()
                    .enumerate()
                    .map(|(column, text)| {
                        cell_frame(table, usize::MAX, column, width(column), look)
                            .when(lines && column > 0, |this| {
                                this.border_l(px(rule.weight.max(1.)))
                                    .border_color(palette.border)
                            })
                            .child(
                                div()
                                    .h(line)
                                    .flex()
                                    .items_center()
                                    .whitespace_nowrap()
                                    .child(SharedString::from(text.to_string())),
                            )
                    }),
            )
    });
    let rows = (0..table.rows.len()).map(|row| {
        let height = layout.heights.get(row).copied().unwrap_or(line);
        div()
            .id(("nested-row", row))
            .h(height)
            .flex()
            .flex_row()
            .when(!lines && row % 2 == 1, |this| this.bg(palette.zebra))
            .when(lines && row > 0, |this| {
                this.border_t(px(rule.weight.max(1.)))
                    .border_color(palette.border)
            })
            .children((0..table.column_count()).map(|column| {
                // The way to a value nested in this cell, for its peek.
                let inner_peek = peek.and_then(|from| {
                    let data_column = column.checked_sub(usize::from(table.index))?;
                    table.display_cell(row, column)?.nested.as_ref()?;
                    Some(PeekFrom {
                        view: from.view.clone(),
                        path: format!("{}{}", from.path, table.cell_step(row, data_column)).into(),
                    })
                });
                let content = match (
                    table.expanded(row, column),
                    layout.cells.get(&(row, column)),
                ) {
                    (Some(inner), Some(inner_layout)) => div()
                        .pt(px(NESTED_INSET))
                        .child(render_nested(
                            inner,
                            inner_layout,
                            look,
                            inner_peek.as_ref(),
                        ))
                        .into_any_element(),
                    _ => {
                        let text = cell_text(table, row, column, look);
                        let value = table
                            .display_cell(row, column)
                            .and_then(|cell| cell.nested.clone());
                        match (inner_peek, value) {
                            (Some(from), Some(value)) => peek_card(
                                from.view,
                                value,
                                PeekPath::Written(from.path),
                                None,
                                text.hover(|this| this.underline()),
                            ),
                            _ => text.into_any_element(),
                        }
                    }
                };
                cell_frame(table, row, column, width(column), look)
                    .id(column)
                    .when(lines && column > 0, |this| {
                        this.border_l(px(rule.weight.max(1.)))
                            .border_color(palette.border)
                    })
                    .child(content)
            }))
    });
    let more = table.omitted_line().map(|text| {
        div()
            .h(line)
            .flex()
            .items_center()
            .px(px(CELL_PADDING))
            .whitespace_nowrap()
            .text_color(palette.faint)
            .when(lines, |this| {
                this.border_t(px(rule.weight.max(1.)))
                    .border_color(palette.border)
            })
            .child(text)
    });
    div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .w(layout.width())
        .h(frame_height(table, look))
        .border(px(NESTED_BORDER))
        .border_color(palette.border)
        .when(!lines, |this| this.rounded(px(6.)).bg(palette.surface))
        .overflow_hidden()
        .children(header)
        .children(rows)
        .children(more)
        .into_any_element()
}

/// How wide `text` draws in the table's font: as wide as its widest line.
fn text_width(text: &str, look: &Look, window: &mut Window, bold: bool) -> Pixels {
    text.split('\n')
        .map(|line| line_width(line, look, window, bold))
        .fold(Pixels::ZERO, Pixels::max)
}

/// How wide one line of text draws. Monospace widths are exact from the
/// display width; the card's font is shaped, which takes a single line.
fn line_width(text: &str, look: &Look, window: &mut Window, bold: bool) -> Pixels {
    if text.is_empty() {
        return Pixels::ZERO;
    }
    if look.table_style.monospace() {
        return look.cell_width * text.width() as f32;
    }
    let mut font = look.table_font();
    if bold {
        font.weight = FontWeight::SEMIBOLD;
    }
    let run = TextRun {
        len: text.len(),
        font,
        color: Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    window
        .text_system()
        .shape_line(text.to_string().into(), look.font_size, &[run], None)
        .width
        .ceil()
}

impl Render for TableView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        // Rows streamed in, or a Live Entry's new rows, open as the rest did.
        self.open_pending(cx);
        self.read_columns(cx);
        self.measure(&look, window);
        if std::mem::take(&mut self.to_end)
            && let Some(last) = self.display_rows().checked_sub(1)
        {
            match &self.rows_list {
                Some(rows_list) if self.variable => rows_list.scroll_to_reveal_item(last),
                Some(_) | None => self.scroll.scroll_to_item(last, ScrollStrategy::Bottom),
            }
        }
        let palette = &look.palette;
        let rule = look.table_lines;
        let lines = look.table_style == TableStyle::Lines;
        let row_height = row_height(&look);
        let display_rows = self.display_rows();
        let body = self.body_height;
        let header = if self.table.header {
            row_height
        } else {
            Pixels::ZERO
        };
        let cap = if self.picture {
            body + header
        } else if self.expanded {
            look.viewport_height - px(72.)
        } else {
            self.cap.unwrap_or(look.block_max_height)
        };
        let overflows = body + header > cap;
        let height = (body).min(cap - header).max(row_height.min(body));
        let width = frame_width(&self.widths);
        let expanded = self.expanded;
        let (rows, scroller) = match &self.rows_list {
            Some(rows_list) if self.variable => (
                list(
                    rows_list.clone(),
                    cx.processor(|this: &mut Self, display: usize, window, cx| {
                        let look = cx.global::<Look>().clone();
                        let mut rows = this.render_rows(display..display + 1, &look, window, cx);
                        rows.pop().unwrap_or_else(|| div().into_any_element())
                    }),
                )
                .h(height)
                .w(width)
                .into_any_element(),
                super::Scroller::List(rows_list.clone()),
            ),
            _ => (
                uniform_list(
                    ("rows", self.id.0),
                    display_rows,
                    cx.processor(|this: &mut Self, range: Range<usize>, window, cx| {
                        let look = cx.global::<Look>().clone();
                        this.render_rows(range, &look, window, cx)
                    }),
                )
                .track_scroll(&self.scroll)
                .h(height)
                .w(width)
                .into_any_element(),
                (&self.scroll).into(),
            ),
        };

        let frame = div()
            .id(("table", self.id.0))
            .max_w_full()
            .overflow_x_scroll()
            .font(look.table_font())
            .text_size(look.font_size)
            .line_height(look.line_height())
            .text_color(palette.ink)
            .bg(palette.surface)
            .map(|this| match (lines, rule.outer) {
                (false, _) => this.border_1().border_color(palette.border).rounded(px(8.)),
                (true, true) => this
                    .border(px(rule.weight))
                    .border_color(palette.border)
                    .rounded(px(rule.radius)),
                (true, false) => this,
            })
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if !hovered {
                    this.point_at(None, cx);
                }
            }))
            .child(super::scroll_area(
                div()
                    .min_w(width)
                    .flex()
                    .flex_col()
                    .when(self.table.header, |this| {
                        this.child(self.render_header(&look, cx))
                    })
                    .child(rows),
                cx.entity_id(),
                scroller,
                palette.surface,
                &look,
            ));
        let frame = {
            let this = cx.entity().downgrade();
            frame.context_menu(move |menu, window, cx| Self::build_menu(&this, menu, window, cx))
        };

        let heading = match &self.explorer {
            Some(above) => Some(self.render_trail(above, &look, cx)),
            None => self.title.clone().map(|title| {
                div()
                    .mono_text(&look)
                    .text_size(look.font_size * 0.85)
                    .text_color(palette.muted)
                    .child(title)
            }),
        };
        let lazy = self
            .frame()
            .is_some_and(|frame| frame.kind == FrameKind::Lazyframe);
        let footer = (!self.picture).then(|| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .h(px(22.))
                .text_size(look.font_size * 0.8)
                .text_color(palette.faint)
                .child(self.summary())
                .when(overflows || expanded, |this| {
                    this.child(
                        super::expand_button(self.id, expanded)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_expanded(cx))),
                    )
                })
                .when(self.nestable(), |this| {
                    this.child(
                        icon_button(("nested", self.id.0), IconName::ChevronsUpDown)
                            .label("Nested")
                            .selected(self.nesting)
                            .tooltip(if self.nesting {
                                "Fold the nested values back to summaries"
                            } else {
                                "Show the tables, records and lists nested in cells inside them"
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_nesting(cx))),
                    )
                })
                .when(self.value.is_some(), |this| {
                    this.child(
                        super::view_button(self.id, false)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(TableEvent::ShowText))),
                    )
                })
                .when(lazy && self.refinable, |this| {
                    this.child(
                        icon_button(("collect", self.id.0), IconName::Play)
                            .label("Collect")
                            .tooltip("Run the plan with polars collect, to see its rows")
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(TableEvent::Refine(Refinement::Collect))
                            })),
                    )
                })
                // A chart of a dataframe's first rows would pass for one of
                // them all, and a lazyframe's Block holds only its plan.
                .when(!self.partial_frame() && !lazy, |this| {
                    this.child(
                        icon_button(("chart", self.id.0), IconName::ChartColumn)
                            .label("Chart")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(TableEvent::ShowChart))),
                    )
                })
                .when(self.pivotable(), |this| {
                    this.child(
                        icon_button(("pivot", self.id.0), IconName::Sigma)
                            .label("Pivot")
                            .tooltip("Group the rows, then count and measure each group")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_pivot(None, window, cx)
                            })),
                    )
                })
                .when(self.has_text() && self.frame().is_none(), |this| {
                    this.child(
                        icon_button(("strings", self.id.0), IconName::ALargeSmall)
                            .label("Strings")
                            .selected(self.strings.is_some())
                            .tooltip("Tidy, split, parse and convert text")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_strings(None, window, cx)
                            })),
                    )
                })
        });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .children(heading)
            .child(div().flex().child(frame))
            .children(footer)
            .children(
                self.inspector
                    .as_ref()
                    .map(|(_, inspector)| inspector.clone()),
            )
            .children(self.pivot.clone())
            .children(self.strings.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_as_tall_as_the_table_inside_it() {
        let look = Look::test();
        let line = row_height(&look);
        let mut outer = table(1);
        outer.rows[0].cells[0].expanded = Some(Arc::new(table(2)));

        let heights = row_heights(&outer.rows, &look);

        // The inner table: its header, two rows and its border.
        let inner = line * 3. + px(NESTED_BORDER * 2.);
        assert_eq!(frame_height(&table(2), &look), inner);
        assert_eq!(heights, vec![inner + px(NESTED_INSET * 2.)]);
        assert!(outer.has_tall_rows());
    }

    #[test]
    fn a_row_is_as_tall_as_its_longest_text() {
        let look = Look::test();
        let mut outer = table(2);
        outer.rows[1].cells[0].text = "x\ny\nz".into();

        let heights = row_heights(&outer.rows, &look);

        assert_eq!(heights, vec![row_height(&look), text_height(&look, 3)]);
        assert!(TableView::new(BlockId(1), outer, None, None).variable);
    }

    #[test]
    fn appended_text_over_several_lines_makes_rows_differ() {
        let mut view = TableView::new(BlockId(1), table(2), None, None);
        let mut more = table(1).rows;
        more[0].cells[0].text = "x\ny".into();

        view.append(None, more);

        assert!(view.variable);
    }

    fn table(rows: usize) -> Table {
        Table {
            kind: TableKind::List,
            columns: vec![Column {
                name: "n".into(),
                align: Align::Right,
            }],
            header: true,
            index: true,
            request: Default::default(),
            text: None,
            metadata: None,
            omitted: 0,
            frame: None,
            rows: (0..rows)
                .map(|row| Row {
                    index: Some(row.to_string().into()),
                    cells: vec![Cell {
                        text: row.to_string().into(),
                        ..Cell::default()
                    }],
                })
                .collect(),
        }
    }

    /// `rows` rows whose cells each hold a list of `items` numbers.
    fn nesting(rows: usize, items: usize) -> (Table, Vec<Arc<Value>>) {
        let mut outer = table(rows);
        let values: Vec<Arc<Value>> = (0..rows)
            .map(|_| {
                Arc::new(Value::test_list(
                    (0..items).map(|n| Value::test_int(n as i64)).collect(),
                ))
            })
            .collect();
        for (row, value) in outer.rows.iter_mut().zip(&values) {
            row.cells[0].nested = Some(value.clone());
        }
        (outer, values)
    }

    #[test]
    fn a_cut_table_is_a_line_taller() {
        let look = Look::test();
        let mut cut = table(2);
        cut.omitted = 5;

        assert_eq!(
            frame_height(&cut, &look),
            frame_height(&table(2), &look) + row_height(&look)
        );
        assert_eq!(cut.omitted_line().as_deref(), Some("5 more rows"));
    }

    #[test]
    fn folding_puts_back_the_summaries() {
        let (outer, values) = nesting(2, 3);
        let mut view = TableView::new(BlockId(1), outer, None, None);
        view.nesting = true;
        view.opened_to = 2;
        view.measured_in = Some((TableStyle::Card, px(14.)));

        view.put_previews(vec![((0, 0, values[0].clone()), table(3))]);
        assert!(view.table.expanded(0, 1).is_some());
        assert!(view.variable);
        assert!(view.measured_in.is_none());

        view.fold();
        assert!(view.table.expanded(0, 1).is_none());
        assert!(!view.variable);
        assert_eq!(view.opened_to, 0);
    }

    #[test]
    fn a_late_preview_lands_only_where_it_still_belongs() {
        let (outer, values) = nesting(2, 3);
        let other = Arc::new(Value::test_list(Vec::new()));
        let mut view = TableView::new(BlockId(1), outer, None, None);

        view.put_previews(vec![((0, 0, values[0].clone()), table(3))]);
        assert!(view.table.expanded(0, 1).is_none(), "Nested is off");

        view.nesting = true;
        view.put_previews(vec![((1, 0, other), table(3))]);
        assert!(
            view.table.expanded(1, 1).is_none(),
            "the cell holds another value"
        );
        assert!(!view.variable);
    }

    #[test]
    fn nested_values_open_alone_only_when_few_and_known() {
        let few = |rows, items| {
            let (outer, _) = nesting(rows, items);
            let value = Some(Arc::new(Value::test_nothing()));
            TableView::new(BlockId(1), outer, value, None).few_nested()
        };
        let (outer, _) = nesting(1, 1);
        let streaming = TableView::new(BlockId(1), outer, None, None);

        // Each list of 25 adds its first 10 rows and an "N more" line.
        assert!(few(3, 25));
        assert!(!few(4, 25));
        assert!(few(40, 1));
        assert!(!few(41, 1));
        assert!(!streaming.few_nested());
        assert!(streaming.has_nested);
        let (outer, _) = nesting(1, 1);
        let value = Some(Arc::new(Value::test_nothing()));
        let mut explored = TableView::new(BlockId(1), outer, value, None);
        explored.explore(false);
        assert!(!explored.few_nested());
        assert!(!TableView::new(BlockId(1), table(2), None, None).has_nested);
    }

    #[test]
    fn abbreviation_keeps_both_ends_and_a_gap() {
        let view = TableView::new(BlockId(1), table(100), None, Some(3));

        assert_eq!(view.display_rows(), 7);
        assert_eq!(view.data_row(0), Some(0));
        assert_eq!(view.data_row(2), Some(2));
        assert_eq!(view.data_row(3), None);
        assert_eq!(view.data_row(4), Some(97));
        assert_eq!(view.data_row(6), Some(99));
    }

    #[test]
    fn short_tables_are_not_abbreviated() {
        let view = TableView::new(BlockId(1), table(7), None, Some(3));

        assert_eq!(view.display_rows(), 7);
        assert_eq!(view.data_row(5), Some(5));
    }

    #[test]
    fn appended_rows_and_columns_grow_the_table() {
        let mut view = TableView::new(BlockId(1), table(2), None, None);
        let more = table(3).rows;
        let columns = vec![
            Column {
                name: "n".into(),
                align: Align::Right,
            },
            Column {
                name: "m".into(),
                align: Align::Left,
            },
        ];

        view.append(Some(columns), more);

        assert_eq!(view.table().rows.len(), 5);
        assert_eq!(view.table().column_count(), 3);
        assert_eq!(view.summary(), "5 rows \u{00b7} 2 columns");
    }

    #[test]
    fn a_double_click_on_a_nested_value_follows_the_setting() {
        let inspected = Press::of(2, false, true, false, NestedDoubleClick::Inspect);
        let opened = Press::of(2, false, true, false, NestedDoubleClick::Open);

        assert_eq!(inspected, Press::Inspect);
        assert_eq!(opened, Press::Open);
    }

    #[test]
    fn a_double_click_on_a_plain_value_inspects_it_either_way() {
        for choice in NestedDoubleClick::ALL {
            assert_eq!(Press::of(2, false, false, false, choice), Press::Inspect);
        }
    }

    #[test]
    fn cmd_click_and_an_explorer_open_a_nested_value_at_one_click() {
        for choice in NestedDoubleClick::ALL {
            assert_eq!(Press::of(1, true, true, false, choice), Press::Open);
            assert_eq!(Press::of(1, false, true, true, choice), Press::Open);
            assert_eq!(Press::of(1, false, true, false, choice), Press::Select);
            assert_eq!(Press::of(2, false, false, true, choice), Press::Select);
        }
    }
}
