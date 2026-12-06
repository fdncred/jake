//! Chart Blocks: a table Block's rows drawn as bars, a line, a histogram or
//! a scatter, with menus to change the kind and the columns. The chart reads
//! the drawn table's rows, so it grows as a stream's rows arrive.

use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::chart::{BarChart, LineChart};
use gpui::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui::component::{Icon, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, Bounds, Context, Entity, EventEmitter, Hsla, IntoElement, ParentElement, Pixels,
    Render, SharedString, Styled, Subscription, WeakEntity, Window, canvas, div, fill, point, px,
    size,
};

use super::Look;
use super::table::TableView;
use crate::chart::{self, ChartData, ChartKind, ChartRequest, ChartSpec, Extent};
use crate::model::{BlockId, Table, ValueKind};

/// The height of the plotting area.
const PLOT_HEIGHT: f32 = 260.;
/// The widest a chart is drawn, and the width of its picture.
const MAX_WIDTH: f32 = 960.;
/// The side of a scatter point.
const DOT: f32 = 5.;

/// What a chart tells the workspace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChartEvent {
    /// The user asked to see the rows as a table again.
    ShowTable,
}

/// One chart Block.
pub struct ChartView {
    id: BlockId,
    table: Entity<TableView>,
    request: ChartRequest,
    /// Drawn for a picture: what the menus say as plain text, and no
    /// footer.
    picture: bool,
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
            picture: false,
            _observe: observe,
        }
    }

    /// Makes it a chart to draw in a picture: at its widest, with what
    /// the menus say as plain text and no footer.
    pub fn for_picture(mut self) -> Self {
        self.picture = true;
        self
    }

    /// The size a chart is drawn at in a picture.
    ///
    /// # Arguments
    ///
    /// * `look` - The look it is drawn in.
    pub fn picture_size(look: &Look) -> gpui::Size<Pixels> {
        // The labels' line, the plot's padding and the border.
        size(
            px(MAX_WIDTH),
            px(PLOT_HEIGHT + 24. + 2.) + look.line_height() + px(8.),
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

    /// A dropdown button that sets one part of the request.
    fn menu_button(
        &self,
        id: &'static str,
        label: String,
        items: Vec<(String, ChartRequest, bool)>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let this: WeakEntity<Self> = cx.entity().downgrade();
        Button::new((id, self.id.0))
            .ghost()
            .xsmall()
            .label(label)
            .icon(Icon::new(gpui::assets::IconName::ChevronDown))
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

    /// The kind, x and y menus, for what `spec` shows now.
    fn controls(
        &self,
        columns: &[SharedString],
        spec: Option<ChartSpec>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let kinds = ChartKind::ALL
            .into_iter()
            .map(|kind| {
                let request = ChartRequest {
                    kind: Some(kind.name().to_string()),
                    ..self.request.clone()
                };
                (
                    kind.name().to_string(),
                    request,
                    spec.map(|spec| spec.kind) == Some(kind),
                )
            })
            .collect();
        let named = |pick: fn(&mut ChartRequest, Option<String>), current: Option<usize>| {
            let mut items: Vec<(String, ChartRequest, bool)> = columns
                .iter()
                .enumerate()
                .map(|(index, name)| {
                    let mut request = self.request.clone();
                    pick(&mut request, Some(name.to_string()));
                    (shown_name(name), request, current == Some(index))
                })
                .collect();
            let mut automatic = self.request.clone();
            pick(&mut automatic, None);
            items.insert(0, ("automatic".to_string(), automatic, false));
            items
        };
        let x_items = named(
            |request, name| request.x = name,
            spec.and_then(|spec| spec.x),
        );
        let y_items = named(|request, name| request.y = name, spec.map(|spec| spec.y));
        let (kind, x, y) = labels(columns, spec);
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

/// What the chart's menus say for `spec`: its kind, the column along x
/// (none for a histogram, which has no x) and the column of values.
fn labels(
    columns: &[SharedString],
    spec: Option<ChartSpec>,
) -> (String, Option<String>, Option<String>) {
    let column_name = |column: Option<usize>| {
        column
            .and_then(|column| columns.get(column))
            .map_or_else(|| "row".to_string(), shown_name)
    };
    let kind = spec.map_or("chart", |spec| spec.kind.name()).to_string();
    let x = spec
        .filter(|spec| spec.kind != ChartKind::Histogram)
        .map(|spec| format!("x: {}", column_name(spec.x)));
    let y = spec.map(|spec| format!("y: {}", column_name(Some(spec.y))));
    (kind, x, y)
}

/// The plot for `spec`, with its values written as `kind`.
fn plot(table: &Table, spec: ChartSpec, color: Hsla, look: &Look, id: BlockId) -> AnyElement {
    let y_kind = match spec.kind {
        ChartKind::Histogram => ValueKind::Int,
        ChartKind::Bar | ChartKind::Line | ChartKind::Scatter => chart::column_kind(table, spec.y),
    };
    let format = move |value: f64| SharedString::from(chart::format_value(y_kind, value));
    let tooltip = move |_: &(SharedString, f64), value: f64| format(value);
    match (spec.kind, chart::data(table, &spec)) {
        (ChartKind::Bar | ChartKind::Histogram, ChartData::Labeled(points)) => {
            BarChart::new(points)
                .id(("bars", id.0))
                .band(|point: &(SharedString, f64)| point.0.clone())
                .value(|point: &(SharedString, f64)| point.1)
                .fill(move |_, _, _, _| color)
                .appear(false)
                .value_axis(true)
                .value_tick_format(format)
                .tooltip_value(tooltip)
                .into_any_element()
        }
        (ChartKind::Line, ChartData::Labeled(points)) => {
            let count = points.len();
            LineChart::new(points)
                .id(("line", id.0))
                .x(|point: &(SharedString, f64)| point.0.clone())
                .y(|point: &(SharedString, f64)| point.1)
                .stroke(color)
                .appear(false)
                .y_axis(true)
                .linear()
                .tick_margin((count / 8).max(1))
                .y_tick_format(format)
                .tooltip_value(tooltip)
                .into_any_element()
        }
        (ChartKind::Scatter, ChartData::Points(points)) => {
            let x_kind = spec
                .x
                .map_or(ValueKind::Int, |x| chart::column_kind(table, x));
            scatter(points, color, x_kind, y_kind, look)
        }
        (_, ChartData::Labeled(_) | ChartData::Points(_)) => div().into_any_element(),
    }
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
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        // Everything the table gives is taken in one read, so the menus
        // below can borrow the context again.
        let (spec, columns, rows, body) = {
            let table = self.table.read(cx).table();
            let chosen = chart::choose(table, &self.request);
            let spec = chosen.as_ref().ok().copied();
            let body = match chosen {
                Ok(spec) => div()
                    .h(px(PLOT_HEIGHT))
                    .w_full()
                    .p_3()
                    .child(plot(table, spec, palette.accent, &look, self.id))
                    .into_any_element(),
                Err(err) => div()
                    .p_3()
                    .text_color(palette.muted)
                    .child(err.to_string())
                    .into_any_element(),
            };
            let columns: Vec<SharedString> = table
                .columns
                .iter()
                .map(|column| column.name.clone())
                .collect();
            (spec, columns, table.rows.len(), body)
        };
        let note = (spec.is_some_and(|spec| spec.kind == ChartKind::Bar) && rows > chart::MAX_BARS)
            .then(|| format!("the first {} of {rows} rows", chart::MAX_BARS));
        let heading = if self.picture {
            let (kind, x, y) = labels(&columns, spec);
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
            self.controls(&columns, spec, cx)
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
                    Button::new(("chart-table", self.id.0))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(gpui::assets::IconName::LayoutDashboard))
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
