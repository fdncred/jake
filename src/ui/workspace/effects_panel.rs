//! The Effects button on an Entry and above the Prompt Editor, and the
//! Effects panel each opens: what running the pipeline would change outside
//! jake, found by an Effect Probe without changing it.

use gpui::component::button::{Button, ButtonVariants as _};
use gpui::component::{Icon, Selectable as _, Sizable as _};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement,
    ParentElement, StatefulInteractiveElement as _, Styled, Window, div,
};

use super::Workspace;
use crate::model::EntryId;
use crate::ui::effects::{EffectsEvent, EffectsView};

/// The most of the window's height the Effects panel above the Prompt
/// Editor takes before it scrolls.
const PROMPT_PANEL_SHARE: f32 = 0.45;

impl Workspace {
    /// An Effects panel for `source` on the Session as it is now, which
    /// tells the workspace when it closes or changes height.
    pub(super) fn effects_view(
        &self,
        source: String,
        on_close: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        entry: Option<EntryId>,
        cx: &mut Context<Self>,
    ) -> Option<Entity<EffectsView>> {
        let snapshot = self.snapshot.clone()?;
        let ids = self.local_ids.clone();
        let view = cx.new(|cx| EffectsView::new(snapshot, source, ids, cx));
        cx.subscribe(&view, move |this, _, event: &EffectsEvent, cx| {
            match event {
                EffectsEvent::Close => on_close(this, cx),
                EffectsEvent::Resized => {}
            }
            match entry {
                Some(entry) => this.remeasure(entry),
                None => cx.notify(),
            }
        })
        .detach();
        Some(view)
    }

    /// Opens or closes the Effects panel under an Entry, which shows what
    /// running it again would change.
    pub(super) fn toggle_entry_effects(&mut self, entry: EntryId, cx: &mut Context<Self>) {
        let Some(index) = self.position(entry) else {
            return;
        };
        if self.entries[index].effects.take().is_none() {
            let source = self.entries[index].source_text.to_string();
            self.entries[index].effects = self.effects_view(
                source,
                move |this, cx| this.toggle_entry_effects(entry, cx),
                Some(entry),
                cx,
            );
        }
        self.remeasure(entry);
        cx.notify();
    }

    /// Opens or closes the Effects panel above the Prompt Editor, for the
    /// pipeline being typed.
    pub(super) fn toggle_prompt_effects(&mut self, cx: &mut Context<Self>) {
        if self.prompt_effects.take().is_none() {
            let source = self.editor.read(cx).text(cx);
            self.prompt_effects =
                self.effects_view(source, |this, cx| this.toggle_prompt_effects(cx), None, cx);
        }
        cx.notify();
    }

    /// The Effects button on an Entry whose pipeline changes things outside
    /// jake, such as files.
    pub(super) fn effects_button(
        &self,
        entry: EntryId,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let shown = &self.entries[self.position(entry)?];
        (shown.has_effects && !matches!(shown.state, super::EntryState::Running(_))).then(|| {
            Button::new(("effects", entry.0))
                .ghost()
                .xsmall()
                .icon(Icon::new(gpui::assets::IconName::Zap))
                .label("Effects")
                .selected(shown.effects.is_some())
                .tooltip("Show what running it again would change, without changing anything")
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_entry_effects(entry, cx)))
                .into_any_element()
        })
    }

    /// The Effects button above the Prompt Editor, for a pipeline being
    /// typed that changes things outside jake, and its panel when open.
    pub(super) fn prompt_effects_row(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.prompt_has_effects && self.prompt_effects.is_none() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div().flex().child(
                        Button::new("prompt-effects")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(gpui::assets::IconName::Zap))
                            .label("Effects")
                            .selected(self.prompt_effects.is_some())
                            .tooltip(
                                "Show what this pipeline would change outside jake, without \
                             changing anything",
                            )
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_prompt_effects(cx))),
                    ),
                )
                .children(self.prompt_effects.clone().map(|panel| {
                    // The panel sits above the Prompt Editor, so it takes
                    // its room from the Transcript; past a share of the
                    // window it scrolls instead.
                    div()
                        .id("prompt-effects")
                        .max_h(window.viewport_size().height * PROMPT_PANEL_SHARE)
                        .overflow_y_scroll()
                        .child(panel)
                }))
                .into_any_element(),
        )
    }
}
