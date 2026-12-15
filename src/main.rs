//! jake: a graphical Nushell REPL.

// A release build on Windows is a GUI program, so starting it opens no
// console window. Debug builds keep the console, for logs.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::borrow::Cow;
use std::collections::VecDeque;
use std::time::Duration;

use gpui::component::Root;
use gpui::{App, AppContext as _, AssetSource, Entity, SharedString};
use jake::engine::BootOptions;
use jake::icon;
use jake::launch::{self, LaunchError};
use jake::settings::Settings;
use jake::ui::{Look, MonoFonts, Workspace, actions, writes};

gpui::assets::icon_assets!(
    ExtraIcons,
    [
        ArrowDownToDot,
        ArrowDownToLine,
        ArrowDownWideNarrow,
        ArrowLeft,
        ArrowLeftRight,
        ArrowUpFromDot,
        ArrowUpNarrowWide,
        BookOpen,
        Bot,
        Braces,
        ChartColumn,
        Circle,
        CircleDot,
        CodeXml,
        Combine,
        Database,
        Copy,
        Download,
        Eraser,
        FileCode,
        FolderOpen,
        Funnel,
        GitBranch,
        GitCompare,
        LoaderCircle,
        Maximize2,
        Minimize2,
        Moon,
        PanelRight,
        PanelsTopLeft,
        Pencil,
        Play,
        RedoDot,
        Rewind,
        RotateCcw,
        Route,
        Save,
        Settings2,
        Sigma,
        Square,
        SquareMousePointer,
        Sun,
        Table,
        Trash,
        Undo2,
        Waypoints,
        Workflow,
        Zap,
    ]
);

/// The component library's assets plus the icons jake adds.
struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        match ExtraIcons.load(path)? {
            Some(data) => Ok(Some(data)),
            None => gpui::assets::Assets.load(path),
        }
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        let mut paths = gpui::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        Ok(paths)
    }
}

/// A logger for warnings and errors, or for what `rust_log`, the value of
/// `RUST_LOG`, asks for.
fn logger_for(rust_log: Option<&str>) -> env_logger::Builder {
    let mut logger = env_logger::Builder::new();
    logger.filter_level(log::LevelFilter::Warn);
    match rust_log {
        Some(filters) => {
            logger.parse_filters(filters);
        }
        // nushell's parser logs an error for some unfinished input, which
        // the prompt editor parses on every keystroke to highlight and
        // check it. `nu` prints no logs unless asked, and the transcript
        // already shows the parse errors that matter.
        None => {
            logger.filter_module("nu_parser", log::LevelFilter::Off);
        }
    }
    logger
}

/// jake's logger: `RUST_LOG`'s, less gpui's reports of a window event that
/// arrived after its window closed.
struct Quiet(env_logger::Logger);

impl log::Log for Quiet {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        self.0.enabled(metadata)
    }

    fn log(&self, record: &log::Record) {
        if !for_closed_window(record) {
            self.0.log(record);
        }
    }

    fn flush(&self) {
        self.0.flush();
    }
}

/// Whether `record` is gpui saying that a window whose event it was to
/// handle is gone. A window's close button queues the window's removal,
/// then the window loses focus, which queues telling it so; that runs after
/// the removal and finds no window. Nothing is wrong, but gpui logs it as
/// an error.
fn for_closed_window(record: &log::Record) -> bool {
    // gpui logs these with no target, so only they need formatting.
    record.target().is_empty() && {
        let message = record.args().to_string();
        message.starts_with("handling ") && message.ends_with(": window not found")
    }
}

fn main() {
    // An agent's MCP server: a relay to the running window that writes
    // nothing but the protocol to stdout, so it goes before jake's own
    // console and stream handling.
    if std::env::args_os().nth(1).is_some_and(|arg| arg == "mcp") {
        if let Err(err) = jake::agent::relay() {
            eprintln!("jake mcp: {err}");
            std::process::exit(1);
        }
        return;
    }
    #[cfg(windows)]
    jake::console::attach_hidden();
    let cwd = std::env::current_dir().unwrap_or_default();
    let launched = launch::entries(std::env::args_os().skip(1), &cwd);
    // Before the redirect, which would send it into the transcript.
    if launched == Err(LaunchError::Help) {
        print!("{}", launch::USAGE);
        return;
    }
    // Redirect first, so log messages go to the original stderr and not
    // into the transcript.
    let original_stderr = jake::stdio::redirect();
    let mut logger = logger_for(std::env::var("RUST_LOG").ok().as_deref());
    if let Some(stderr) = original_stderr {
        logger.target(env_logger::Target::Pipe(Box::new(stderr)));
    }
    let logger = logger.build();
    log::set_max_level(logger.filter());
    // It fails only when a logger is already set, and none is yet.
    let _ = log::set_boxed_logger(Box::new(Quiet(logger)));
    let launched = launched.unwrap_or_else(|err| {
        log::error!("{err}");
        std::process::exit(2);
    });
    let settings = Settings::load().unwrap_or_else(|err| {
        log::error!("{err}; using the default settings");
        Settings::default()
    });

    // macOS sends the documents it asks jake to open as file URLs, before
    // the window may exist; they wait here until nushell is ready.
    let (opened_sender, opened) = async_channel::unbounded();
    let application = gpui::application().with_assets(AppAssets);
    application.on_open_urls(move |urls| {
        for url in urls {
            let _ = opened_sender.try_send(url);
        }
    });
    application.run(move |cx: &mut App| {
        gpui::init(cx);
        actions::bind_keys(cx);
        let mono = MonoFonts::installed(&settings.mono_font, cx);
        cx.set_global(Look::new(&settings, false, &mono));
        actions::install_menus(&settings, &mono.choices, cx);
        // Not before the files being saved are written.
        cx.on_action(|_: &actions::Quit, cx| writes::after(cx, |cx| cx.quit()));
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                writes::after(cx, |cx| cx.quit());
            }
        })
        .detach();
        let snapshot = cfg!(feature = "snapshot") && std::env::var_os("JAKE_SNAPSHOT").is_some();
        if !snapshot {
            cx.activate(true);
        }
        #[cfg(target_os = "macos")]
        icon::set_dock_icon();
        // Off the main thread: it reads and maybe writes a few files.
        #[cfg(target_os = "linux")]
        if !snapshot {
            std::thread::spawn(icon::install_desktop_entry);
        }

        // Development snapshots must not write to the user's history.
        let boot = BootOptions {
            use_history: !snapshot,
            ..BootOptions::default()
        };
        let options = jake::ui::window_options(None, !snapshot, cx);
        let workspace = std::rc::Rc::new(std::cell::RefCell::new(None));
        let keep = workspace.clone();
        let opened_window = cx.open_window(options, move |window, cx| {
            let view = cx.new(|cx| {
                Workspace::new(settings, boot, window, cx).unwrap_or_else(|err| {
                    log::error!("could not start nushell: {err}");
                    std::process::exit(1);
                })
            });
            *keep.borrow_mut() = Some(view.clone());
            cx.new(|cx| Root::new(view, window, cx))
        });
        match (opened_window, workspace.borrow_mut().take()) {
            (Ok(_handle), Some(workspace)) => {
                #[cfg(feature = "snapshot")]
                snapshot::start(_handle, workspace.clone(), cx);
                run_launched(workspace, launched, opened, cx);
            }
            (Err(err), _) => {
                log::error!("could not open the window: {err:#}");
                cx.quit();
            }
            (Ok(_), None) => cx.quit(),
        }
    });
}

/// Runs the Entries the command line asked for, then those that open each
/// file the platform asks jake to open, each once nushell is idle.
fn run_launched(
    workspace: Entity<Workspace>,
    launched: Vec<launch::Launched>,
    opened: async_channel::Receiver<String>,
    cx: &mut App,
) {
    cx.spawn(async move |cx| {
        let mut pending = VecDeque::from(launched);
        loop {
            if pending.is_empty() {
                let Ok(url) = opened.recv().await else {
                    break;
                };
                pending.extend(launch::from_url(&url));
                continue;
            }
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            if !workspace.read_with(cx, |workspace, _| workspace.idle()) {
                continue;
            }
            let Some(launched) = pending.pop_front() else {
                continue;
            };
            workspace.update(cx, |workspace, cx| match launched.watched {
                true => workspace.run_watched(launched.source, cx),
                false => {
                    workspace.run(launched.source, cx);
                }
            });
        }
    })
    .detach();
}

/// Saves a picture of the window, for checking the design without a person
/// at the screen: `JAKE_SNAPSHOT=out.png JAKE_SNAPSHOT_RUN=$'ls\nversion'`
/// runs each line as an Entry, saves the window once all have finished, and
/// quits. Built with `--features snapshot`.
///
/// Every function here only runs under that feature, for development.
#[cfg(feature = "snapshot")]
mod snapshot {
    use std::path::PathBuf;
    use std::time::Duration;

    use gpui::component::Root;
    use gpui::test::TestWindowExt as _;
    use gpui::{
        App, AppContext as _, Entity, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
        MouseUpEvent, PlatformInput, ScrollDelta, ScrollEvent, WindowHandle, point, px,
    };
    use jake::ui::Workspace;

    async fn pause(milliseconds: u64, cx: &gpui::AsyncApp) {
        cx.background_executor()
            .timer(Duration::from_millis(milliseconds))
            .await;
    }

    /// With `JAKE_SNAPSHOT_WINDOW=last`, the newest window, such as one a
    /// click opened to branch, which then takes the keys and the picture;
    /// otherwise the first.
    fn newest(first: WindowHandle<Root>, cx: &mut gpui::AsyncApp) -> WindowHandle<Root> {
        std::env::var("JAKE_SNAPSHOT_WINDOW")
            .is_ok_and(|which| which == "last")
            .then(|| cx.update(|cx| cx.windows().last().and_then(|last| last.downcast())))
            .flatten()
            .unwrap_or(first)
    }

    /// Types `JAKE_SNAPSHOT_KEYS`, keystrokes such as `: q enter`, into the
    /// focused view, then gives what they started a moment to finish.
    async fn type_keys(handle: WindowHandle<Root>, cx: &mut gpui::AsyncApp) {
        let Ok(keys) = std::env::var("JAKE_SNAPSHOT_KEYS") else {
            return;
        };
        let handle = newest(handle, cx);
        // `parse` wants text that lives for the whole program.
        for key in keys.leak().split_whitespace() {
            let Ok(keystroke) = gpui::Keystroke::parse(key) else {
                log::error!("not a keystroke: {key}");
                continue;
            };
            let _ = cx.update_window(handle.into(), |_, window, cx| {
                window.dispatch_keystroke(keystroke, cx);
            });
            pause(60, cx).await;
        }
        pause(1200, cx).await;
    }

    /// The `COUNT` comma-separated numbers in `spec`, or `None`, saying so,
    /// when it holds some other count. `name` is the variable it came from.
    fn numbers_in<const COUNT: usize>(name: &str, spec: &str) -> Option<[f32; COUNT]> {
        let numbers: Vec<f32> = spec
            .split(',')
            .filter_map(|number| number.trim().parse().ok())
            .collect();
        let wanted = numbers.try_into().ok();
        if wanted.is_none() {
            log::error!("{name} wants {COUNT} comma-separated numbers, not {spec}");
        }
        wanted
    }

    /// Makes the window the size `JAKE_SNAPSHOT_SIZE` gives, as
    /// `width,height`.
    async fn resize(handle: WindowHandle<Root>, cx: &mut gpui::AsyncApp) {
        let size = std::env::var("JAKE_SNAPSHOT_SIZE")
            .ok()
            .and_then(|spec| numbers_in("JAKE_SNAPSHOT_SIZE", &spec));
        if let Some([width, height]) = size {
            let _ = handle.update(cx, |_, window, _| {
                window.resize(gpui::size(px(width), px(height)));
            });
            pause(300, cx).await;
        }
    }

    /// Scrolls the wheel at a point, as `JAKE_SNAPSHOT_SCROLL` gives it:
    /// `x,y,dx,dy` in window coordinates and pixels, or several such
    /// scrolls as `x,y,dx,dy;x,y,dx,dy`, one gesture. The distance goes in
    /// steps of at most `STEP` pixels with a frame between, as a hand
    /// scrolls, since a list measures rows only as they come near.
    async fn scroll(handle: WindowHandle<Root>, cx: &mut gpui::AsyncApp) {
        const STEP: f32 = 200.;
        let Ok(spec) = std::env::var("JAKE_SNAPSHOT_SCROLL") else {
            return;
        };
        for one in spec.split(';') {
            let Some([x, y, dx, dy]) = numbers_in("JAKE_SNAPSHOT_SCROLL", one) else {
                return;
            };
            let steps = (dx.abs().max(dy.abs()) / STEP).ceil().max(1.);
            let event = PlatformInput::Scroll(ScrollEvent {
                position: point(px(x), px(y)),
                delta: ScrollDelta::Pixels(point(px(dx / steps), px(dy / steps))),
                ..ScrollEvent::default()
            });
            let _ = cx.update_window(handle.into(), |_, window, cx| {
                // `steps` is a whole number of at least one.
                for _ in 0..steps as usize {
                    window.render_frame(cx);
                    window.dispatch_event(event.clone(), cx);
                }
            });
        }
    }

    /// Drags the mouse from one point to another, as `JAKE_SNAPSHOT_DRAG`
    /// gives them: `x1,y1,x2,y2` in window coordinates, with alt held for
    /// `x1,y1,x2,y2,alt`. It moves there in steps, as a hand does, since a
    /// drag starts on the first move and only later ones move what it drags.
    async fn drag(handle: WindowHandle<Root>, cx: &mut gpui::AsyncApp) {
        let Ok(spec) = std::env::var("JAKE_SNAPSHOT_DRAG") else {
            return;
        };
        let (numbers, alt) = match spec.strip_suffix(",alt") {
            Some(numbers) => (numbers, true),
            None => (spec.as_str(), false),
        };
        let Some([x1, y1, x2, y2]) = numbers_in("JAKE_SNAPSHOT_DRAG", numbers) else {
            return;
        };
        let (from, to) = (point(px(x1), px(y1)), point(px(x2), px(y2)));
        let button = MouseButton::Left;
        let modifiers = Modifiers {
            alt,
            ..Modifiers::default()
        };
        let moves = (1..=4).map(|step| {
            PlatformInput::MouseMove(MouseMoveEvent {
                position: from + (to - from) * (step as f32 / 4.),
                pressed_button: Some(button),
                modifiers,
            })
        });
        let down = PlatformInput::MouseDown(MouseDownEvent {
            button,
            position: from,
            modifiers,
            click_count: 1,
            first_mouse: false,
        });
        let up = PlatformInput::MouseUp(MouseUpEvent {
            button,
            position: to,
            modifiers,
            click_count: 1,
        });
        for event in std::iter::once(down).chain(moves).chain([up]) {
            let _ = cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                window.dispatch_event(event, cx);
            });
            pause(60, cx).await;
        }
    }

    /// Clicks at each point the environment variable `name` gives, as
    /// `x,y;x,y` in window coordinates, with the left button or, for
    /// `x,y,right`, the right one; `x,y,hover` only moves the mouse there,
    /// and `x,y,althover` does with alt held. It waits after each for what
    /// it starts.
    async fn clicks(handle: WindowHandle<Root>, name: &str, cx: &mut gpui::AsyncApp) {
        let Ok(spec) = std::env::var(name) else {
            return;
        };
        for click in spec.split(';') {
            let mut parts = click.split(',').map(str::trim);
            let (Some(Ok(x)), Some(Ok(y))) = (
                parts.next().map(str::parse::<f32>),
                parts.next().map(str::parse::<f32>),
            ) else {
                log::error!("JAKE_SNAPSHOT_CLICKS wants points as x,y;x,y, not {spec}");
                return;
            };
            let position = point(px(x), px(y));
            // A click may open a window, such as the Pipeline Designer,
            // which the next click lands in.
            let handle = newest(handle, cx);
            let kind = parts.next();
            let (button, presses) = match kind {
                Some("right") => (MouseButton::Right, 1),
                Some("hover" | "althover") => (MouseButton::Left, 0),
                Some("double") => (MouseButton::Left, 2),
                Some(_) | None => (MouseButton::Left, 1),
            };
            let modifiers = Modifiers {
                alt: kind == Some("althover"),
                ..Modifiers::default()
            };
            let mut events = vec![PlatformInput::MouseMove(MouseMoveEvent {
                position,
                pressed_button: None,
                modifiers,
            })];
            for click_count in 1..=presses {
                events.push(PlatformInput::MouseDown(MouseDownEvent {
                    button,
                    position,
                    modifiers,
                    click_count,
                    first_mouse: false,
                }));
                events.push(PlatformInput::MouseUp(MouseUpEvent {
                    button,
                    position,
                    modifiers,
                    click_count,
                }));
            }
            for event in events {
                let _ = cx.update_window(handle.into(), |_, window, cx| {
                    window.render_frame(cx);
                    window.dispatch_event(event, cx);
                });
            }
            pause(800, cx).await;
        }
    }

    /// Does what the snapshot's environment asks of the mouse and keys.
    async fn interact(handle: WindowHandle<Root>, cx: &mut gpui::AsyncApp) {
        scroll(handle, cx).await;
        // Following the newest window, a click opens the window the drag
        // is for, so the clicks go first.
        if std::env::var("JAKE_SNAPSHOT_WINDOW").is_ok_and(|which| which == "last") {
            clicks(handle, "JAKE_SNAPSHOT_CLICKS", cx).await;
            drag(newest(handle, cx), cx).await;
        } else {
            drag(handle, cx).await;
            clicks(handle, "JAKE_SNAPSHOT_CLICKS", cx).await;
        }
        resize(newest(handle, cx), cx).await;
        type_keys(handle, cx).await;
        // Clicks after the keys, such as on a box after editing another.
        clicks(handle, "JAKE_SNAPSHOT_LATER_CLICKS", cx).await;
    }

    pub fn start(handle: WindowHandle<Root>, workspace: Entity<Workspace>, cx: &mut App) {
        let Some(path) = std::env::var_os("JAKE_SNAPSHOT") else {
            return;
        };
        let script: Vec<String> = std::env::var("JAKE_SNAPSHOT_RUN")
            .unwrap_or_default()
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(str::to_string)
            .collect();
        // With `JAKE_SNAPSHOT_AFTER=ms`, the picture is taken that long
        // after the last line starts, without waiting for it to finish, to
        // show a program that is still running.
        let settle = std::env::var("JAKE_SNAPSHOT_AFTER")
            .ok()
            .and_then(|ms| ms.parse().ok())
            .map(Duration::from_millis);
        // With `JAKE_SNAPSHOT_CLIPBOARD`, what the run copied is saved next
        // to the picture, and the clipboard is put back as it was.
        let saved_clipboard =
            std::env::var_os("JAKE_SNAPSHOT_CLIPBOARD").map(|_| cx.read_from_clipboard());
        // With `JAKE_SNAPSHOT_OPEN=file.jakenb`, that notebook is opened
        // before the first line runs; with `JAKE_SNAPSHOT_SAVE`, the
        // Transcript is saved as a notebook, script, Markdown or text, or
        // its last Block as PNG, as the path's extension says, before the
        // picture is taken.
        let mut open = std::env::var_os("JAKE_SNAPSHOT_OPEN").map(PathBuf::from);
        let save = std::env::var_os("JAKE_SNAPSHOT_SAVE").map(PathBuf::from);
        cx.spawn(async move |cx| {
            let mut script = script.into_iter().peekable();
            loop {
                pause(250, cx).await;
                if !workspace.read_with(cx, |workspace, _| workspace.idle()) {
                    continue;
                }
                if let Some(path) = open.take() {
                    let workspace = workspace.clone();
                    let _ = handle.update(cx, |_, window, cx| {
                        workspace.update(cx, |workspace, cx| {
                            workspace.open_notebook_from(path, window, cx)
                        });
                    });
                    pause(1000, cx).await;
                    continue;
                }
                let Some(source) = script.next() else {
                    break;
                };
                workspace.update(cx, |workspace, cx| workspace.run(source, cx));
                if script.peek().is_none()
                    && let Some(settle) = settle
                {
                    cx.background_executor().timer(settle).await;
                    break;
                }
            }
            // Some Blocks build what they show on their first frame:
            // formatted Markdown over a few kilobytes parses in the
            // background. An unfocused window draws no frame until one is
            // asked for, so draw one now and another once that work lands,
            // as an open window would, before any scroll or click.
            for _ in 0..2 {
                let _ = cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx));
                pause(200, cx).await;
            }
            // With `JAKE_SNAPSHOT_WAIT=ms`, the window waits that long
            // before the clicks and keys, for something outside it, such
            // as an agent, to act.
            if let Some(wait) = std::env::var("JAKE_SNAPSHOT_WAIT")
                .ok()
                .and_then(|ms| ms.parse().ok())
            {
                pause(wait, cx).await;
                for _ in 0..2 {
                    let _ =
                        cx.update_window(handle.into(), |_, window, cx| window.render_frame(cx));
                }
            }
            // With `JAKE_SNAPSHOT_PROMPT`, that text is put in the prompt
            // before the clicks and keys.
            if let Ok(text) = std::env::var("JAKE_SNAPSHOT_PROMPT") {
                let workspace = workspace.clone();
                let _ = handle.update(cx, |_, window, cx| {
                    workspace.update(cx, |workspace, cx| workspace.set_prompt(&text, window, cx));
                });
                pause(300, cx).await;
            }
            interact(handle, cx).await;
            if let Some(path) = save {
                let workspace = workspace.clone();
                let _ = handle.update(cx, |_, window, cx| {
                    workspace.update(cx, |workspace, cx| {
                        match path.extension().and_then(|extension| extension.to_str()) {
                            Some("nu") => workspace.export_script_to(path, window, cx),
                            Some("md") => workspace.export_markdown_to(path, window, cx),
                            Some("txt") => workspace.export_text_to(path, window, cx),
                            Some("png") => workspace.save_png_to(path, window, cx),
                            Some(_) | None => workspace.save_notebook_to(path, window, cx),
                        }
                    });
                });
            }
            pause(900, cx).await;
            let handle = newest(handle, cx);
            // An unfocused window does not redraw on its own; draw a frame
            // with what the transcript holds now, twice so lists settle.
            // `update_window` lends the window without leasing its root
            // view, which drawing needs.
            let _ = cx.update_window(handle.into(), |_, window, cx| {
                window.render_frame(cx);
                window.render_frame(cx);
            });
            let _ = handle.update(cx, |_, window, _| match window.render_to_image() {
                Ok(image) => {
                    if let Err(err) = image.save(&path) {
                        log::error!("could not save the snapshot: {err}");
                    }
                }
                Err(err) => log::error!("could not render the snapshot: {err:#}"),
            });
            if let Some(saved) = saved_clipboard {
                cx.update(|cx| {
                    let copied = cx
                        .read_from_clipboard()
                        .and_then(|item| item.text())
                        .unwrap_or_default();
                    let text_path = std::path::Path::new(&path).with_extension("txt");
                    if let Err(err) = std::fs::write(&text_path, copied) {
                        log::error!("could not save the copied text: {err}");
                    }
                    if let Some(saved) = saved {
                        cx.write_to_clipboard(saved);
                    }
                });
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use log::{Level, Log as _, Metadata};

    const PARSER: &str = "nu_parser::parse_captures_compile";

    fn logs(logger: &env_logger::Logger, target: &str, level: Level) -> bool {
        logger.enabled(&Metadata::builder().target(target).level(level).build())
    }

    #[test]
    fn the_parser_stays_quiet_unless_rust_log_asks() {
        let quiet = logger_for(None).build();
        let asked = logger_for(Some("nu_parser=error")).build();

        assert!(!logs(&quiet, PARSER, Level::Error));
        assert!(logs(&quiet, "jake::ui", Level::Warn));
        assert!(!logs(&quiet, "jake::ui", Level::Info));
        assert!(logs(&asked, PARSER, Level::Error));
    }

    #[test]
    fn only_gpui_reports_of_a_closed_window_are_dropped() {
        let closed = "handling active status change for window WindowId(2v1): window not found";
        let drops = |target: &str, message: &str| {
            for_closed_window(
                &log::Record::builder()
                    .level(Level::Error)
                    .target(target)
                    .args(format_args!("{message}"))
                    .build(),
            )
        };

        assert!(drops("", closed));
        assert!(!drops("jake::ui", closed));
        assert!(!drops("", "could not open the window"));
        assert!(!drops("", "reading the clipboard: window not found"));
    }
}
