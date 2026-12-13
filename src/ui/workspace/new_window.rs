//! Second windows: a new one on a fresh Session, and the window a branch
//! opens in. Each opens a little below and to the right of the window it
//! came from.

use std::path::PathBuf;

use anyhow::Context as _;
use gpui::component::notification::Notification;
use gpui::component::{Root, WindowExt as _};
use gpui::{AppContext as _, Context, Window, point, px};

use super::{Started, Workspace};
use crate::engine::{self, EngineEvent, EngineHandle};

/// How far a second window opens from the window it came from.
const CASCADE: f32 = 32.;

impl Workspace {
    /// Opens a window on a fresh Session that starts as this one did, with
    /// the same startup files, in the folder this one is in now.
    pub(super) fn new_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = PathBuf::from(self.cwd.as_ref());
        let started = engine::spawn(self.boot, false, Some(folder));
        if let Err(err) = self.open_beside(started, window, cx, |_| {}) {
            log::error!("could not open a new window: {err:#}");
            window.push_notification(
                Notification::error(format!("Could not open a new window: {err}")),
                cx,
            );
        }
    }

    /// Opens a second window on the engine `started` gives.
    ///
    /// # Arguments
    ///
    /// * `started` - The engine thread, or why it didn't start.
    /// * `window` - This window, which the new one opens beside.
    /// * `cx` - The view's context.
    /// * `prepare` - Changes the new window's Workspace before it first
    ///   draws, such as adding a note to its Transcript.
    ///
    /// # Errors
    ///
    /// Fails when the engine thread or the window couldn't be started.
    pub(super) fn open_beside(
        &self,
        started: std::io::Result<(EngineHandle, async_channel::Receiver<EngineEvent>)>,
        window: &mut Window,
        cx: &mut Context<Self>,
        prepare: impl FnOnce(&mut Workspace) + 'static,
    ) -> anyhow::Result<()> {
        let (engine, events) = started.context("start nushell")?;
        let started = Started {
            engine,
            events,
            secondary: true,
        };
        let mut bounds = window.bounds();
        bounds.origin += point(px(CASCADE), px(CASCADE));
        let options = crate::ui::window_options(Some(bounds), true, cx);
        let (settings, boot) = (self.settings.clone(), self.boot);
        cx.open_window(options, move |window, cx| {
            let view = cx.new(|cx| {
                let mut workspace = Workspace::with_engine(settings, boot, started, window, cx);
                prepare(&mut workspace);
                workspace
            });
            cx.new(|cx| Root::new(view, window, cx))
        })
        .context("open the window")?;
        Ok(())
    }
}
