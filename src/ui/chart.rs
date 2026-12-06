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
use crate::chart::{self, ChartData, ChartKind, ChartRequest, ChartSpec};
use crate::model::{BlockId, Table, ValueKind};

/// The height of the plotting area.
const PLOT_HEIGHT: f32 = 260.;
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
            _observe: observe,
        }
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
        // A list of plain values has one column, with no name.
        let shown_name = |name: &SharedString| match name.is_empty() {
            true => "value".to_string(),
            false => name.to_string(),
        };
        let column_name = |column: Option<usize>| {
            column
                .and_then(|column| columns.get(column))
                .map_or_else(|| "row".to_string(), shown_name)
        };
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
        let kind_label = spec.map_or("chart", |spec| spec.kind.name()).to_string();
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(self.menu_button("chart-kind", kind_label, kinds, cx))
            .when(
                spec.is_some_and(|spec| spec.kind != ChartKind::Histogram),
                |this| {
                    this.child(self.menu_button(
                        "chart-x",
                        format!("x: {}", column_name(spec.and_then(|spec| spec.x))),
                        x_items,
                        cx,
                    ))
                },
            )
            .when_some(spec, |this, spec| {
                this.child(self.menu_button(
                    "chart-y",
                    format!("y: {}", column_name(Some(spec.y))),
                    y_items,
                    cx,
                ))
            })
            .into_any_element()
    }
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
    let extent = |values: &mut dyn Iterator<Item = f64>| {
        values.fold(None, |range: Option<(f64, f64)>, value| {
            Some(range.map_or((value, value), |(low, high)| {
                (low.min(value), high.max(value))
            }))
        })
    };
    let (Some((x_low, x_high)), Some((y_low, y_high))) = (
        extent(&mut points.iter().map(|point| point.0)),
        extent(&mut points.iter().map(|point| point.1)),
    ) else {
        return div().into_any_element();
    };
    let span = |low: f64, high: f64| if high > low { high - low } else { 1. };
    let (x_span, y_span) = (span(x_low, x_high), span(y_low, y_high));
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
                let left = room.width * ((x - x_low) / x_span) as f32;
                let top = room.height * (1. - ((y - y_low) / y_span) as f32);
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
                .child(label(chart::format_value(y_kind, y_high)))
                .child(label(chart::format_value(y_kind, y_low))),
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
                        .child(label(chart::format_value(x_kind, x_low)))
                        .child(label(chart::format_value(x_kind, x_high))),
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
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .w_full()
                    .max_w(px(960.))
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
                            .child(self.controls(&columns, spec, cx)),
                    )
                    .child(body),
            )
            .child(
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
                    ),
            )
    }
}
