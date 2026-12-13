//! What the menus, toolbar and keyboard can ask for, and where each is bound.

use gpui::component::input::Copy;
use gpui::{Action, App, KeyBinding, Menu, MenuItem, OsAction, SharedString};

use crate::copy::Conversion;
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
        NewWindow,
        Minimize,
        Zoom,
        OpenDataFile,
        ExportResult,
        OpenNotebook,
        SaveNotebook,
        SaveNotebookAs,
        ExportText,
        ExportMarkdown,
        ExportScript,
        SavePng,
        RerunAll,
        ToggleScope,
        ToggleSources,
        ToggleLoaded,
        OpenDesigner,
        OpenTutorial,
        SearchCommands,
        SearchHistory,
        CopyOrInterrupt,
        Interrupt,
        RestartSession,
        RestartWithoutConfig,
        RestartWithoutConfigOrStdLib,
        ClearTranscript,
        ToggleTheme,
        ToggleTableView,
        ToggleDataBars,
        ToggleSignatureHelp,
        ToggleOpenStages,
        IncreaseFontSize,
        DecreaseFontSize,
        ResetFontSize,
        ToggleExpand,
        FocusEditor,
        OpenConfig,
        OpenEnvConfig,
        OpenSettings,
    ]
);

/// Opens jake's settings file in the place [`OpenWith`] names.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = jake, no_json)]
pub struct OpenSettingsFile(pub OpenWith);

/// Where a file jake keeps opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenWith {
    /// As an Entry that runs `open` on it, so nushell can change it.
    Jake,
    /// In the editor `config nu` uses: `$env.config.buffer_editor`, else
    /// `$env.VISUAL` or `$env.EDITOR`.
    Editor,
    /// In the app the system opens its kind of file with.
    DefaultApp,
    /// Selected in the system's file manager.
    FileManager,
}

impl OpenWith {
    /// Every place, in menu order.
    pub const ALL: [Self; 4] = [
        Self::Jake,
        Self::Editor,
        Self::DefaultApp,
        Self::FileManager,
    ];

    /// The menu's name for it.
    pub fn label(self) -> &'static str {
        match self {
            Self::Jake => "In jake",
            Self::Editor => "In Your Editor",
            Self::DefaultApp => "In Default App",
            Self::FileManager if cfg!(target_os = "macos") => "Show in Finder",
            Self::FileManager if cfg!(windows) => "Show in File Explorer",
            Self::FileManager => "Show in File Manager",
        }
    }
}

/// Copies the result through a [`Conversion`].
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = jake, no_json)]
pub struct CopyAs(pub Conversion);

/// Picks one of a setting's choices.
#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = jake, no_json)]
pub enum Choose {
    /// Light, dark or the system's.
    Theme(ThemeChoice),
    /// How tables are drawn.
    TableStyle(TableStyle),
    /// What copying table cells gives.
    CopyFormat(CopyFormat),
    /// How table Blocks open.
    TableView(TableViewChoice),
    /// The most columns a table's text takes; 0 for no limit.
    TableWidth(u32),
    /// What a double-click on a nested list or record does.
    NestedDoubleClick(NestedDoubleClick),
    /// The font monospace text is drawn in; an empty name picks the best
    /// one installed.
    MonoFont(SharedString),
}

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
        KeyBinding::new(secondary!("s"), SaveNotebook, context),
        KeyBinding::new(secondary!("shift-o"), OpenNotebook, context),
        KeyBinding::new(secondary!("shift-s"), SaveNotebookAs, context),
        KeyBinding::new(secondary!("shift-c"), CopyAs(Conversion::Table), context),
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
        KeyBinding::new(secondary!("shift-f"), ToggleLoaded, context),
        KeyBinding::new(secondary!("shift-g"), OpenDesigner, context),
        KeyBinding::new(secondary!("shift-p"), SearchCommands, context),
        KeyBinding::new("ctrl-r", SearchHistory, context),
        KeyBinding::new(secondary!(","), OpenSettings, context),
    ]);
    // A program in a terminal block reads these keys itself; `NoAction`
    // in its deeper context hides jake's and the root view's bindings.
    let terminal = Some(super::TERMINAL_CONTEXT);
    cx.bind_keys(
        ["ctrl-c", "ctrl-l", "ctrl-r", "tab", "shift-tab"]
            .map(|key| KeyBinding::new(key, gpui::NoAction, terminal)),
    );
    // On macOS, cmd copies and ctrl-c interrupts.
    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-w", CloseWindow, None),
        KeyBinding::new("cmd-n", NewWindow, None),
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
        KeyBinding::new("ctrl-shift-n", NewWindow, None),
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
            "ctrl-0", "ctrl-,",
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

/// The menus after the app menu, with the current settings checked.
///
/// # Arguments
///
/// * `settings` - Which theme, table style, copy format and font to check.
/// * `fonts` - The monospace fonts to offer.
fn menus(settings: &Settings, fonts: &[SharedString]) -> Vec<Menu> {
    vec![
        Menu::new("File").items([
            MenuItem::action("New Window", NewWindow),
            MenuItem::separator(),
            MenuItem::action("Open Data File...", OpenDataFile),
            MenuItem::action("Open Notebook...", OpenNotebook),
            MenuItem::separator(),
            MenuItem::action("Save Notebook", SaveNotebook),
            MenuItem::action("Save Notebook As...", SaveNotebookAs),
            MenuItem::action("Save Result as PNG...", SavePng),
            MenuItem::separator(),
            MenuItem::action("Export Result As...", ExportResult),
            MenuItem::submenu(Menu::new("Export Transcript As").items([
                MenuItem::action("Plain Text...", ExportText),
                MenuItem::action("Markdown...", ExportMarkdown),
                MenuItem::action("Nushell Script...", ExportScript),
            ])),
            MenuItem::separator(),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::submenu(Menu::new("Copy Result As").items(
                Conversion::ALL.map(|format| MenuItem::action(format.label(), CopyAs(format))),
            )),
        ]),
        Menu::new("View").items([
            MenuItem::action("Toggle Light and Dark", ToggleTheme),
            MenuItem::action("Show or Hide Scope Panel", ToggleScope),
            MenuItem::action("Show or Hide Sources Panel", ToggleSources),
            MenuItem::action("Show or Hide Loaded Files Panel", ToggleLoaded),
            MenuItem::action("Search Commands...", SearchCommands),
            MenuItem::action("Search History...", SearchHistory),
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
            MenuItem::submenu(Menu::new("Restart...").items([
                MenuItem::action("Restart Default", RestartSession),
                MenuItem::action("Restart -n", RestartWithoutConfig),
                MenuItem::action("Restart -n --no-std-lib", RestartWithoutConfigOrStdLib),
            ])),
            MenuItem::action("Run Every Entry Again", RerunAll),
            MenuItem::action("Open Pipeline Designer", OpenDesigner),
            MenuItem::separator(),
            MenuItem::action("Clear Transcript", ClearTranscript),
            MenuItem::separator(),
            MenuItem::action("Edit config.nu", OpenConfig),
            MenuItem::action("Edit env.nu", OpenEnvConfig),
        ]),
        Menu::new("Settings").items([
            MenuItem::action("Open Settings...", OpenSettings),
            MenuItem::separator(),
            MenuItem::submenu(Menu::new("Appearance").items(ThemeChoice::ALL.map(|theme| {
                MenuItem::action(theme.label(), Choose::Theme(theme))
                    .checked(settings.theme == theme)
            }))),
            MenuItem::submenu(
                Menu::new("Font").items(
                    std::iter::once(("Automatic".into(), SharedString::default()))
                        .chain(fonts.iter().map(|font| (font.clone(), font.clone())))
                        .map(|(name, font)| {
                            let chosen = settings.mono_font == font.as_ref();
                            MenuItem::action(name, Choose::MonoFont(font)).checked(chosen)
                        }),
                ),
            ),
            MenuItem::submenu(Menu::new("Table Style").items(TableStyle::ALL.map(|style| {
                MenuItem::action(style.label(), Choose::TableStyle(style))
                    .checked(settings.table_style == style)
            }))),
            MenuItem::submenu(
                Menu::new("Show Tables").items(TableViewChoice::ALL.map(|view| {
                    MenuItem::action(view.label(), Choose::TableView(view))
                        .checked(settings.table_view == view)
                })),
            ),
            MenuItem::action("Data Bars", ToggleDataBars).checked(settings.data_bars),
            MenuItem::submenu(Menu::new("Table Width").items(TABLE_WIDTHS.map(|width| {
                MenuItem::action(table_width_label(width), Choose::TableWidth(width))
                    .checked(settings.table_width == width)
            }))),
            MenuItem::submenu(Menu::new("Copy Table Cells As").items(CopyFormat::ALL.map(
                |format| {
                    MenuItem::action(format.label(), Choose::CopyFormat(format))
                        .checked(settings.copy_format == format)
                },
            ))),
            MenuItem::submenu(Menu::new("Double-Click Nested Values").items(
                NestedDoubleClick::ALL.map(|choice| {
                    MenuItem::action(choice.label(), Choose::NestedDoubleClick(choice))
                        .checked(settings.nested_double_click == choice)
                }),
            )),
            MenuItem::action("Signature Help", ToggleSignatureHelp)
                .checked(settings.signature_help),
            MenuItem::action("Open Stages After Running", ToggleOpenStages)
                .checked(settings.open_stages),
            MenuItem::submenu(Menu::new("Features").items(Feature::ALL.map(|feature| {
                MenuItem::action(feature.label(), ToggleFeature(feature))
                    .checked(feature.enabled(settings))
            }))),
            MenuItem::separator(),
            MenuItem::submenu(Menu::new("Open Settings File").items(
                OpenWith::ALL.map(|with| MenuItem::action(with.label(), OpenSettingsFile(with))),
            )),
        ]),
        Menu::new("Window").items([
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Zoom", Zoom),
        ]),
        Menu::new("Help").items([MenuItem::action("Tutorial", OpenTutorial)]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The submenu called `name` of the menu called `menu`.
    fn submenu(menus: Vec<Menu>, menu: &str, name: &str) -> Menu {
        menus
            .into_iter()
            .find(|found| found.name == menu)
            .expect("the menu")
            .items
            .into_iter()
            .find_map(|item| match item {
                MenuItem::Submenu(submenu) if submenu.name == name => Some(submenu),
                _ => None,
            })
            .expect("the submenu")
    }

    /// What each of a menu's items does, by its name.
    fn named_actions(menu: Menu) -> Vec<(String, &'static str)> {
        menu.items
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::Action { name, action, .. } => Some((name.to_string(), action.name())),
                _ => None,
            })
            .collect()
    }

    /// The Font menu's items, as (name, checked).
    fn font_items(settings: &Settings, fonts: &[SharedString]) -> Vec<(String, bool)> {
        submenu(menus(settings, fonts), "Settings", "Font")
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
    fn the_file_menu_has_one_save_and_one_export_of_the_transcript() {
        let file = menus(&Settings::default(), &[]).remove(0);
        let export = submenu(
            menus(&Settings::default(), &[]),
            "File",
            "Export Transcript As",
        );

        let saves: Vec<_> = named_actions(file)
            .into_iter()
            .filter(|(name, _)| name.starts_with("Save Notebook") || name.contains("Transcript"))
            .collect();

        assert_eq!(
            saves,
            [
                ("Save Notebook".to_string(), "jake::SaveNotebook"),
                ("Save Notebook As...".to_string(), "jake::SaveNotebookAs"),
            ]
        );
        assert_eq!(
            named_actions(export),
            [
                ("Plain Text...".to_string(), "jake::ExportText"),
                ("Markdown...".to_string(), "jake::ExportMarkdown"),
                ("Nushell Script...".to_string(), "jake::ExportScript"),
            ]
        );
    }

    #[test]
    fn the_restart_menu_has_each_way_nu_starts() {
        let restart = submenu(menus(&Settings::default(), &[]), "Session", "Restart...");

        assert_eq!(
            named_actions(restart),
            [
                ("Restart Default".to_string(), "jake::RestartSession"),
                ("Restart -n".to_string(), "jake::RestartWithoutConfig"),
                (
                    "Restart -n --no-std-lib".to_string(),
                    "jake::RestartWithoutConfigOrStdLib"
                ),
            ]
        );
    }

    #[test]
    fn the_settings_file_opens_in_jake_or_elsewhere() {
        let open = submenu(
            menus(&Settings::default(), &[]),
            "Settings",
            "Open Settings File",
        );

        let names: Vec<String> = open
            .items
            .into_iter()
            .filter_map(|item| match item {
                MenuItem::Action { name, action, .. } => {
                    let with = action.as_any().downcast_ref::<OpenSettingsFile>()?.0;
                    Some(format!("{name}: {with:?}"))
                }
                _ => None,
            })
            .collect();

        assert_eq!(
            names[..3],
            [
                "In jake: Jake",
                "In Your Editor: Editor",
                "In Default App: DefaultApp"
            ]
        );
        assert!(names[3].starts_with("Show in ") && names[3].ends_with(": FileManager"));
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
