//! Opening History Search over the window and taking what it chose.

use gpui::{AnyElement, AppContext as _, Context, Entity, Focusable as _, Subscription, Window};

use super::Workspace;
use super::command_search::over_window;
use crate::ui::history_search::{HistorySearch, HistorySearchEvent};

/// History Search while it is open.
pub(super) struct OpenHistorySearch {
    view: Entity<HistorySearch>,
    _subscription: Subscription,
}

impl Workspace {
    /// Opens History Search on what the prompt holds, or closes it when it
    /// is open.
    pub(super) fn toggle_history_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.history_search.is_some() {
            self.close_history_search(window, cx);
            return;
        }
        let history = self.editor.read(cx).history();
        let query = self.caret().read(cx).text(cx);
        let (cwd, snapshot) = (self.cwd.to_string(), self.snapshot.clone());
        let view = cx.new(|cx| HistorySearch::new(history, &query, cwd, snapshot, window, cx));
        let subscription = cx.subscribe_in(
            &view,
            window,
            |this, _, event: &HistorySearchEvent, window, cx| {
                if let HistorySearchEvent::Chosen(command) = event {
                    this.caret()
                        .update(cx, |editor, cx| editor.set_text(command, window, cx));
                }
                this.close_history_search(window, cx);
            },
        );
        window.focus(&view.focus_handle(cx), cx);
        self.history_search = Some(OpenHistorySearch {
            view,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn close_history_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history_search = None;
        self.caret()
            .update(cx, |editor, cx| editor.focus(window, cx));
        cx.notify();
    }

    /// History Search over a dimmed window, which a click outside closes.
    pub(super) fn render_history_search(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.history_search.as_ref()?;
        Some(over_window(open.view.clone(), cx, |this, window, cx| {
            this.close_history_search(window, cx)
        }))
    }
}
