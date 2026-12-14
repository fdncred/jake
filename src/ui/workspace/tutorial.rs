//! Opening the tutorial beside the window, doing what its lessons ask here,
//! and checking the results of Entries against its exercises.

use anyhow::Context as _;
use gpui::component::WindowExt as _;
use gpui::component::notification::Notification;
use gpui::{AppContext as _, Context, Window};
use nu_protocol::{Span, Value};

use super::Workspace;
use crate::engine::Status;
use crate::model::EntryId;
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

    /// Marks the tutorial's open exercises solved whose answers give what an
    /// Entry that went well gave. Each answer runs off the UI thread on a
    /// copy of the Session the Entry ran on.
    ///
    /// # Arguments
    ///
    /// * `entry` - The Entry that finished.
    /// * `status` - How it finished.
    /// * `cx` - The view's context.
    pub(super) fn check_exercises(
        &mut self,
        entry: EntryId,
        status: Status,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.tutorial.as_ref().and_then(|(_, view)| view.upgrade()) else {
            return;
        };
        let Some(index) = self.position(entry).filter(|_| status == Status::Done) else {
            return;
        };
        let (Some(result), Some(snapshot)) = (
            self.result_value(index, cx),
            self.entries[index].snapshot.clone(),
        ) else {
            return;
        };
        let (title, open) = view.read(cx).open_exercises();
        if open.is_empty() {
            return;
        }
        let checking = cx.background_spawn(async move {
            open.into_iter()
                .filter(|(_, answer)| {
                    crate::copy::eval_value(&snapshot, Value::nothing(Span::unknown()), answer)
                        .is_ok_and(|expected| expected == *result)
                })
                .map(|(number, _)| number)
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |_, cx| {
            let solved = checking.await;
            if !solved.is_empty() {
                view.update(cx, |view, cx| view.solve(&title, &solved, cx));
            }
        })
        .detach();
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
