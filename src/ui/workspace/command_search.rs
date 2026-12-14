//! Opening Command Search over the window and taking what it chose.

use gpui::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement, Styled, Subscription, Window, div, hsla, px,
};

use super::Workspace;
use crate::ui::command_search::{CommandSearch, SearchEvent};

/// Command Search while it is open.
pub(super) struct OpenSearch {
    view: Entity<CommandSearch>,
    _subscription: Subscription,
}

impl Workspace {
    /// Opens Command Search, or closes it when it is open.
    pub(super) fn toggle_command_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.command_search.is_some() {
            self.close_command_search(window, cx);
            return;
        }
        let Some(snapshot) = self.snapshot.as_ref() else {
            return;
        };
        let commands = crate::help::commands(&snapshot.engine_state);
        let view = cx.new(|cx| CommandSearch::new(commands, window, cx));
        let subscription =
            cx.subscribe_in(&view, window, |this, _, event: &SearchEvent, window, cx| {
                if let SearchEvent::Chosen(name) = event {
                    this.caret()
                        .update(cx, |editor, cx| editor.insert_command(name, window, cx));
                }
                this.close_command_search(window, cx);
            });
        window.focus(&view.focus_handle(cx), cx);
        self.command_search = Some(OpenSearch {
            view,
            _subscription: subscription,
        });
        cx.notify();
    }

    fn close_command_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.command_search = None;
        self.caret()
            .update(cx, |editor, cx| editor.focus(window, cx));
        cx.notify();
    }

    /// Command Search over a dimmed window, which a click outside closes.
    pub(super) fn render_command_search(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.command_search.as_ref()?;
        Some(over_window(open.view.clone(), cx, |this, window, cx| {
            this.close_command_search(window, cx)
        }))
    }
}

/// `popup` near the top of a dimmed window, where a click outside it calls
/// `close`.
pub(super) fn over_window(
    popup: impl IntoElement,
    cx: &mut Context<Workspace>,
    close: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) -> AnyElement {
    div()
        .absolute()
        .inset_0()
        .flex()
        .justify_center()
        .items_start()
        .pt(px(72.))
        .bg(hsla(0., 0., 0., 0.3))
        // Nothing behind it takes the mouse, so a scroll in the list
        // scrolls only the list, not the Transcript under it.
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, window, cx| close(this, window, cx)),
        )
        .child(popup)
        .into_any_element()
}
