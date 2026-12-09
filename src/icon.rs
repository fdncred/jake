//! jake's icon on each platform. Windows reads it from the executable, where
//! `build.rs` embeds it. macOS and Linux get it here, at startup.

/// The app id the window reports. Wayland and X11 match it to `jake.desktop`,
/// the desktop entry [`install_desktop_entry`] writes, to find the icon.
pub const APP_ID: &str = "jake";

/// Sets the icon of the Dock tile and the app switcher. jake runs as a bare
/// binary rather than an app bundle, so macOS would otherwise show its
/// generic executable icon.
#[cfg(target_os = "macos")]
pub fn set_dock_icon() {
    use objc2::{AllocAnyThread as _, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    // AppKit may only be called on the main thread; the marker proves it is.
    let Some(main_thread) = MainThreadMarker::new() else {
        log::warn!("jake's Dock icon can only be set on the main thread");
        return;
    };
    // `include_bytes!` builds the PNG into the binary at compile time.
    let data = NSData::with_bytes(include_bytes!("../assets/icon/jake-macos.png"));
    let Some(image) = NSImage::initWithData(NSImage::alloc(), &data) else {
        log::warn!("could not read jake's Dock icon");
        return;
    };
    let app = NSApplication::sharedApplication(main_thread);
    // SAFETY: the binding's only stated condition is that AppKit might not
    // accept `None`, and this passes an image.
    unsafe { app.setApplicationIconImage(Some(&image)) };
}

/// The X11 window icon, or `None` if it cannot be decoded. Wayland has no
/// window icon: it shows the icon of the desktop entry matching [`APP_ID`].
#[cfg(target_os = "linux")]
pub fn window_icon() -> Option<std::sync::Arc<image::RgbaImage>> {
    image::load_from_memory_with_format(desktop::ICON_128, image::ImageFormat::Png)
        .map(|icon| std::sync::Arc::new(icon.into_rgba8()))
        .inspect_err(|err| log::warn!("could not read jake's window icon: {err}"))
        .ok()
}

/// Writes `jake.desktop` and jake's icons under the user's data directory
/// (`$XDG_DATA_HOME`, else `~/.local/share`), so that launchers list jake and
/// Wayland shows its icon. Files that already hold the right bytes are left
/// alone, so this writes only on the first launch, after an update changes
/// the icon, or when jake runs from a different path. Failures are logged:
/// jake runs the same without its desktop entry.
#[cfg(target_os = "linux")]
pub fn install_desktop_entry() {
    let Some(data_dir) = dirs::data_dir() else {
        log::warn!("no data directory, so jake's desktop entry was not installed");
        return;
    };
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => {
            log::warn!("could not find jake's own path for its desktop entry: {err}");
            return;
        }
    };
    if let Err(err) = desktop::install(&data_dir, &exe) {
        log::warn!(
            "could not install jake's desktop entry in {}: {err}",
            data_dir.display()
        );
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use objc2::AllocAnyThread as _;
    use objc2_app_kit::NSImage;
    use objc2_foundation::NSData;

    #[test]
    fn appkit_reads_the_dock_icon_at_full_size() {
        let data = NSData::with_bytes(include_bytes!("../assets/icon/jake-macos.png"));

        let image = NSImage::initWithData(NSImage::alloc(), &data).expect("a PNG AppKit reads");

        let size = image.size();
        assert_eq!((size.width, size.height), (512.0, 512.0));
    }
}

// `cfg(test)` compiles this on every platform for its tests, while only
// Linux builds of jake use it.
#[cfg(any(target_os = "linux", test))]
mod desktop {
    use std::{fs, io, path::Path};

    use super::APP_ID;

    /// The 128 px icon, which is also the X11 window icon.
    pub(super) const ICON_128: &[u8] = include_bytes!("../assets/icon/jake-128.png");

    /// The icons, by their path under the data directory. The hicolor theme
    /// is the one every icon theme falls back to.
    const ICONS: [(&str, &[u8]); 4] = [
        (
            "icons/hicolor/scalable/apps/jake.svg",
            include_bytes!("../assets/icon/jake.svg"),
        ),
        (
            "icons/hicolor/48x48/apps/jake.png",
            include_bytes!("../assets/icon/jake-48.png"),
        ),
        ("icons/hicolor/128x128/apps/jake.png", ICON_128),
        (
            "icons/hicolor/256x256/apps/jake.png",
            include_bytes!("../assets/icon/jake-256.png"),
        ),
    ];

    const ENTRY_PATH: &str = "applications/jake.desktop";

    /// Writes the icons, then the desktop entry that runs `exe`, under
    /// `data_dir`, skipping files whose bytes are already right.
    ///
    /// # Returns
    ///
    /// How many files it wrote.
    ///
    /// # Errors
    ///
    /// An `InvalidInput` error if `exe` cannot be written in a desktop entry,
    /// or the error of the first directory or file that could not be written.
    pub(super) fn install(data_dir: &Path, exe: &Path) -> io::Result<usize> {
        let entry = entry(exe).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} cannot be written in a desktop entry", exe.display()),
            )
        })?;
        // The entry goes last, so a launcher that sees it finds the icon too.
        let files = ICONS.into_iter().chain([(ENTRY_PATH, entry.as_bytes())]);
        let mut written = 0;
        for (relative, bytes) in files {
            let path = data_dir.join(relative);
            if fs::read(&path).is_ok_and(|old| old == bytes) {
                continue;
            }
            if let Some(dir) = path.parent() {
                fs::create_dir_all(dir)?;
            }
            fs::write(&path, bytes)?;
            written += 1;
        }
        Ok(written)
    }

    /// The data formats jake offers to open from a file manager, which pass
    /// the file as its argument.
    const DATA_TYPES: &str = "text/csv;text/tab-separated-values;application/json;\
                              application/x-ndjson;application/yaml;application/x-yaml;\
                              application/toml;application/xml;text/xml;\
                              application/vnd.openxmlformats-officedocument.spreadsheetml.sheet;\
                              application/vnd.oasis.opendocument.spreadsheet;\
                              application/vnd.sqlite3;application/x-sqlite3;";

    /// The desktop entry that runs `exe`, or `None` if the path is not UTF-8
    /// or holds control characters, which an entry cannot carry.
    fn entry(exe: &Path) -> Option<String> {
        let exe = exe.to_str()?;
        if exe.chars().any(char::is_control) {
            return None;
        }
        let mut quoted = String::with_capacity(exe.len() + 2);
        quoted.push('"');
        for ch in exe.chars() {
            match ch {
                // Inside quotes these take a backslash, and since a desktop
                // entry's values unescape `\\` first, that backslash doubles.
                '"' | '`' | '$' => {
                    quoted.push_str(r"\\");
                    quoted.push(ch);
                }
                '\\' => quoted.push_str(r"\\\\"),
                // `%` starts a field code such as `%f`.
                '%' => quoted.push_str("%%"),
                _ => quoted.push(ch),
            }
        }
        quoted.push('"');
        Some(format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=jake\n\
             GenericName=Nushell REPL\n\
             Comment=A graphical Nushell REPL\n\
             Exec={quoted} %f\n\
             Icon={APP_ID}\n\
             Terminal=false\n\
             Categories=Development;Utility;\n\
             MimeType={DATA_TYPES}\n\
             StartupWMClass={APP_ID}\n"
        ))
    }

    #[cfg(test)]
    mod tests {
        use std::path::PathBuf;

        use super::*;

        /// A fresh directory under the system's temporary directory.
        fn scratch(name: &str) -> PathBuf {
            let dir = std::env::temp_dir()
                .join(format!("jake-desktop-test-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            dir
        }

        #[test]
        fn the_window_icon_decodes_at_128_pixels() {
            let icon = image::load_from_memory_with_format(ICON_128, image::ImageFormat::Png)
                .expect("a PNG");

            assert_eq!((icon.width(), icon.height()), (128, 128));
        }

        #[test]
        fn the_entry_runs_jake_with_its_icon() {
            let entry = entry(Path::new("/home/me/.cargo/bin/jake")).expect("a plain path");

            assert!(entry.starts_with("[Desktop Entry]\n"));
            assert!(entry.contains("\nExec=\"/home/me/.cargo/bin/jake\" %f\n"));
            assert!(entry.contains("\nMimeType=text/csv;"));
            assert!(entry.contains("\nIcon=jake\n"));
            assert!(entry.contains("\nStartupWMClass=jake\n"));
        }

        #[test]
        fn the_exec_line_escapes_what_a_launcher_would_read_specially() {
            let entry = entry(Path::new(r#"/opt/my "apps"/$jake`s/100%\jake"#)).expect("utf-8");

            let exec = entry
                .lines()
                .find(|line| line.starts_with("Exec="))
                .expect("Exec");
            assert_eq!(
                exec,
                r#"Exec="/opt/my \\"apps\\"/\\$jake\\`s/100%%\\\\jake" %f"#
            );
        }

        #[test]
        fn a_path_with_a_control_character_gets_no_entry() {
            assert_eq!(entry(Path::new("/opt/ja\nke")), None);
        }

        #[test]
        fn installing_writes_the_icons_and_entry_once() {
            let dir = scratch("once");
            let exe = Path::new("/usr/local/bin/jake");

            let first = install(&dir, exe).expect("first install");
            let second = install(&dir, exe).expect("second install");

            assert_eq!(first, ICONS.len() + 1);
            assert_eq!(second, 0);
            let written = fs::read(dir.join("icons/hicolor/128x128/apps/jake.png")).expect("icon");
            assert_eq!(written, ICON_128);
            let _ = fs::remove_dir_all(&dir);
        }

        #[test]
        fn moving_jake_rewrites_only_the_entry() {
            let dir = scratch("moved");
            install(&dir, Path::new("/usr/local/bin/jake")).expect("first install");

            let rewritten = install(&dir, Path::new("/opt/jake/jake")).expect("after a move");

            assert_eq!(rewritten, 1);
            let entry = fs::read_to_string(dir.join(ENTRY_PATH)).expect("entry");
            assert!(entry.contains("\nExec=\"/opt/jake/jake\" %f\n"));
            let _ = fs::remove_dir_all(&dir);
        }
    }
}
