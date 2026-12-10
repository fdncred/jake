//! Opening the Scope Panel and keeping it up to date with the Session.

use gpui::{AppContext as _, Context, Entity, Subscription, Task, Window};

use super::{EntryKind, EntryState, Workspace};
use crate::ui::scope::{ScopeEvent, ScopePanel};

/// The Scope Panel while it is open.
pub(super) struct OpenScope {
    panel: Entity<ScopePanel>,
    _subscription: Subscription,
    /// Lists the Session off the UI thread.
    listing: Option<Task<()>>,
}

impl OpenScope {
    /// The panel's view.
    pub(super) fn panel(&self) -> Entity<ScopePanel> {
        self.panel.clone()
    }
}

impl Workspace {
    /// Shows the Scope Panel, or hides it.
    pub(super) fn toggle_scope(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.scope.take().is_none() {
            self.sources = None;
            let panel = cx.new(|cx| ScopePanel::new(window, cx));
            let subscription =
                cx.subscribe_in(&panel, window, |this, _, event: &ScopeEvent, window, cx| {
                    match event {
                        ScopeEvent::Insert(text) => this.caret().update(cx, |editor, cx| {
                            editor.insert(text, window, cx);
                            editor.focus(window, cx);
                        }),
                        ScopeEvent::Close => {
                            this.scope = None;
                            cx.notify();
                        }
                    }
                });
            self.scope = Some(OpenScope {
                panel,
                _subscription: subscription,
                listing: None,
            });
            self.refresh_scope(cx);
        }
        cx.notify();
    }

    /// Lists the Session again for an open Scope Panel, marking what the
    /// last Entry to finish added or changed.
    pub(super) fn refresh_scope(&mut self, cx: &mut Context<Self>) {
        let Some(after) = self.snapshot.clone() else {
            return;
        };
        let last_run = || {
            self.entries
                .iter()
                .rev()
                .filter(|entry| entry.kind == EntryKind::Pipeline)
                .find(|entry| matches!(entry.state, EntryState::Done { .. }))
                .and_then(|entry| entry.snapshot.as_ref())
        };
        // A rewind changes the Session as an Entry does.
        let before = self.before_rewind().or_else(last_run).cloned();
        let Some(open) = self.scope.as_mut() else {
            return;
        };
        let panel = open.panel.clone();
        let items = cx.background_spawn(async move {
            crate::scope::items(
                &after.engine_state,
                &after.stack,
                before
                    .as_ref()
                    .map(|before| (before.engine_state.as_ref(), before.stack.as_ref())),
            )
        });
        // Replacing the task drops a listing still under way.
        open.listing = Some(cx.spawn(async move |_, cx| {
            let items = items.await;
            panel.update(cx, |panel, cx| panel.set_items(items, cx));
        }));
    }
}
