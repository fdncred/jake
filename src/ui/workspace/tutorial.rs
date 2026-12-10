//! Opening the tutorial beside the window, and doing what its lessons ask
//! here.

use anyhow::Context as _;
use gpui::component::WindowExt as _;
use gpui::component::notification::Notification;
use gpui::{Context, Window};

use super::Workspace;
use crate::refine::nu_quote;
use crate::tutorial;
use crate::ui::tutorial::TutorialEvent;

impl Workspace {
    /// Opens the tutorial beside this window, or brings it forward when it
    /// is open already.
    pub(super) fn open_tutorial(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.tutorial.as_ref().is_some_and(|(open, _)| {
            open.update(cx, |_, window, _| window.activate_window())
                .is_ok()
        });
        if shown {
            return;
        }
        match crate::ui::tutorial::open(self.snapshot.clone(), window, cx) {
            Ok((opened, view)) => {
                self.tutorial = Some((opened, view.downgrade()));
                cx.subscribe_in(&view, window, |this, _, event, window, cx| {
                    match event {
                        TutorialEvent::Try(source) => {
                            this.leave_agent_call();
                            this.set_prompt(source, window, cx);
                            cx.notify();
                        }
                        TutorialEvent::SetUp => this.set_up_practice(window, cx),
                    }
                    window.activate_window();
                })
                .detach();
            }
            Err(err) => {
                log::error!("could not open the tutorial: {err:#}");
                window.push_notification(Notification::error(err.to_string()), cx);
            }
        }
    }

    /// Writes the tutorial's practice files afresh, and moves the Session to
    /// their folder in an Entry of its own.
    fn set_up_practice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folder = tutorial::folder()
            .context("This system has no folder for the practice files")
            .and_then(|folder| {
                tutorial::set_up(&folder)
                    .with_context(|| format!("Could not set up {}", folder.display()))?;
                Ok(folder)
            });
        match folder {
            Ok(folder) => {
                self.run(format!("cd {}", nu_quote(&folder)), cx);
            }
            Err(err) => {
                log::error!("{err:#}");
                window.push_notification(Notification::error(format!("{err:#}")), cx);
            }
        }
    }
}
