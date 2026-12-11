//! The Settings dialog: pages in a sidebar, a search over all of them, and a
//! row for each setting, saved as soon as it changes.

use gpui::assets::IconName;
use gpui::component::button::Button;
use gpui::component::group_box::GroupBoxVariant;
use gpui::component::notification::Notification;
use gpui::component::setting::{self, SettingField, SettingGroup, SettingItem, SettingPage};
use gpui::component::{ActiveTheme as _, WindowExt as _};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Context, Entity, IntoElement, ParentElement as _,
    Pixels, Render, SharedString, Size, StyleRefinement, Styled as _, Subscription, WeakEntity,
    Window, div, px, size,
};

use super::Workspace;
use crate::settings::{
    CopyFormat, FONT_SIZE_RANGE, Feature, NestedDoubleClick, Settings, TABLE_WIDTHS, TableStyle,
    TableViewChoice, ThemeChoice, table_width_label,
};
use crate::ui::{Look, MonoFonts};

/// The dialog's width and height, in ems, when the window has room for them.
const SIZE_EMS: (f32, f32) = (62.0, 36.0);
/// The sidebar's width, in ems, when the dialog has room for it.
const SIDEBAR_EMS: f32 = 14.0;
/// The most of the dialog's width the sidebar opens with.
const SIDEBAR_SHARE: f32 = 0.36;
/// How far the sidebar can be dragged, as shares of the width it opens with.
const SIDEBAR_DRAG: (f32, f32) = (0.8, 1.4);
/// The room kept between the dialog and the window's sides.
const WINDOW_MARGIN: f32 = 32.0;
/// The room a page's heading leaves for the dialog's close button.
const CLOSE_BUTTON_ROOM: f32 = 44.0;

/// The dialog's size: as big as its contents like, as far as a window of
/// `viewport` has room.
fn dialog_size(em: Pixels, viewport: Size<Pixels>) -> Size<Pixels> {
    let (width, height) = SIZE_EMS;
    size(em * width, em * height).min(&viewport.map(|side| side - px(WINDOW_MARGIN * 2.)))
}

/// How wide the sidebar is in a dialog of `dialog_width`.
fn sidebar_width(em: Pixels, dialog_width: Pixels) -> Pixels {
    (em * SIDEBAR_EMS).min(dialog_width * SIDEBAR_SHARE)
}

/// The dialog's pages, each a card of rows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    /// Colors and text.
    Appearance,
    /// How tables are drawn.
    Tables,
    /// What clicking, copying and hovering cells does.
    Cells,
    /// Help while typing a pipeline.
    Editor,
    /// What happens as pipelines run.
    Running,
    /// What few people need.
    Advanced,
}

impl Page {
    /// Every page, in the order the sidebar lists them.
    const ALL: [Self; 6] = [
        Self::Appearance,
        Self::Tables,
        Self::Cells,
        Self::Editor,
        Self::Running,
        Self::Advanced,
    ];

    /// The page that lists `feature`.
    fn of(feature: Feature) -> Self {
        match feature {
            Feature::ColumnFunnels | Feature::CellOrigin => Self::Cells,
            Feature::ColumnCompletion | Feature::Scrub => Self::Editor,
            Feature::PreviewEffects | Feature::RmToTrash | Feature::ReloadOpenedFiles => {
                Self::Running
            }
            Feature::Agents => Self::Advanced,
        }
    }

    /// Its icon, title and what it is about.
    fn heading(self) -> (IconName, &'static str, &'static str) {
        match self {
            Self::Appearance => (
                IconName::Palette,
                "Appearance",
                "Colors, text size and font.",
            ),
            Self::Tables => (IconName::Table, "Tables", "How results are drawn."),
            Self::Cells => (
                IconName::SquareMousePointer,
                "Cells",
                "What clicking, copying and pointing at table cells does.",
            ),
            Self::Editor => (
                IconName::SquareTerminal,
                "Prompt Editor",
                "Help while you type a pipeline.",
            ),
            Self::Running => (
                IconName::Play,
                "Running",
                "What jake does as pipelines run.",
            ),
            Self::Advanced => (
                IconName::Settings2,
                "Advanced",
                "The settings file and coding agents.",
            ),
        }
    }
}

/// Makes the dialog's rows, which read and write the workspace's settings.
#[derive(Clone)]
struct Rows {
    workspace: WeakEntity<Workspace>,
    window: AnyWindowHandle,
}

impl Rows {
    /// What `get` finds in the settings as they are now.
    fn read<T>(&self, cx: &App, get: impl FnOnce(&Settings) -> T) -> T {
        match self.workspace.upgrade() {
            Some(workspace) => get(&workspace.read(cx).settings),
            None => get(&Settings::default()),
        }
    }

    /// Makes `change` to the settings and saves them, unless it changes
    /// nothing.
    fn write(&self, cx: &mut App, change: impl Fn(&mut Settings) + 'static) {
        let Self { workspace, window } = self.clone();
        // A row's handler gets no `Window`, and GPUI holds the window while
        // the handler runs, so this waits until GPUI gives it back.
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                workspace.update(cx, |workspace, cx| {
                    // Another window may have saved since this one read them.
                    let saved = Settings::load().unwrap_or_else(|_| workspace.settings.clone());
                    if changes_anything(&saved, &workspace.settings, &change) {
                        workspace.change_settings(window, cx, change);
                    }
                })
            });
        });
    }

    /// A setting turned on or off.
    fn toggle(
        &self,
        title: &'static str,
        get: impl Fn(&Settings) -> bool + Copy + 'static,
        set: impl Fn(&mut Settings, bool) + Copy + 'static,
    ) -> SettingItem {
        let (reader, writer) = (self.clone(), self.clone());
        let field = SettingField::switch(
            move |cx| reader.read(cx, get),
            move |on, cx| writer.write(cx, move |settings| set(settings, on)),
        );
        SettingItem::new(title, field.default_value(get(&Settings::default())))
    }

    /// A setting picked from a list. `label` names each value, and no two
    /// may share a name, which is how the list tells them apart. A value the
    /// settings file holds but `values` doesn't, such as an odd Table Width,
    /// shows its name with nothing in the list checked.
    fn choice<T: Clone + 'static>(
        &self,
        title: &'static str,
        values: Vec<T>,
        label: fn(&T) -> SharedString,
        get: fn(&Settings) -> T,
        set: fn(&mut Settings, T),
    ) -> SettingItem {
        let (reader, writer) = (self.clone(), self.clone());
        let options = values
            .iter()
            .map(|value| (label(value), label(value)))
            .collect();
        let field = SettingField::scrollable_dropdown(
            options,
            move |cx| label(&reader.read(cx, get)),
            move |picked, cx| {
                if let Some(value) = values.iter().find(|value| label(value) == picked).cloned() {
                    writer.write(cx, move |settings| set(settings, value.clone()));
                }
            },
        );
        SettingItem::new(
            title,
            field.default_value(label(&get(&Settings::default()))),
        )
    }

    /// Rows for the Features `page` lists.
    fn features(&self, page: Page) -> impl Iterator<Item = SettingItem> {
        Feature::ALL
            .into_iter()
            .filter(move |feature| Page::of(*feature) == page)
            .map(|feature| {
                self.toggle(
                    feature.label(),
                    move |settings| feature.enabled(settings),
                    move |settings, on| feature.set(settings, on),
                )
                .description(feature.description())
            })
    }

    /// Light, dark or the system's.
    fn theme(&self) -> SettingItem {
        self.choice(
            "Theme",
            ThemeChoice::ALL.to_vec(),
            |theme| theme.label().into(),
            |settings| settings.theme,
            |settings, theme| settings.theme = theme,
        )
        .description("Follow the system, or always draw light or dark.")
        .keywords(["appearance", "color", "mode"])
    }

    /// The text size, in whole points.
    fn font_size(&self) -> SettingItem {
        let (smallest, largest) = FONT_SIZE_RANGE;
        self.choice(
            "Text Size",
            (smallest as u8..=largest as u8).map(f32::from).collect(),
            |size| format!("{size} pt").into(),
            |settings| settings.font_size,
            |settings, size| settings.font_size = size,
        )
        .description("Everything in the window grows and shrinks with it.")
        .keywords(["font", "zoom"])
    }

    /// The button that opens the settings file.
    fn settings_file(&self) -> SettingItem {
        let workspace = self.workspace.clone();
        let field = SettingField::render(move |_, _, _| {
            let workspace = workspace.clone();
            Button::new("settings-file")
                .outline()
                .label("Open File")
                .on_click(move |_, window, cx| {
                    let _ = workspace.update(cx, |workspace, cx| {
                        workspace.open_settings_file(window, cx);
                    });
                })
        });
        SettingItem::new("Settings File", field)
            .description("Everything here, and a few settings more, in settings.json.")
            .keywords(["json", "advanced"])
    }

    /// The font code is drawn in, one of `fonts` or the best installed.
    fn font(&self, fonts: &[SharedString]) -> SettingItem {
        // An empty name is how the settings file asks for the best one.
        let fonts = std::iter::once(SharedString::default())
            .chain(fonts.iter().cloned())
            .collect();
        self.choice(
            "Font",
            fonts,
            |font| match font.is_empty() {
                true => "Automatic".into(),
                false => font.clone(),
            },
            |settings| settings.mono_font.clone().into(),
            |settings, font| settings.mono_font = font.to_string(),
        )
        .description("For code, prompts and output. Automatic picks one for you.")
        .keywords(["monospace", "nerd font"])
    }

    /// How tables are drawn.
    fn tables(&self) -> Vec<SettingItem> {
        vec![
            self.choice(
                "Show Tables",
                TableViewChoice::ALL.to_vec(),
                |view| view.label().into(),
                |settings| settings.table_view,
                |settings, view| settings.table_view = view,
            )
            .description("How a new table opens. A button under each one switches it."),
            self.choice(
                "Table Style",
                TableStyle::ALL.to_vec(),
                |style| style.label().into(),
                |settings| settings.table_style,
                |settings, style| settings.table_style = style,
            )
            .description("Shaded cards, or the lines your Nushell config asks for."),
            self.toggle(
                "Data Bars",
                |settings| settings.data_bars,
                |settings, on| settings.data_bars = on,
            )
            .description("Shade numbers, sizes and durations with a bar to scale."),
            self.choice(
                "Table Width",
                TABLE_WIDTHS.to_vec(),
                |width| table_width_label(*width).into(),
                |settings| settings.table_width,
                |settings, width| settings.table_width = width,
            )
            .description("How wide a table shown as text gets before it wraps."),
        ]
    }

    /// What copying and double-clicking cells does.
    fn cells(&self) -> Vec<SettingItem> {
        vec![
            self.choice(
                "Copy Table Cells As",
                CopyFormat::ALL.to_vec(),
                |format| format.label().into(),
                |settings| settings.copy_format,
                |settings, format| settings.copy_format = format,
            )
            .description("What copying the selected cells puts on the clipboard."),
            self.choice(
                "Double-Click Nested Values",
                NestedDoubleClick::ALL.to_vec(),
                |choice| choice.label().into(),
                |settings| settings.nested_double_click,
                |settings, choice| settings.nested_double_click = choice,
            )
            .description("What a double-click on a list or record inside a table does."),
        ]
    }

    /// A page's rows: its own, then its Features.
    fn page(&self, page: Page, fonts: &[SharedString]) -> SettingPage {
        let own = match page {
            Page::Appearance => vec![self.theme(), self.font_size(), self.font(fonts)],
            Page::Tables => self.tables(),
            Page::Cells => self.cells(),
            Page::Editor => vec![
                self.toggle(
                    "Signature Help",
                    |settings| settings.signature_help,
                    |settings, on| settings.signature_help = on,
                )
                .description("Show a command's arguments, and any mistakes, as you type."),
            ],
            Page::Running => vec![
                self.toggle(
                    "Open Stages After Running",
                    |settings| settings.open_stages,
                    |settings, on| settings.open_stages = on,
                )
                .description("Show what each Stage passed on when a pipeline finishes."),
            ],
            Page::Advanced => vec![self.settings_file()],
        };
        let (icon, title, description) = page.heading();
        SettingPage::new(title)
            .icon(icon)
            .description(description)
            .group(SettingGroup::new().items(own).items(self.features(page)))
    }
}

/// The dialog's contents, which follow the workspace's settings, however
/// they change while it is open.
pub(super) struct SettingsDialog {
    rows: Rows,
    /// The fonts to offer, read once, since listing them asks the system.
    fonts: Vec<SharedString>,
    _observe: Subscription,
}

impl SettingsDialog {
    fn new(
        workspace: &Entity<Workspace>,
        mono_font: &str,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            rows: Rows {
                workspace: workspace.downgrade(),
                window: window.window_handle(),
            },
            fonts: MonoFonts::installed(mono_font, cx).choices,
            _observe: cx.observe(workspace, |_, _, cx| cx.notify()),
        }
    }
}

impl Render for SettingsDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = &self.rows;
        let em = cx.global::<Look>().font_size;
        let width = sidebar_width(em, dialog_size(em, window.viewport_size()).width);
        // The sidebar fills the dialog's rounded left side, and would paint
        // over its corners.
        let sidebar = StyleRefinement::default().rounded_l(cx.theme().radius_lg);
        let heading = StyleRefinement::default()
            .pr(px(CLOSE_BUTTON_ROOM))
            .pt_2()
            .gap_1()
            .text_lg();
        let (narrowest, widest) = SIDEBAR_DRAG;
        setting::Settings::new("settings")
            .with_group_variant(GroupBoxVariant::Fill)
            .sidebar_width(width)
            .sidebar_size_range(width * narrowest..width * widest)
            .sidebar_style(&sidebar)
            .pages(Page::ALL.map(|page| rows.page(page, &self.fonts).header_style(&heading)))
    }
}

impl Workspace {
    /// Opens the Settings dialog over the window, unless a dialog is open.
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if window.has_active_dialog(cx) {
            return;
        }
        let workspace = cx.entity();
        // The workspace is being updated, so the dialog can't read it yet.
        let mono_font = self.settings.mono_font.clone();
        let view = cx.new(|cx| SettingsDialog::new(&workspace, &mono_font, window, cx));
        window.open_dialog(cx, move |dialog, window, cx| {
            let size = dialog_size(cx.global::<Look>().font_size, window.viewport_size());
            dialog
                .p_0()
                .centered()
                .w(size.width)
                .child(div().h(size.height).child(view.clone()))
        });
    }

    /// Opens the settings file in the system's editor for it.
    pub(super) fn open_settings_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload_settings();
        if let Err(err) = self.settings.save() {
            window.push_notification(Notification::error(err.to_string()), cx);
        }
        if let Ok(path) = Settings::path() {
            cx.open_with_system(&path);
        }
    }
}

/// Whether `change` changes the `saved` settings, or this window's `copy`
/// of them, which is out of date once another window saves.
fn changes_anything(saved: &Settings, copy: &Settings, change: impl Fn(&mut Settings)) -> bool {
    let mut changed = saved.clone();
    change(&mut changed);
    changed != *saved || changed != *copy
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// How many of `labels` differ.
    fn distinct(labels: impl IntoIterator<Item = String>) -> usize {
        labels.into_iter().collect::<HashSet<_>>().len()
    }

    #[test]
    fn a_setting_another_window_changed_can_be_set_back() {
        let copy = Settings::default();
        let saved = Settings {
            table_width: 120,
            ..Settings::default()
        };
        let set_back = |settings: &mut Settings| settings.table_width = copy.table_width;

        assert!(changes_anything(&saved, &copy, set_back));
        assert!(!changes_anything(&copy, &copy, set_back));
    }

    #[test]
    fn a_window_behind_the_file_catches_up_with_it() {
        let copy = Settings::default();
        let saved = Settings {
            table_width: 120,
            ..Settings::default()
        };

        assert!(changes_anything(&saved, &copy, |settings| settings
            .table_width =
            120));
    }

    #[test]
    fn the_dialog_fits_any_window_and_leaves_most_of_it_to_the_page() {
        let roomy = size(px(1180.), px(780.));
        let smallest = size(px(560.), px(360.));

        let comfortable = dialog_size(px(14.), roomy);
        let squeezed = dialog_size(px(28.), smallest);

        assert_eq!(comfortable, size(px(868.), px(504.)));
        assert_eq!(sidebar_width(px(14.), comfortable.width), px(196.));
        assert_eq!(squeezed, size(px(496.), px(296.)));
        assert!(sidebar_width(px(28.), squeezed.width) < squeezed.width / 2.);
    }

    #[test]
    fn every_feature_is_a_row_of_the_page_it_belongs_to() {
        let listed = Page::ALL
            .into_iter()
            .flat_map(|page| Feature::ALL.map(|feature| (page, feature)))
            .filter(|(page, feature)| Page::of(*feature) == *page)
            .count();

        assert_eq!(listed, Feature::ALL.len());
    }

    #[test]
    fn no_two_choices_of_a_setting_share_a_name() {
        assert_eq!(
            distinct(ThemeChoice::ALL.map(|theme| theme.label().into())),
            ThemeChoice::ALL.len()
        );
        assert_eq!(
            distinct(TableStyle::ALL.map(|style| style.label().into())),
            TableStyle::ALL.len()
        );
        assert_eq!(
            distinct(TableViewChoice::ALL.map(|view| view.label().into())),
            TableViewChoice::ALL.len()
        );
        assert_eq!(
            distinct(TABLE_WIDTHS.map(table_width_label)),
            TABLE_WIDTHS.len()
        );
        assert_eq!(
            distinct(CopyFormat::ALL.map(|format| format.label().into())),
            CopyFormat::ALL.len()
        );
        assert_eq!(
            distinct(NestedDoubleClick::ALL.map(|choice| choice.label().into())),
            NestedDoubleClick::ALL.len()
        );
    }
}
