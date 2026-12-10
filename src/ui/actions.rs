//! What the menus, toolbar and keyboard can ask for, and where each is bound.

use gpui::component::input::Copy;
use gpui::{Action, App, KeyBinding, Menu, MenuItem, OsAction, SharedString};

use crate::settings::{
    CopyFormat, Feature, NestedDoubleClick, Settings, TABLE_WIDTHS, TableStyle, TableViewChoice,
    ThemeChoice, table_width_label,
};

gpui::actions!(
    jake,
    [
        About,
        Quit,
        CloseWindow,
        Minimize,
        Zoom,
        OpenDataFile,
        ExportResult,
        SaveTranscript,
        OpenNotebook,
        SaveNotebook,
        ExportScript,
        ExportMarkdown,
        SavePng,
        RerunAll,
        ToggleScope,
        ToggleSources,
        OpenDesigner,
        OpenTutorial,
        SearchCommands,
        CopyOrInterrupt,
        CopyAsText,
        CopyAsJson,
        CopyAsNuon,
        CopyAsCsv,
        CopyAsTsv,
        CopyAsMarkdown,
        Interrupt,
        RestartSession,
        RestartWithoutConfig,
        RestartWithoutConfigOrStdLib,
        ClearTranscript,
        ThemeSystem,
        ThemeLight,
        ThemeDark,
        ToggleTheme,
        TableStyleCard,
        TableStyleLines,
        TableStyleCardMono,
        CopyFormatTable,
        CopyFormatAligned,
        CopyFormatTsv,
        TableViewDrawn,
        TableViewText,
        ToggleTableView,
        ToggleDataBars,
        ToggleSignatureHelp,
        ToggleOpenStages,
        TableWidthNone,
        TableWidth80,
        TableWidth120,
        TableWidth200,
        IncreaseFontSize,
        DecreaseFontSize,
        ResetFontSize,
        ToggleExpand,
        FocusEditor,
        OpenConfig,
        OpenEnvConfig,
        OpenSettingsFile,
    ]
);

/// Draws monospace text in the named font; an empty name picks the best
/// one installed.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = jake, no_json)]
pub struct SetMonoFont(pub SharedString);

/// Sets what a double-click on a nested list or record does.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = jake, no_json)]
pub struct SetNestedDoubleClick(pub NestedDoubleClick);

/// Turns a [`Feature`] on or off.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = jake, no_json)]
pub struct ToggleFeature(pub Feature);

/// The key context of the workspace, where most bindings live.
pub const CONTEXT: &str = "Jake";

/// Prefixes a keystroke with the platform's primary modifier: `cmd` on
/// macOS, `ctrl` elsewhere. `KeyBinding::new` wants a `&'static str`, so
/// `concat!` joins the two at compile time.
#[cfg(target_os = "macos")]
macro_rules! secondary {
    ($keys:literal) => {
        concat!("cmd-", $keys)
    };
}
#[cfg(not(target_os = "macos"))]
macro_rules! secondary {
    ($keys:literal) => {
        concat!("ctrl-", $keys)
    };
}

/// Binds jake's keys. Call once at startup, after `gpui::init`.
pub fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new(secondary!("o"), OpenDataFile, context),
        KeyBinding::new(secondary!("e"), ExportResult, context),
        KeyBinding::new(secondary!("s"), SaveTranscript, context),
        KeyBinding::new(secondary!("shift-o"), OpenNotebook, context),
        KeyBinding::new(secondary!("shift-s"), SaveNotebook, context),
        KeyBinding::new(secondary!("shift-c"), CopyAsText, context),
        KeyBinding::new(secondary!("k"), ClearTranscript, context),
        KeyBinding::new("ctrl-l", ClearTranscript, context),
        KeyBinding::new(secondary!("."), Interrupt, context),
        KeyBinding::new(secondary!("shift-r"), RestartSession, context),
        KeyBinding::new(secondary!("="), IncreaseFontSize, context),
        KeyBinding::new(secondary!("+"), IncreaseFontSize, context),
        KeyBinding::new(secondary!("-"), DecreaseFontSize, context),
        KeyBinding::new(secondary!("0"), ResetFontSize, context),
        KeyBinding::new(secondary!("shift-d"), ToggleTheme, context),
        KeyBinding::new(secondary!("shift-x"), ToggleExpand, context),
        KeyBinding::new(secondary!("shift-t"), ToggleTableView, context),
        KeyBinding::new(secondary!("shift-e"), ToggleScope, context),
        KeyBinding::new(secondary!("shift-b"), ToggleSources, context),
        KeyBinding::new(secondary!("shift-g"), OpenDesigner, context),
        KeyBinding::new(secondary!("shift-p"), SearchCommands, context),
    ]);
    // A program in a terminal block reads these keys itself; `NoAction`
    // in its deeper context hides jake's and the root view's bindings.
    let terminal = Some(super::TERMINAL_CONTEXT);
    cx.bind_keys(
        ["ctrl-c", "ctrl-l", "tab", "shift-tab"]
            .map(|key| KeyBinding::new(key, gpui::NoAction, terminal)),
    );
    // On macOS, cmd copies and ctrl-c interrupts.
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("cmd-l", FocusEditor, context),
        KeyBinding::new("ctrl-c", Interrupt, context),
    ]);
    // Elsewhere ctrl does both, as in a terminal: ctrl-c copies when
    // something is selected and otherwise interrupts, in the prompt editor
    // too, whose own ctrl-c binding this later one overrides. ctrl-w deletes
    // a word and ctrl-l clears, as in a shell, so closing, quitting and
    // focusing the editor take shift.
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-shift-q", Quit, None),
        KeyBinding::new("ctrl-shift-w", CloseWindow, None),
        KeyBinding::new("ctrl-shift-l", FocusEditor, context),
        KeyBinding::new("ctrl-c", CopyOrInterrupt, context),
        KeyBinding::new("ctrl-c", CopyOrInterrupt, Some("Jake > Input")),
    ]);
    // Programs such as vim and emacs read ctrl keys, so jake's ctrl
    // shortcuts give way inside a terminal block; the ctrl-shift ones stay.
    #[cfg(not(target_os = "macos"))]
    cx.bind_keys(
        [
            "ctrl-o", "ctrl-e", "ctrl-s", "ctrl-k", "ctrl-.", "ctrl-=", "ctrl-+", "ctrl--",
            "ctrl-0",
        ]
        .map(|key| KeyBinding::new(key, gpui::NoAction, terminal)),
    );
}

/// Installs the menus: the native menu bar on macOS, and elsewhere the list
/// the title bar's menu bar draws, which leaves the app menu to the title.
///
/// # Arguments
///
/// * `settings` - Which theme, table style, copy format and font to check.
/// * `fonts` - The monospace fonts to offer.
/// * `cx` - The app.
pub fn install_menus(settings: &Settings, fonts: &[SharedString], cx: &mut App) {
    #[cfg(target_os = "macos")]
    cx.set_menus(std::iter::once(app_menu()).chain(menus(settings, fonts)));
    #[cfg(not(target_os = "macos"))]
    gpui::component::GlobalState::global_mut(cx).set_app_menus(
        menus(settings, fonts)
            .into_iter()
            .map(Menu::owned)
            .collect(),
    );
}

/// The app menu: the menu bar's first on macOS, and elsewhere the menu
/// under jake's name in the title bar.
pub fn app_menu() -> Menu {
    Menu::new("jake").items([
        MenuItem::action("About jake", About),
        MenuItem::separator(),
        MenuItem::action("Quit jake", Quit),
    ])
}

/// A menu item with a check mark when `on`.
fn check(name: impl Into<SharedString>, action: Box<dyn Action>, on: bool) -> MenuItem {
    MenuItem::Action {
        name: name.into(),
        action,
        os_action: None,
        checked: on,
        disabled: false,
    }
}

/// The menus after the app menu, with the current settings checked.
///
/// # Arguments
///
/// * `settings` - Which theme, table style, copy format and font to check.
/// * `fonts` - The monospace fonts to offer.
fn menus(settings: &Settings, fonts: &[SharedString]) -> Vec<Menu> {
    vec![
        Menu::new("File").items([
            MenuItem::action("Open Data File...", OpenDataFile),
            MenuItem::action("Open Notebook...", OpenNotebook),
            MenuItem::separator(),
            MenuItem::action("Save Notebook As...", SaveNotebook),
            MenuItem::action("Save Transcript As...", SaveTranscript),
            MenuItem::action("Save Result as PNG...", SavePng),
            MenuItem::separator(),
            MenuItem::action("Export Result As...", ExportResult),
            MenuItem::action("Export as Nushell Script...", ExportScript),
            MenuItem::action("Export as Markdown...", ExportMarkdown),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::submenu(Menu::new("Copy Result As").items([
                MenuItem::action("Text", CopyAsText),
                MenuItem::action("JSON", CopyAsJson),
                MenuItem::action("NUON", CopyAsNuon),
                MenuItem::action("CSV", CopyAsCsv),
                MenuItem::action("TSV", CopyAsTsv),
                MenuItem::action("Markdown", CopyAsMarkdown),
            ])),
        ]),
        Menu::new("View").items([
            MenuItem::action("Toggle Light and Dark", ToggleTheme),
            MenuItem::action("Show or Hide Scope Panel", ToggleScope),
            MenuItem::action("Show or Hide Sources Panel", ToggleSources),
            MenuItem::action("Search Commands...", SearchCommands),
            MenuItem::separator(),
            MenuItem::action("Bigger Text", IncreaseFontSize),
            MenuItem::action("Smaller Text", DecreaseFontSize),
            MenuItem::action("Actual Size", ResetFontSize),
            MenuItem::separator(),
            MenuItem::action("Expand or Collapse Last Result", ToggleExpand),
            MenuItem::action("Show Last Table Drawn or as Text", ToggleTableView),
        ]),
        Menu::new("Session").items([
            MenuItem::action("Interrupt", Interrupt),
            MenuItem::action("Restart Nushell", RestartSession),
            MenuItem::action("Restart Nushell as nu -n", RestartWithoutConfig),
            MenuItem::action(
                "Restart Nushell as nu -n --no-std-lib",
                RestartWithoutConfigOrStdLib,
            ),
            MenuItem::action("Run Every Entry Again", RerunAll),
            MenuItem::action("Open Pipeline Designer", OpenDesigner),
            MenuItem::separator(),
            MenuItem::action("Clear Transcript", ClearTranscript),
            MenuItem::separator(),
            MenuItem::action("Edit config.nu", OpenConfig),
            MenuItem::action("Edit env.nu", OpenEnvConfig),
        ]),
        Menu::new("Settings").items([
            MenuItem::submenu(Menu::new("Appearance").items([
                check(
                    "Match System",
                    Box::new(ThemeSystem),
                    settings.theme == ThemeChoice::System,
                ),
                check(
                    "Light",
                    Box::new(ThemeLight),
                    settings.theme == ThemeChoice::Light,
                ),
                check(
                    "Dark",
                    Box::new(ThemeDark),
                    settings.theme == ThemeChoice::Dark,
                ),
            ])),
            MenuItem::submenu(
                Menu::new("Font").items(
                    std::iter::once(check(
                        "Automatic",
                        Box::new(SetMonoFont(SharedString::default())),
                        settings.mono_font.is_empty(),
                    ))
                    .chain(fonts.iter().map(|font| {
                        check(
                            font.clone(),
                            Box::new(SetMonoFont(font.clone())),
                            settings.mono_font == font.as_ref(),
                        )
                    })),
                ),
            ),
            MenuItem::submenu(Menu::new("Table Style").items([
                check(
                    TableStyle::Card.label(),
                    Box::new(TableStyleCard),
                    settings.table_style == TableStyle::Card,
                ),
                check(
                    TableStyle::Lines.label(),
                    Box::new(TableStyleLines),
                    settings.table_style == TableStyle::Lines,
                ),
                check(
                    TableStyle::CardMono.label(),
                    Box::new(TableStyleCardMono),
                    settings.table_style == TableStyle::CardMono,
                ),
            ])),
            MenuItem::submenu(
                Menu::new("Show Tables").items(TableViewChoice::ALL.map(|view| {
                    check(
                        view.label(),
                        table_view_action(view),
                        settings.table_view == view,
                    )
                })),
            ),
            check("Data Bars", Box::new(ToggleDataBars), settings.data_bars),
            MenuItem::submenu(Menu::new("Table Width").items(TABLE_WIDTHS.map(|width| {
                check(
                    table_width_label(width),
                    table_width_action(width),
                    settings.table_width == width,
                )
            }))),
            MenuItem::submenu(Menu::new("Copy Table Cells As").items([
                check(
                    CopyFormat::Table.label(),
                    Box::new(CopyFormatTable),
                    settings.copy_format == CopyFormat::Table,
                ),
                check(
                    CopyFormat::Aligned.label(),
                    Box::new(CopyFormatAligned),
                    settings.copy_format == CopyFormat::Aligned,
                ),
                check(
                    CopyFormat::Tsv.label(),
                    Box::new(CopyFormatTsv),
                    settings.copy_format == CopyFormat::Tsv,
                ),
            ])),
            MenuItem::submenu(Menu::new("Double-Click Nested Values").items(
                NestedDoubleClick::ALL.map(|choice| {
                    check(
                        choice.label(),
                        Box::new(SetNestedDoubleClick(choice)),
                        settings.nested_double_click == choice,
                    )
                }),
            )),
            check(
                "Signature Help",
                Box::new(ToggleSignatureHelp),
                settings.signature_help,
            ),
            check(
                "Open Stages After Running",
                Box::new(ToggleOpenStages),
                settings.open_stages,
            ),
            MenuItem::submenu(Menu::new("Features").items(Feature::ALL.map(|feature| {
                check(
                    feature.label(),
                    Box::new(ToggleFeature(feature)),
                    feature.enabled(settings),
                )
            }))),
            MenuItem::separator(),
            MenuItem::action("Open Settings File", OpenSettingsFile),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
        ]),
        Menu::new("Help").items([MenuItem::action("Tutorial", OpenTutorial)]),
    ]
}

/// The action that makes table Blocks open as `view`.
pub fn table_view_action(view: TableViewChoice) -> Box<dyn Action> {
    match view {
        TableViewChoice::Drawn => Box::new(TableViewDrawn),
        TableViewChoice::Text => Box::new(TableViewText),
    }
}

/// The action that sets the Table Width to `width`, one of
/// [`TABLE_WIDTHS`]; any other width is the settings file's to set.
pub fn table_width_action(width: u32) -> Box<dyn Action> {
    match width {
        80 => Box::new(TableWidth80),
        120 => Box::new(TableWidth120),
        200 => Box::new(TableWidth200),
        _ => Box::new(TableWidthNone),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Font menu's items, as (name, checked).
    fn font_items(settings: &Settings, fonts: &[SharedString]) -> Vec<(String, bool)> {
        let settings_menu = menus(settings, fonts)
            .into_iter()
            .find(|menu| menu.name == "Settings")
            .expect("a Settings menu");
        let font_menu = settings_menu
            .items
            .into_iter()
            .find_map(|item| match item {
                MenuItem::Submenu(menu) if menu.name == "Font" => Some(menu),
                _ => None,
            })
            .expect("a Font submenu");
        font_menu
            .items
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::Action { name, checked, .. } => Some((name.to_string(), checked)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_font_menu_checks_automatic_or_the_chosen_font() {
        let fonts: Vec<SharedString> = vec!["Cascadia Mono NF".into(), "Consolas".into()];
        let chosen = Settings {
            mono_font: "Consolas".into(),
            ..Settings::default()
        };

        let automatic = font_items(&Settings::default(), &fonts);
        let picked = font_items(&chosen, &fonts);

        assert_eq!(
            automatic,
            [
                ("Automatic".to_string(), true),
                ("Cascadia Mono NF".to_string(), false),
                ("Consolas".to_string(), false),
            ]
        );
        assert_eq!(picked[0], ("Automatic".to_string(), false));
        assert_eq!(picked[2], ("Consolas".to_string(), true));
    }

    #[test]
    fn the_app_menu_stays_out_of_the_other_menus() {
        let names: Vec<SharedString> = menus(&Settings::default(), &[])
            .into_iter()
            .map(|menu| menu.name)
            .collect();

        assert_eq!(app_menu().name, "jake");
        assert!(!names.iter().any(|name| name == "jake"));
    }
}
