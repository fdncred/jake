//! The card under an Entry that failed as bash, with the Nushell for it.

use gpui::assets::IconName;
use gpui::{
    AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement, Styled, div, px,
};

use super::{Entry, Workspace};
use crate::engine::Snapshot;
use crate::ui::editor::highlight_lines;
use crate::ui::{Look, MonoText as _, icon_button};

impl Workspace {
    /// Works out the Nushell for an Entry that failed, when what failed is
    /// bash that Nushell writes another way.
    ///
    /// # Arguments
    ///
    /// * `index` - The Entry's place.
    /// * `snapshot` - The Session it ran on.
    pub(super) fn offer_nushell(&mut self, index: usize, snapshot: &Snapshot) {
        let entry = &mut self.entries[index];
        entry.bash = crate::bash::rewrite(&snapshot.engine_state, &entry.source_text)
            .map(|code| (code.clone().into(), highlight_lines(snapshot, &code)));
    }

    /// The card that offers an Entry's bash as Nushell: the code, and a
    /// button that puts it in the prompt without running it.
    pub(super) fn bash_card(&self, entry: &Entry, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (code, lines) = entry.bash.clone()?;
        let id = entry.id;
        let look = cx.global::<Look>();
        let palette = &look.palette;
        let put = icon_button(("bash-put", id.0), IconName::ArrowUp)
            .label("Put in Prompt")
            .tooltip("Put this in the prompt, where Enter runs it")
            .on_click(cx.listener(move |this, _, window, cx| this.set_prompt(&code, window, cx)));
        Some(
            div()
                .id(("bash", id.0))
                .flex()
                .items_center()
                .gap_3()
                .px_3()
                .py_2()
                .rounded(px(8.))
                .border_1()
                .border_color(palette.border)
                .bg(palette.surface)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_color(palette.muted)
                                .child("Written for bash? In Nushell it is"),
                        )
                        .child(div().mono_text(look).child(self.render_lines(
                            format!("bash{}", id.0),
                            &lines,
                            look,
                        ))),
                )
                .child(put)
                .into_any_element(),
        )
    }
}
