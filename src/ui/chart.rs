//! Chart Blocks: a table Block's rows drawn as bars, a line, a histogram or
//! a scatter, with menus to change the kind and the columns. The chart reads
//! the drawn table's rows, so it grows as a stream's rows arrive.
//!
//! Labels are fitted to the room the plot has: unless an axis was named,
//! bars of names too many to label side by side lie down, one under
//! another, and other labels that would touch are thinned out.

use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;

use gpui::assets::IconName;
use gpui::base::plot::label::{TEXT_GAP, TEXT_SIZE, measure_text_width};
use gpui::base::plot::shape::BarAlignment;
use gpui::component::chart::{BarChart, LineChart};
use gpui::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Bounds, Context, Entity, EventEmitter, Hsla, IntoElement, ParentElement, Pixels,
    Render, SharedString, Styled, Subscription, WeakEntity, Window, canvas, div, fill, point, px,
    size,
};
use unicode_width::UnicodeWidthStr;

use super::table::TableView;
use super::{Look, icon_button};
use crate::chart::{
    self, ChartData, ChartError, ChartKind, ChartRequest, ChartSpec, Extent, Orientation,
};
use crate::model::{BlockId, Table, ValueKind};

/// The height of the plotting area, its padding included, unless lying
/// bars need more.
const PLOT_HEIGHT: f32 = 260.;
/// The widest a chart is drawn, and the width of its picture.
const MAX_WIDTH: f32 = 960.;
/// The padding around the plot.
const PADDING: f32 = 12.;
/// The plot's width in the widest chart: inside its border and padding.
const WIDEST_PLOT: f32 = MAX_WIDTH - 2. - 2. * PADDING;
/// The side of a scatter point.
const DOT: f32 = 5.;
/// The room each lying bar takes, its name included.
const ROW_HEIGHT: f32 = 16.;
/// The least space kept between two labels along an axis.
const LABEL_GAP: f32 = 8.;
/// How many labels are measured to find the widest: those with the most
/// characters, since shaping every label of a long line costs too much.
const MEASURED_LABELS: usize = 8;

// How bar charts are laid out, which the labels are fitted to.

/// The least room the value labels take beside standing bars, and the
/// height of their line under lying ones.
const VALUE_GUTTER: f32 = 32.;
/// How many ticks the value axis has.
const VALUE_TICKS: usize = 5;
/// The share of a band left between neighbouring bars.
const PADDING_INNER: f32 = 0.4;
/// The share of a band left before the first bar and after the last.
const PADDING_OUTER: f32 = 0.2;
/// The widest a bar is drawn.
const MAX_BAR_WIDTH: f32 = 30.;

/// What a chart tells the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartEvent {
    /// The user asked to see the rows as a table again.
    ShowTable,
    /// Its height changed, so the transcript must measure it again.
    Resized,
}

/// One chart Block.
pub struct ChartView {
    id: BlockId,
    table: Entity<TableView>,
    request: ChartRequest,
    /// Carried over from the Entry's last run: columns it names that are
    /// gone give way to those the data suggests.
    carried: bool,
    /// Drawn for a picture: what the menus say as plain text, and no
    /// footer.
    picture: bool,
    /// The plot's width when last drawn, `None` before then. A `Cell`,
    /// since it is measured while drawing, when nothing can borrow the view
    /// mutably.
    plot_width: Rc<Cell<Option<Pixels>>>,
    /// The plot's height when last drawn, `Some(None)` when it said why it
    /// could not chart, so the workspace hears when it changes.
    plot_height: Option<Option<Pixels>>,
    _observe: Subscription,
}

impl EventEmitter<ChartEvent> for ChartView {}

impl ChartView {
    /// A chart of `table`'s rows.
    ///
    /// # Arguments
    ///
    /// * `id` - The Block's id, which it shares with the table.
    /// * `table` - The drawn table whose rows it plots.
    /// * `request` - What `chart` asked for; the menus change it.
    /// * `cx` - The view's context.
    pub fn new(
        id: BlockId,
        table: Entity<TableView>,
        request: ChartRequest,
        cx: &mut Context<Self>,
    ) -> Self {
        // Rows streaming into the table redraw the chart.
        let observe = cx.observe(&table, |_, _, cx| cx.notify());
        Self {
            id,
            table,
            request,
            carried: false,
            picture: false,
            plot_width: Rc::new(Cell::new(None)),
            plot_height: None,
            _observe: observe,
        }
    }

    /// Makes it a chart to draw in a picture: at its widest, with what
    /// the menus say as plain text and no footer.
    pub fn for_picture(mut self) -> Self {
        self.picture = true;
        self
    }

    /// Marks its request as carried over from the Entry's last run, or
    /// not, so that columns it names that are gone give way to those the
    /// data suggests instead of an error.
    pub fn carried_over(mut self, carried: bool) -> Self {
        self.carried = carried;
        self
    }

    /// Whether its request was carried over from the Entry's last run.
    pub fn is_carried_over(&self) -> bool {
        self.carried
    }

    /// The size it is drawn at in a picture, where it is at its widest.
    ///
    /// # Arguments
    ///
    /// * `look` - The look it is drawn in.
    /// * `window` - The window, to measure the labels with.
    /// * `cx` - The app, to read the table with.
    pub fn picture_size(
        &self,
        look: &Look,
        window: &mut Window,
        cx: &gpui::App,
    ) -> gpui::Size<Pixels> {
        let table = self.table.read(cx).table();
        let plot = self.spec(table).map_or(px(PLOT_HEIGHT), |spec| {
            Plan::new(table, spec, WIDEST_PLOT, window).height()
        });
        // The labels' line, the plot's padding and the border.
        size(
            px(MAX_WIDTH),
            plot + px(24. + 2.) + look.line_height() + px(8.),
        )
    }

    /// What it was asked to draw.
    pub fn request(&self) -> &ChartRequest {
        &self.request
    }

    /// The Block's id.
    pub fn id(&self) -> BlockId {
        self.id
    }

    /// The table it plots.
    pub fn table(&self) -> &Entity<TableView> {
        &self.table
    }

    /// Shows the kind and columns a menu asked for.
    fn pick(&mut self, request: ChartRequest, cx: &mut Context<Self>) {
        self.request = request;
        cx.notify();
    }

    /// The kind and columns to plot `table` with: as asked, or, for a
    /// request carried over, with each column it names that is no longer
    /// there as the data suggests.
    fn spec(&self, table: &Table) -> Result<ChartSpec, ChartError> {
        // Borrowed until a column has to be dropped from it.
        let mut request = Cow::Borrowed(&self.request);
        loop {
            match chart::choose(table, &request) {
                Err(ChartError::BadColumn(name)) if self.carried => {
                    match request.without_column(&name) {
                        Some(fewer) => request = Cow::Owned(fewer),
                        None => return Err(ChartError::BadColumn(name)),
                    }
                }
                chosen => return chosen,
            }
        }
    }

    /// The width the plot has: a picture's is fixed, and on screen it is
    /// the width last measured, or the widest until then.
    fn plot_room(&self) -> f32 {
        match self.picture {
            true => WIDEST_PLOT,
            false => self.plot_width.get().map_or(WIDEST_PLOT, f32::from),
        }
    }

    /// What measures the plot's width as it is drawn, and draws the chart
    /// again when it was laid out for another width.
    fn measure(&self, laid_out: f32, cx: &Context<Self>) -> AnyElement {
        let measured = self.plot_width.clone();
        let view = cx.entity().downgrade();
        canvas(
            move |bounds, _, cx| {
                measured.set(Some(bounds.size.width));
                if (f32::from(bounds.size.width) - laid_out).abs() > 0.5 {
                    // A redraw asked for while drawing goes unheard, so it
                    // is asked for once drawing is done.
                    cx.defer(move |cx| {
                        let _ = view.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| (),
        )
        .absolute()
        .size_full()
        .into_any_element()
    }

    /// A dropdown button that sets one part of the request.
    fn menu_button(
        &self,
        id: &'static str,
        label: String,
        items: Vec<(String, ChartRequest, bool)>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let this: WeakEntity<Self> = cx.entity().downgrade();
        icon_button((id, self.id.0), IconName::ChevronDown)
            .label(label)
            .dropdown_menu(move |menu: PopupMenu, _, _| {
                items
                    .iter()
                    .cloned()
                    .fold(menu, |menu, (label, request, checked)| {
                        let this = this.clone();
                        menu.item(PopupMenuItem::new(label).checked(checked).on_click(
                            move |_, _, cx| {
                                let request = request.clone();
                                let _ = this.update(cx, |this, cx| this.pick(request, cx));
                            },
                        ))
                    })
            })
    }

    /// The kind, x and y menus, and the button that switches the axes, for
    /// what the chart shows now.
    fn controls(&self, shown: &Shown, cx: &mut Context<Self>) -> AnyElement {
        let Shown {
            columns,
            spec,
            lying,
            switched,
        } = shown;
        let (spec, lying) = (*spec, *lying);
        let kinds = ChartKind::ALL
            .into_iter()
            .map(|kind| {
                (
                    kind.name().to_string(),
                    of_kind(&self.request, kind, lying),
                    spec.map(|spec| spec.kind) == Some(kind),
                )
            })
            .collect();
        let drawn = spec.map(|spec| axes(spec, lying));
        // Lying bars may lie down for want of room, so a pick on one axis
        // keeps the other as drawn rather than as asked.
        let base = match (spec, drawn) {
            (Some(spec), Some((x, y))) if lying => {
                let name = |column: Option<usize>| {
                    column
                        .and_then(|column| columns.get(column))
                        .map(|name| name.to_string())
                };
                ChartRequest {
                    kind: Some(spec.kind.name().to_string()),
                    x: name(x),
                    y: name(y),
                }
            }
            (Some(_), Some(_)) | (Some(_), None) | (None, Some(_)) | (None, None) => {
                self.request.clone()
            }
        };
        let named = |pick: fn(&mut ChartRequest, Option<String>), current: Option<usize>| {
            let mut items: Vec<(String, ChartRequest, bool)> = columns
                .iter()
                .enumerate()
                .map(|(index, name)| {
                    let mut request = base.clone();
                    pick(&mut request, Some(name.to_string()));
                    (shown_name(name), request, current == Some(index))
                })
                .collect();
            let mut automatic = base.clone();
            pick(&mut automatic, None);
            items.insert(0, ("automatic".to_string(), automatic, false));
            items
        };
        let x_items = named(|request, name| request.x = name, drawn.and_then(|(x, _)| x));
        let y_items = named(|request, name| request.y = name, drawn.and_then(|(_, y)| y));
        let (kind, x, y) = labels(columns, spec, lying);
        let this: WeakEntity<Self> = cx.entity().downgrade();
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(self.menu_button("chart-kind", kind, kinds, cx))
            .when_some(x, |this, x| {
                this.child(self.menu_button("chart-x", x, x_items, cx))
            })
            .when_some(y, |this, y| {
                this.child(self.menu_button("chart-y", y, y_items, cx))
            })
            .when_some(switched.clone(), |row, switched| {
                row.child(
                    icon_button(("chart-switch", self.id.0), IconName::ArrowLeftRight)
                        .label("Switch axes")
                        .on_click(move |_, _, cx| {
                            let request = switched.clone();
                            let _ = this.update(cx, |this, cx| this.pick(request, cx));
                        }),
                )
            })
            .into_any_element()
    }
}

/// A column's name as the menus show it: a list of plain values has one
/// column, with no name.
fn shown_name(name: &SharedString) -> String {
    match name.is_empty() {
        true => "value".to_string(),
        false => name.to_string(),
    }
}

/// What a chart shows, as its heading describes it.
struct Shown {
    /// The table's column names.
    columns: Vec<SharedString>,
    /// The kind and columns plotted, unless the table can't be charted as
    /// asked.
    spec: Option<ChartSpec>,
    /// Whether its bars lie down.
    lying: bool,
    /// The request that switches its axes, when that makes another chart.
    switched: Option<ChartRequest>,
}

/// The request that draws `spec`'s chart of `table`, with its bars `lying`
/// down or not, with its axes switched, when that makes another chart: a
/// scatter's columns change places, and bars that stand lie down or the
/// other way round.
fn switched(table: &Table, spec: ChartSpec, lying: bool) -> Option<ChartRequest> {
    let (x, y) = match spec.kind {
        ChartKind::Bar | ChartKind::Scatter => axes(spec, lying),
        ChartKind::Line | ChartKind::Histogram => return None,
    };
    let name = |column: Option<usize>| {
        column
            .and_then(|column| table.columns.get(column))
            .map(|column| column.name.to_string())
    };
    let switched = ChartRequest {
        kind: Some(spec.kind.name().to_string()),
        x: name(y),
        y: name(x),
    };
    let chosen = chart::choose(table, &switched).ok()?;
    match spec.kind {
        ChartKind::Scatter => Some(switched),
        ChartKind::Bar => ((chosen.orientation == Orientation::Lying) != lying).then_some(switched),
        ChartKind::Line | ChartKind::Histogram => None,
    }
}

/// `request` made for a chart of `kind`, from a chart with its bars
/// `lying` down or not. Only bars lie down, so another kind takes the
/// columns of lying bars across: the values go up the side.
fn of_kind(request: &ChartRequest, kind: ChartKind, lying: bool) -> ChartRequest {
    let kind_name = Some(kind.name().to_string());
    match (kind, lying) {
        (ChartKind::Line | ChartKind::Histogram | ChartKind::Scatter, true) => ChartRequest {
            kind: kind_name,
            x: request.y.clone(),
            y: request.x.clone(),
        },
        (ChartKind::Bar, true | false)
        | (ChartKind::Line | ChartKind::Histogram | ChartKind::Scatter, false) => ChartRequest {
            kind: kind_name,
            ..request.clone()
        },
    }
}

/// The columns along the bottom and up the side of `spec`'s chart, with
/// its bars `lying` down or not; `None` for row numbers.
fn axes(spec: ChartSpec, lying: bool) -> (Option<usize>, Option<usize>) {
    match lying {
        true => (Some(spec.values), spec.against),
        false => (spec.against, Some(spec.values)),
    }
}

/// What the chart's menus say for `spec`, with its bars `lying` down or
/// not: its kind, and the columns along the bottom and up the side. A
/// histogram has no menu for the bottom, where it counts the values in
/// ranges.
fn labels(
    columns: &[SharedString],
    spec: Option<ChartSpec>,
    lying: bool,
) -> (String, Option<String>, Option<String>) {
    let column_name = |column: Option<usize>| {
        column
            .and_then(|column| columns.get(column))
            .map_or_else(|| "row".to_string(), shown_name)
    };
    let kind = spec.map_or("chart", |spec| spec.kind.name()).to_string();
    let drawn = spec.map(|spec| (spec.kind, axes(spec, lying)));
    let x = drawn
        .filter(|(kind, _)| *kind != ChartKind::Histogram)
        .map(|(_, (x, _))| format!("x: {}", column_name(x)));
    let y = drawn.map(|(_, (_, y))| format!("y: {}", column_name(y)));
    (kind, x, y)
}

/// How a plot is laid out in the room it has.
#[derive(Clone, Debug, PartialEq)]
enum Layout {
    /// Bars standing side by side with `labels` of them labeled, spread
    /// evenly from the first to the last, and `padding` of a band before
    /// the first and after the last so their labels stay inside.
    Columns { labels: usize, padding: f32 },
    /// Bars lying one under another, each with its name beside it,
    /// shortened, and `overhang` pixels kept clear past the longest for
    /// the value label centred on its end.
    Rows {
        names: Vec<SharedString>,
        overhang: f32,
    },
    /// A line with `labels` of its points labeled, spread evenly from the
    /// first to the last.
    Line { labels: usize },
    /// Points on two number lines, the x axis's values written as
    /// `x_kind`.
    Scatter { x_kind: ValueKind },
}

/// One bar: the label beside it, the whole name for its tooltip, and its
/// value.
struct Bar {
    label: SharedString,
    name: SharedString,
    value: f64,
}

/// What a chart draws, laid out for the room it has.
struct Plan {
    data: ChartData,
    layout: Layout,
    /// What the values along the value axis are.
    y_kind: ValueKind,
}

impl Plan {
    /// Lays out `spec`'s plot of `table` in a plot `width` pixels wide.
    fn new(table: &Table, spec: ChartSpec, width: f32, window: &mut Window) -> Self {
        let y_kind = match spec.kind {
            ChartKind::Histogram => ValueKind::Int,
            ChartKind::Bar | ChartKind::Line | ChartKind::Scatter => {
                chart::column_kind(table, spec.values)
            }
        };
        let mut data = chart::data(table, &spec);
        let layout = match (&mut data, spec.kind) {
            (ChartData::Labeled(points), ChartKind::Bar | ChartKind::Histogram) => {
                let widest = widest_label(points, window);
                let widest_value = widest_value(points, y_kind, window);
                let room = width - value_gutter(widest_value);
                let padding = edge_padding(points.len(), widest, room);
                let step = band_step(points.len(), room, padding);
                let labels = labels_that_fit(points.len(), step, widest + LABEL_GAP);
                let lying = match spec.orientation {
                    Orientation::Standing => false,
                    Orientation::Lying => true,
                    // A missing name can't be guessed from its neighbours,
                    // as a date can, so names each keep a label, lying down
                    // if need be.
                    Orientation::ToFit => {
                        labels < points.len()
                            && spec.against.is_some_and(|against| {
                                !chart::column_kind(table, against).is_numeric()
                            })
                    }
                };
                if lying {
                    points.truncate(chart::MAX_HORIZONTAL_BARS);
                    Layout::Rows {
                        names: chart::short_names(points.iter().map(|(name, _)| name)),
                        overhang: widest_value / 2.,
                    }
                } else {
                    Layout::Columns { labels, padding }
                }
            }
            (ChartData::Labeled(points), ChartKind::Line) => {
                let widest = widest_label(points, window);
                let room = width - value_gutter(widest_value(points, y_kind, window));
                let spacing = room / points.len().saturating_sub(1).max(1) as f32;
                // The first label starts at its point and the last ends at
                // its, so their centred neighbours need half a label more.
                Layout::Line {
                    labels: labels_that_fit(points.len(), spacing, widest * 1.5 + LABEL_GAP),
                }
            }
            (ChartData::Labeled(_), ChartKind::Scatter)
            | (
                ChartData::Points(_),
                ChartKind::Bar | ChartKind::Line | ChartKind::Histogram | ChartKind::Scatter,
            ) => Layout::Scatter {
                x_kind: spec
                    .against
                    .map_or(ValueKind::Int, |x| chart::column_kind(table, x)),
            },
        };
        Self {
            data,
            layout,
            y_kind,
        }
    }

    /// The plot's height, its padding included: lying bars take a row
    /// each.
    fn height(&self) -> Pixels {
        match &self.layout {
            Layout::Rows { names, .. } => px((names.len() as f32 * ROW_HEIGHT
                + VALUE_GUTTER
                + 2. * PADDING)
                .max(PLOT_HEIGHT)),
            Layout::Columns { .. } | Layout::Line { .. } | Layout::Scatter { .. } => {
                px(PLOT_HEIGHT)
            }
        }
    }

    /// Whether its bars lie down, one under another.
    fn lies_down(&self) -> bool {
        match self.layout {
            Layout::Rows { .. } => true,
            Layout::Columns { .. } | Layout::Line { .. } | Layout::Scatter { .. } => false,
        }
    }

    /// The plot, in `color`.
    fn element(self, color: Hsla, look: &Look, id: BlockId) -> AnyElement {
        let y_kind = self.y_kind;
        let format = move |value: f64| SharedString::from(chart::format_value(y_kind, value));
        match (self.layout, self.data) {
            (Layout::Columns { labels, padding }, ChartData::Labeled(points)) => {
                let bars = points
                    .into_iter()
                    .map(|(label, value)| Bar {
                        name: label.clone(),
                        label,
                        value,
                    })
                    .collect();
                bar_chart(bars, color, format, id)
                    .band_tick_count(labels)
                    .padding_outer(padding)
                    .into_any_element()
            }
            (Layout::Rows { names, overhang }, ChartData::Labeled(points)) => {
                let bars = names
                    .into_iter()
                    .zip(points)
                    .map(|(label, (name, value))| Bar { label, name, value })
                    .collect();
                div()
                    .size_full()
                    .pr(px(overhang))
                    .child(
                        bar_chart(bars, color, format, id)
                            .alignment(BarAlignment::Left)
                            .tooltip_title(|bar: &Bar| bar.name.clone()),
                    )
                    .into_any_element()
            }
            (Layout::Line { labels }, ChartData::Labeled(points)) => LineChart::new(points)
                .id(("line", id.0))
                .x(|point: &(SharedString, f64)| point.0.clone())
                .y(|point: &(SharedString, f64)| point.1)
                .stroke(color)
                .appear(false)
                .y_axis(true)
                .linear()
                .x_tick_count(labels)
                .y_tick_format(format)
                .tooltip_value(move |_: &(SharedString, f64), value: f64| format(value))
                .into_any_element(),
            (Layout::Scatter { x_kind }, ChartData::Points(points)) => {
                scatter(points, color, x_kind, y_kind, look)
            }
            (
                Layout::Columns { .. }
                | Layout::Rows { .. }
                | Layout::Line { .. }
                | Layout::Scatter { .. },
                ChartData::Labeled(_) | ChartData::Points(_),
            ) => div().into_any_element(),
        }
    }
}

/// Bars in `color`, labeled by their bands, with the values written by
/// `format`.
fn bar_chart(
    bars: Vec<Bar>,
    color: Hsla,
    format: impl Fn(f64) -> SharedString + Copy + 'static,
    id: BlockId,
) -> BarChart<Bar, SharedString, f64> {
    BarChart::new(bars)
        .id(("bars", id.0))
        .band(|bar: &Bar| bar.label.clone())
        .value(|bar: &Bar| bar.value)
        .fill(move |_, _, _, _| color)
        .appear(false)
        .padding_inner(PADDING_INNER)
        .padding_outer(PADDING_OUTER)
        .max_band_width(px(MAX_BAR_WIDTH))
        .value_axis(true)
        .value_tick_count(VALUE_TICKS)
        .value_tick_format(format)
        .tooltip_value(move |_: &Bar, value: f64| format(value))
}

/// About the widest of the labels of `points` as the chart writes them:
/// the widest of the few with the most characters.
fn widest_label(points: &[(SharedString, f64)], window: &mut Window) -> f32 {
    let mut candidates: Vec<(usize, &SharedString)> = points
        .iter()
        .map(|(label, _)| (label.width(), label))
        .collect();
    if candidates.len() > MEASURED_LABELS {
        // Puts the few with the most characters first, without sorting.
        candidates.select_nth_unstable_by(MEASURED_LABELS - 1, |a, b| b.0.cmp(&a.0));
        candidates.truncate(MEASURED_LABELS);
    }
    candidates
        .into_iter()
        .map(|(_, label)| measure_text_width(label, px(TEXT_SIZE), window))
        .fold(0., f32::max)
}

/// About the widest of the value labels, at the value axis's ticks from
/// zero or the lowest of `points` to the highest.
fn widest_value(points: &[(SharedString, f64)], kind: ValueKind, window: &mut Window) -> f32 {
    let values = points.iter().map(|(_, value)| *value);
    Extent::of(values.chain(std::iter::once(0.))).map_or(0., |extent| {
        (0..VALUE_TICKS)
            .map(|tick| {
                let share = tick as f64 / (VALUE_TICKS - 1) as f64;
                let value = extent.low + (extent.high - extent.low) * share;
                let label = SharedString::from(chart::format_value(kind, value));
                measure_text_width(&label, px(TEXT_SIZE), window)
            })
            .fold(0., f32::max)
    })
}

/// The room value labels up to `widest` pixels wide take beside standing
/// bars or a line: the label and a gap, and never less than
/// [`VALUE_GUTTER`].
fn value_gutter(widest: f32) -> f32 {
    (widest + 2. * TEXT_GAP).max(VALUE_GUTTER)
}

/// How many of `items` evenly spaced labels can be written without
/// touching: all of them, or as many, spread evenly from the first to the
/// last, as keep `needed` pixels between neighbours.
///
/// # Arguments
///
/// * `items` - How many things there are to label.
/// * `spacing` - The distance between neighbouring things.
/// * `needed` - The least distance between two labeled things.
fn labels_that_fit(items: usize, spacing: f32, needed: f32) -> usize {
    if items < 2 || spacing >= needed {
        return items;
    }
    // Every `stride`-th thing has room. `max` also turns NaN into 1, and
    // `as usize` saturates, so an endless stride labels the first alone.
    let stride = (needed / spacing).ceil().max(1.) as usize;
    (items - 1) / stride + 1
}

/// The share of a band to leave before the first of `bands` standing bars
/// and after the last, so labels up to `widest` pixels wide, centred on
/// them, stay inside `extent`. It follows gpui's band scale, which starts
/// the first bar `padding` bands in and spreads the rest over what is
/// left.
fn edge_padding(bands: usize, widest: f32, extent: f32) -> f32 {
    if bands < 2 || extent.is_nan() || extent <= 0. {
        // A lone bar stands in the middle.
        return PADDING_OUTER;
    }
    let count = bands as f32;
    let band = extent / count;
    let bar = (band * (1. - PADDING_INNER)).min(MAX_BAR_WIDTH);
    // The first label's centre is `padding * band + bar / 2` in.
    let first = (widest - bar) / (2. * band);
    // The last bar starts at `share * (extent - 2 * padding * band) +
    // padding * band`, and `share` is over a half.
    let share = (count - 1. + PADDING_INNER) / count;
    let last = (share * extent + (bar + widest) / 2. - extent) / (band * (2. * share - 1.));
    // At most a quarter of the extent on each side, leaving half for bars.
    first.max(last).clamp(PADDING_OUTER, count / 4.)
}

/// The distance between neighbouring standing bars, as gpui's band scale
/// places `bands` of them across `extent` with `padding` of a band at the
/// ends.
fn band_step(bands: usize, extent: f32, padding: f32) -> f32 {
    if bands < 2 {
        return extent;
    }
    let count = bands as f32;
    (extent - 2. * padding * extent / count) / count * (1. + PADDING_INNER / (count - 1.))
}

/// Points on two number lines, with each axis's ends labeled.
fn scatter(
    points: Vec<(f64, f64)>,
    color: Hsla,
    x_kind: ValueKind,
    y_kind: ValueKind,
    look: &Look,
) -> AnyElement {
    let (Some(x_extent), Some(y_extent)) = (
        Extent::of(points.iter().map(|point| point.0)),
        Extent::of(points.iter().map(|point| point.1)),
    ) else {
        return div().into_any_element();
    };
    let label = |text: String| {
        div()
            .text_size(look.font_size * 0.75)
            .text_color(look.palette.faint)
            .child(text)
    };
    let dots = canvas(
        |_, _, _| (),
        move |bounds: Bounds<Pixels>, (), window, _| {
            let room = size(bounds.size.width - px(DOT), bounds.size.height - px(DOT));
            for (x, y) in &points {
                // `as f32` loses precision no pixel can show.
                let left = room.width * ((x - x_extent.low) / x_extent.span()) as f32;
                let top = room.height * (1. - ((y - y_extent.low) / y_extent.span()) as f32);
                let origin = bounds.origin + point(left, top);
                window.paint_quad(
                    fill(
                        Bounds::new(origin, size(px(DOT), px(DOT))),
                        color.opacity(0.75),
                    )
                    .corner_radii(px(DOT / 2.)),
                );
            }
        },
    )
    .size_full();
    div()
        .size_full()
        .flex()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_col()
                .justify_between()
                .pb_5()
                .child(label(chart::format_value(y_kind, y_extent.high)))
                .child(label(chart::format_value(y_kind, y_extent.low))),
        )
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex_1()
                        .border_l_1()
                        .border_b_1()
                        .border_color(look.palette.border)
                        .child(dots),
                )
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(label(chart::format_value(x_kind, x_extent.low)))
                        .child(label(chart::format_value(x_kind, x_extent.high))),
                ),
        )
        .into_any_element()
}

impl Render for ChartView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let room = self.plot_room();
        let measure = (!self.picture).then(|| self.measure(room, cx));
        // Everything the table gives is taken in one read, so the menus
        // below can borrow the context again.
        let (shown, rows, height, body) = {
            let table = self.table.read(cx).table();
            let chosen = self.spec(table);
            let spec = chosen.as_ref().ok().copied();
            let (lying, height, body) = match chosen {
                Ok(spec) => {
                    let plan = Plan::new(table, spec, room, window);
                    let height = plan.height();
                    let lying = plan.lies_down();
                    let body = div()
                        .h(height)
                        .w_full()
                        .p(px(PADDING))
                        .child(
                            div()
                                .relative()
                                .size_full()
                                .children(measure)
                                .child(plan.element(palette.accent, &look, self.id)),
                        )
                        .into_any_element();
                    (lying, Some(height), body)
                }
                Err(err) => (
                    false,
                    None,
                    div()
                        .p(px(PADDING))
                        .text_color(palette.muted)
                        .child(err.to_string())
                        .into_any_element(),
                ),
            };
            let columns: Vec<SharedString> = table
                .columns
                .iter()
                .map(|column| column.name.clone())
                .collect();
            let switched = match self.picture {
                true => None,
                false => spec.and_then(|spec| switched(table, spec, lying)),
            };
            let shown = Shown {
                columns,
                spec,
                lying,
                switched,
            };
            (shown, table.rows.len(), height, body)
        };
        if self
            .plot_height
            .replace(height)
            .is_some_and(|before| before != height)
        {
            cx.emit(ChartEvent::Resized);
        }
        let most_bars = match shown.lying {
            true => chart::MAX_HORIZONTAL_BARS,
            false => chart::MAX_BARS,
        };
        let note = (shown.spec.is_some_and(|spec| spec.kind == ChartKind::Bar) && rows > most_bars)
            .then(|| format!("the first {most_bars} of {rows} rows"));
        let heading = if self.picture {
            let (kind, x, y) = labels(&shown.columns, shown.spec, shown.lying);
            div()
                .px_3()
                .pt_2()
                .flex()
                .gap_3()
                .text_color(palette.muted)
                .child(kind)
                .children(x)
                .children(y)
                .children(note.clone())
                .into_any_element()
        } else {
            self.controls(&shown, cx)
        };
        let footer = (!self.picture).then(|| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .h(px(22.))
                .text_size(look.font_size * 0.8)
                .text_color(palette.faint)
                .child(format!("{rows} {}", if rows == 1 { "row" } else { "rows" }))
                .children(note)
                .child(
                    icon_button(("chart-table", self.id.0), IconName::LayoutDashboard)
                        .label("Table")
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(ChartEvent::ShowTable))),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .map(|this| match self.picture {
                        true => this.w(px(MAX_WIDTH)),
                        false => this.w_full().max_w(px(MAX_WIDTH)),
                    })
                    .rounded(px(8.))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.surface)
                    .text_color(palette.ink)
                    .child(
                        div()
                            .px_2()
                            .pt_2()
                            .text_size(look.font_size * 0.8)
                            .child(heading),
                    )
                    .child(body),
            )
            .children(footer)
    }
}

#[cfg(test)]
mod tests {
    use gpui::base::plot::scale::{Scale as _, ScaleBand};

    use super::*;

    /// The band scale a bar chart lays `bands` bars out on, as
    /// [`bar_chart`] sets it up.
    fn scale(bands: usize, extent: f32, padding: f32) -> ScaleBand<usize> {
        ScaleBand::new(0..bands, [0., extent])
            .max_band_width(MAX_BAR_WIDTH)
            .padding_inner(PADDING_INNER)
            .padding_outer(padding)
    }

    /// Where the band scale centres bar `index`, and its label with it.
    fn centre(index: usize, bands: usize, extent: f32, padding: f32) -> f32 {
        let scale = scale(bands, extent, padding);
        scale.tick(&index).expect("a bar in the domain") + scale.band_width() / 2.
    }

    #[test]
    fn menus_name_the_axes_as_drawn() {
        let columns: Vec<SharedString> = vec!["name".into(), "mem".into()];
        let bars = ChartSpec {
            kind: ChartKind::Bar,
            against: Some(0),
            values: 1,
            orientation: Orientation::ToFit,
        };
        let histogram = Some(ChartSpec {
            kind: ChartKind::Histogram,
            against: None,
            values: 1,
            orientation: Orientation::Standing,
        });
        let menus = |kind: &str, x: Option<&str>, y: &str| {
            (kind.to_string(), x.map(str::to_string), Some(y.to_string()))
        };

        let standing = labels(&columns, Some(bars), false);
        let lying = labels(&columns, Some(bars), true);
        let counted = labels(&columns, histogram, false);

        assert_eq!(standing, menus("bar", Some("x: name"), "y: mem"));
        assert_eq!(lying, menus("bar", Some("x: mem"), "y: name"));
        assert_eq!(counted, menus("histogram", None, "y: mem"));
        assert_eq!(axes(bars, true), (Some(1), Some(0)));
    }

    #[test]
    fn switching_axes_turns_bars_and_scatters_over() {
        let table = crate::engine::test_table("[[name mem cpu]; [a 1mb 5] [b 3mb 6]]");
        let request = |kind: &str, x: Option<&str>, y: Option<&str>| ChartRequest {
            kind: Some(kind.to_string()),
            x: x.map(str::to_string),
            y: y.map(str::to_string),
        };
        let spec = |request: ChartRequest| chart::choose(&table, &request).expect("a chart");
        let standing = spec(request("bar", Some("name"), Some("mem")));
        let lying = spec(request("bar", Some("mem"), Some("name")));
        let scatter = spec(request("scatter", Some("mem"), Some("cpu")));
        let line = spec(request("line", None, Some("mem")));
        let histogram = spec(request("histogram", None, Some("mem")));

        let laid_down = switched(&table, standing, false);
        let stood_up = switched(&table, lying, true);
        let turned_over = switched(&table, scatter, false);

        assert_eq!(laid_down, Some(request("bar", Some("mem"), Some("name"))));
        assert_eq!(stood_up, Some(request("bar", Some("name"), Some("mem"))));
        assert_eq!(
            turned_over,
            Some(request("scatter", Some("cpu"), Some("mem")))
        );
        assert_eq!(switched(&table, line, false), None);
        assert_eq!(switched(&table, histogram, false), None);
    }

    #[test]
    fn another_kind_keeps_the_values_up_the_side() {
        let table = crate::engine::test_table("[[name mem]; [a 1mb] [b 3mb]]");
        let lying = ChartRequest {
            kind: Some("bar".to_string()),
            x: Some("mem".to_string()),
            y: Some("name".to_string()),
        };

        let line = of_kind(&lying, ChartKind::Line, true);
        let still_bars = of_kind(&lying, ChartKind::Bar, true);
        let automatic = of_kind(&ChartRequest::default(), ChartKind::Scatter, true);

        assert_eq!(
            chart::choose(&table, &line).map(|spec| (spec.kind, spec.against, spec.values)),
            Ok((ChartKind::Line, Some(0), 1))
        );
        assert_eq!(still_bars, lying);
        assert_eq!((automatic.x, automatic.y), (None, None));
    }

    #[test]
    fn labels_are_thinned_to_keep_apart() {
        assert_eq!(labels_that_fit(10, 30., 25.), 10);
        assert_eq!(labels_that_fit(10, 10., 25.), 4);
        assert_eq!(labels_that_fit(1, 1., 100.), 1);
        assert_eq!(labels_that_fit(5, 0., 10.), 1);
        assert_eq!(labels_that_fit(5, f32::NAN, 10.), 5);
    }

    #[test]
    fn end_labels_stay_inside_the_plot() {
        let cases = [
            (18, 40., 900.),
            (30, 55., 900.),
            (200, 55., 900.),
            (3, 250., 900.),
        ];

        for (bands, widest, extent) in cases {
            let padding = edge_padding(bands, widest, extent);

            assert!(padding >= PADDING_OUTER);
            assert!(centre(0, bands, extent, padding) - widest / 2. >= -0.01);
            assert!(centre(bands - 1, bands, extent, padding) + widest / 2. <= extent + 0.01);
        }
        assert_eq!(edge_padding(18, 40., 900.), PADDING_OUTER);
        assert_eq!(edge_padding(1, 500., 900.), PADDING_OUTER);
    }

    #[test]
    fn bars_are_as_far_apart_as_the_band_scale_puts_them() {
        for (bands, extent, padding) in [(2, 900., 0.2), (30, 900., 0.62), (200, 900., 5.8)] {
            let step = scale(bands, extent, padding).step();

            assert!((band_step(bands, extent, padding) - step).abs() < 0.001);
        }
    }

    #[test]
    fn thinned_labels_are_a_label_apart() {
        let (bands, widest, extent) = (200, 55., 900.);
        let padding = edge_padding(bands, widest, extent);
        let step = band_step(bands, extent, padding);

        let labels = labels_that_fit(bands, step, widest + LABEL_GAP);
        // The labeled bars are spread evenly, so neighbours are at least
        // this many bars apart.
        let apart = (bands - 1) / (labels - 1);

        assert!(labels > 1);
        assert!(apart as f32 * step >= widest + LABEL_GAP);
    }
}
