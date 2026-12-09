//! The Settings dialog the toolbar's settings button opens: the table, typing
//! and feature settings side by side, each saved as soon as it is picked.

use gpui::component::WindowExt as _;
use gpui::component::radio::{Radio, RadioGroup};
use gpui::component::switch::Switch;
use gpui::{
    AppContext as _, Context, Div, Entity, FontWeight, IntoElement, ParentElement as _, Render,
    SharedString, Styled as _, Subscription, WeakEntity, Window, div, px,
};

use super::Workspace;
use crate::settings::{
    CopyFormat, Feature, NestedDoubleClick, Settings, TABLE_WIDTHS, TableStyle, TableViewChoice,
    table_width_label,
};
use crate::ui::Look;

/// The dialog's width, in ems, when the window has room for it.
const WIDTH_EMS: f32 = 52.0;
/// The narrowest a column gets, in ems, before the columns wrap.
const COLUMN_EMS: f32 = 14.0;
/// The room kept between the dialog and the window's sides.
const WINDOW_MARGIN: f32 = 32.0;

/// The dialog's contents, which follow the workspace's settings, however
/// they change while it is open.
pub(super) struct SettingsDialog {
    workspace: WeakEntity<Workspace>,
    _observe: Subscription,
}

impl SettingsDialog {
    fn new(workspace: &Entity<Workspace>, cx: &mut Context<Self>) -> Self {
        Self {
            workspace: workspace.downgrade(),
            _observe: cx.observe(workspace, |_, _, cx| cx.notify()),
        }
    }

    /// A set of choices with `current` marked, which `set` writes when
    /// another is picked. A value the settings file holds but the dialog
    /// doesn't offer, such as an odd Table Width, marks none.
    fn choices<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        options: Vec<(T, SharedString)>,
        current: T,
        set: fn(&mut Settings, T),
    ) -> RadioGroup {
        let workspace = self.workspace.clone();
        let selected = options.iter().position(|(value, _)| *value == current);
        let (values, labels): (Vec<T>, Vec<SharedString>) = options.into_iter().unzip();
        RadioGroup::vertical(id)
            .selected_index(selected)
            .children(labels.into_iter().map(Radio::from))
            .on_click(move |index, window, cx| {
                let Some(&value) = values.get(*index) else {
                    return;
                };
                let _ = workspace.update(cx, |workspace, cx| {
                    workspace.change_settings(window, cx, |settings| set(settings, value));
                });
            })
    }

    /// A setting turned on or off, which `set` writes.
    fn toggle(
        &self,
        label: &'static str,
        on: bool,
        set: impl Fn(&mut Settings, bool) + 'static,
    ) -> Switch {
        let workspace = self.workspace.clone();
        Switch::new(label)
            .checked(on)
            .label(label)
            .on_click(move |on, window, cx| {
                let on = *on;
                let _ = workspace.update(cx, |workspace, cx| {
                    workspace.change_settings(window, cx, |settings| set(settings, on));
                });
            })
    }
}

impl Render for SettingsDialog {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(settings) = self
            .workspace
            .upgrade()
            .map(|workspace| workspace.read(cx).settings.clone())
        else {
            return div();
        };
        let look = cx.global::<Look>().clone();
        let tables = column(&look)
            .child(section("Table style", &look).child(self.choices(
                "table-style",
                labeled(&TableStyle::ALL, TableStyle::label),
                settings.table_style,
                |settings, style| settings.table_style = style,
            )))
            .child(section("Show tables", &look).child(self.choices(
                "table-view",
                labeled(&TableViewChoice::ALL, TableViewChoice::label),
                settings.table_view,
                |settings, view| settings.table_view = view,
            )))
            .child(
                section("Table width", &look).child(
                    self.choices(
                        "table-width",
                        TABLE_WIDTHS
                            .iter()
                            .map(|&width| (width, table_width_label(width).into()))
                            .collect(),
                        settings.table_width,
                        |settings, width| settings.table_width = width,
                    ),
                ),
            )
            .child(
                self.toggle("Data bars", settings.data_bars, |settings, on| {
                    settings.data_bars = on;
                }),
            );
        let cells = column(&look)
            .child(section("Copy table cells as", &look).child(self.choices(
                "copy-format",
                labeled(&CopyFormat::ALL, CopyFormat::label),
                settings.copy_format,
                |settings, format| settings.copy_format = format,
            )))
            .child(
                section("Double-click nested values", &look).child(self.choices(
                    "nested-double-click",
                    labeled(&NestedDoubleClick::ALL, NestedDoubleClick::label),
                    settings.nested_double_click,
                    |settings, choice| settings.nested_double_click = choice,
                )),
            )
            .child(
                section("General", &look)
                    .child(self.toggle(
                        "Signature help",
                        settings.signature_help,
                        |settings, on| settings.signature_help = on,
                    ))
                    .child(self.toggle(
                        "Open Stages after running",
                        settings.open_stages,
                        |settings, on| settings.open_stages = on,
                    )),
            );
        let features = column(&look).child(Feature::ALL.into_iter().fold(
            section("Features", &look),
            |section, feature| {
                section.child(self.toggle(
                    feature.label(),
                    feature.enabled(&settings),
                    move |settings, on| feature.set(settings, on),
                ))
            },
        ));
        div()
            .flex()
            .flex_wrap()
            .gap(look.font_size * 2.)
            .text_size(look.font_size)
            .child(tables)
            .child(cells)
            .child(features)
    }
}

/// Each of `values` with the name `label` gives it.
fn labeled<T: Copy>(values: &[T], label: fn(T) -> &'static str) -> Vec<(T, SharedString)> {
    values
        .iter()
        .map(|&value| (value, label(value).into()))
        .collect()
}

/// One of the dialog's columns, which wrap under each other in a narrow
/// window.
fn column(look: &Look) -> Div {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(look.font_size * COLUMN_EMS)
        .gap(look.font_size * 1.5)
}

/// A titled part of a column.
fn section(title: &'static str, look: &Look) -> Div {
    div().flex().flex_col().gap(look.font_size * 0.6).child(
        div()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(look.palette.muted)
            .child(title),
    )
}

impl Workspace {
    /// Opens the Settings dialog over the window.
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let workspace = cx.entity();
        let view = cx.new(|cx| SettingsDialog::new(&workspace, cx));
        window.open_dialog(cx, move |dialog, window, cx| {
            let room = window.viewport_size().width - px(WINDOW_MARGIN * 2.);
            let width = (cx.global::<Look>().font_size * WIDTH_EMS).min(room);
            dialog.title("Settings").w(width).child(view.clone())
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_are_labeled_as_the_settings_name_them() {
        let labeled = labeled(&CopyFormat::ALL, CopyFormat::label);

        assert_eq!(labeled.len(), CopyFormat::ALL.len());
        assert_eq!(
            labeled[2],
            (CopyFormat::Tsv, SharedString::from("Tab-separated (TSV)"))
        );
    }
}
