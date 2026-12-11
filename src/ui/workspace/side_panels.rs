//! Opening the panels beside the Transcript and keeping the ones showing up
//! to date with the Session.

use std::path::PathBuf;

use gpui::{AppContext as _, Context, Entity, Subscription, Task, Window};

use super::{EntryKind, EntryState, Workspace};
use crate::sources::{self, Cache, Scan};
use crate::ui::scope::ScopeEvent;
use crate::ui::side::{SideEvent, SidePane, SidePanels};
use crate::ui::sources::SourcesEvent;

/// The panels beside the Transcript, and what fills them.
pub(super) struct Side {
    panels: Entity<SidePanels>,
    /// Lists the Session for the Scope Panel off the UI thread.
    listing: Option<Task<()>>,
    reads: Reads<Cache>,
    scanning: Option<Task<()>>,
    /// Whether the person allowed asking polars for dataframes' columns.
    read_frames: bool,
    _subscriptions: [Subscription; 4],
}

impl Side {
    /// The panels, where they were last left, for the Workspace being made.
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let panels = cx.new(|cx| SidePanels::new(window, cx));
        let (scope, sources) = {
            let panels = panels.read(cx);
            (panels.scope().clone(), panels.sources().clone())
        };
        let subscriptions = [
            // The toolbar shows which panels are open, and the Transcript
            // takes the room they leave.
            cx.observe(&panels, |_, _, cx| cx.notify()),
            cx.subscribe_in(&panels, window, |this, _, event, window, cx| match event {
                // Gives it back to the editor typed in last.
                SideEvent::KeyboardFree => this
                    .caret()
                    .update(cx, |editor, cx| editor.focus(window, cx)),
            }),
            cx.subscribe_in(&scope, window, |this, _, event, window, cx| match event {
                ScopeEvent::Insert(text) => this.insert_at_caret(text, window, cx),
            }),
            cx.subscribe_in(&sources, window, |this, _, event, window, cx| match event {
                SourcesEvent::Insert(text) => this.insert_at_caret(text, window, cx),
                SourcesEvent::ReadFrames => {
                    this.side.read_frames = true;
                    this.refresh_sources(cx);
                }
            }),
        ];
        Self {
            panels,
            listing: None,
            reads: Reads::default(),
            scanning: None,
            read_frames: false,
            _subscriptions: subscriptions,
        }
    }

    /// The panels' view.
    pub(super) fn panels(&self) -> &Entity<SidePanels> {
        &self.panels
    }
}

/// What scans for the Sources Panel read, which the next scan reuses so it
/// reads only what changed. One scan at a time holds it, so two never read
/// the same file. Generic so tests can lend something simpler than a
/// [`Cache`].
struct Reads<C> {
    /// `None` while a scan holds it.
    cache: Option<C>,
    /// Whether a scan was asked for while one held it, which another scan
    /// should see.
    stale: bool,
    /// Whether what the scan under way read is to be forgotten when it
    /// gives it back.
    forgotten: bool,
}

impl<C: Default> Default for Reads<C> {
    fn default() -> Self {
        Self {
            cache: Some(C::default()),
            stale: false,
            forgotten: false,
        }
    }
}

impl<C: Default> Reads<C> {
    /// Lends the cache to a scan about to start, or `None` while another
    /// has it, which then scans again when it is done.
    fn lend(&mut self) -> Option<C> {
        let cache = self.cache.take();
        self.stale = cache.is_none();
        cache
    }

    /// Takes the cache back from a scan that has ended, and returns whether
    /// to scan again.
    fn give_back(&mut self, cache: C) -> bool {
        self.cache = Some(match std::mem::take(&mut self.forgotten) {
            true => C::default(),
            false => cache,
        });
        std::mem::take(&mut self.stale)
    }

    /// Forgets what scans have read, so the next reads it all again.
    fn forget(&mut self) {
        match self.cache {
            Some(_) => self.cache = Some(C::default()),
            None => self.forgotten = true,
        }
    }
}

impl Workspace {
    fn insert_at_caret(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.caret().update(cx, |editor, cx| {
            editor.insert(text, window, cx);
            editor.focus(window, cx);
        });
    }

    /// Hides a panel beside the Transcript, or shows it in front.
    pub(super) fn toggle_panel(
        &mut self,
        pane: SidePane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panels = self.side.panels.clone();
        let sources_shown = panels.read(cx).is_shown(SidePane::Sources, cx);
        // Closing the Sources Panel takes back the leave to ask polars.
        self.side.read_frames &= sources_shown;
        if pane == SidePane::Sources && !sources_shown {
            // Opening it reads everything again, so a file that couldn't be
            // read before gets another try.
            self.side.reads.forget();
        }
        panels.update(cx, |panels, cx| panels.toggle(pane, window, cx));
        self.refresh_panels(cx);
    }

    /// Brings the panels showing up to date with the Session.
    pub(super) fn refresh_panels(&mut self, cx: &mut Context<Self>) {
        self.refresh_scope(cx);
        self.refresh_sources(cx);
        self.refresh_loaded(cx);
    }

    /// Lists the Session again for the Scope Panel, marking what the last
    /// Entry to finish added or changed.
    fn refresh_scope(&mut self, cx: &mut Context<Self>) {
        let panels = self.side.panels.read(cx);
        let Some(after) = self.snapshot.clone() else {
            return;
        };
        if !panels.is_shown(SidePane::Scope, cx) {
            return;
        }
        let panel = panels.scope().clone();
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
        self.side.listing = Some(cx.spawn(async move |_, cx| {
            let items = items.await;
            panel.update(cx, |panel, cx| panel.set_items(items, cx));
        }));
    }

    /// Scans again for the Sources Panel, as an Entry may have written a
    /// file, changed directory or made a dataframe.
    fn refresh_sources(&mut self, cx: &mut Context<Self>) {
        let panels = self.side.panels.read(cx);
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        if !panels.is_shown(SidePane::Sources, cx) {
            return;
        }
        let panel = panels.sources().clone();
        let Some(mut cache) = self.side.reads.lend() else {
            return;
        };
        let scan = Scan {
            cwd: PathBuf::from(self.cwd.as_ref()),
            snapshot,
            read_frames: self.side.read_frames,
        };
        let scanning = cx.background_spawn(async move {
            let listing = sources::scan(&scan, &mut cache);
            (listing, cache)
        });
        self.side.scanning = Some(cx.spawn(async move |this, cx| {
            let (listing, cache) = scanning.await;
            panel.update(cx, |panel, cx| panel.set_listing(listing, cx));
            let _ = this.update(cx, |this, cx| {
                if this.side.reads.give_back(cache) {
                    this.refresh_sources(cx);
                }
            });
        }));
    }

    /// Lists again what nushell has loaded, as every Entry adds its source
    /// and may load more.
    fn refresh_loaded(&mut self, cx: &mut Context<Self>) {
        let panels = self.side.panels.read(cx);
        // The source picked in the Loaded Files Panel can show without it.
        let shown = [SidePane::Loaded, SidePane::Code]
            .iter()
            .any(|pane| panels.is_shown(*pane, cx));
        let Some(snapshot) = self.snapshot.clone().filter(|_| shown) else {
            return;
        };
        let panel = panels.loaded().clone();
        panel.update(cx, |panel, cx| panel.refresh(snapshot, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scan_asked_for_during_another_runs_after_it() {
        let mut reads = Reads::<Vec<u8>>::default();
        let mut first = reads.lend().expect("the cache is there");
        first.push(1);

        assert_eq!(reads.lend(), None);
        assert!(reads.give_back(first));

        let second = reads.lend().expect("the cache is back");
        assert_eq!(second, [1]);
        assert!(!reads.give_back(second));
    }

    #[test]
    fn forgetting_empties_the_cache_even_while_it_is_lent() {
        let mut reads = Reads::<Vec<u8>>::default();
        let mut lent = reads.lend().expect("the cache is there");
        lent.push(1);

        reads.forget();
        reads.give_back(lent);
        assert_eq!(reads.lend(), Some(Vec::new()));

        reads.give_back(vec![2]);
        reads.forget();
        assert_eq!(reads.lend(), Some(Vec::new()));
    }
}

/// Tests that draw a window, which need gpui's test platform.
#[cfg(all(test, feature = "snapshot"))]
mod window_tests {
    use std::time::Duration;

    use gpui::component::Root;
    use gpui::{Modifiers, TestAppContext, VisualTestContext, point, px};

    use super::*;
    use crate::engine::BootOptions;
    use crate::settings::Settings;
    use crate::ui::actions;

    /// A window with the Loaded Files Panel open, once nushell has started.
    fn open(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        // Nushell starts on a thread gpui's test clock doesn't know about.
        cx.executor().allow_parking();
        cx.update(|cx| {
            gpui::init(cx);
            actions::bind_keys(cx);
        });
        let boot = BootOptions {
            load_user_config: false,
            load_std_lib: false,
            use_history: false,
        };
        let mut workspace = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let made = cx.new(|cx| {
                Workspace::new(Settings::default(), boot, window, cx).expect("an engine thread")
            });
            workspace = Some(made.clone());
            Root::new(made, window, cx)
        });
        let workspace = workspace.expect("the window makes one");
        // A window without the keyboard never says where in it the focus is.
        cx.update(|window, _| window.activate_window());
        let started = (0..2000).any(|_| {
            std::thread::sleep(Duration::from_millis(5));
            cx.run_until_parked();
            cx.read(|cx| workspace.read(cx).idle())
        });
        assert!(started, "nushell didn't start");
        cx.update(|window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.toggle_panel(SidePane::Loaded, window, cx);
            });
        });
        cx.run_until_parked();
        (workspace, cx)
    }

    #[gpui::test]
    fn typing_reaches_the_prompt_after_a_click_anywhere_but_the_filter(cx: &mut TestAppContext) {
        let (workspace, cx) = open(cx);
        let size = cx.update(|window, _| window.viewport_size());
        let typed = |cx: &VisualTestContext| {
            cx.read(|cx| {
                let workspace = workspace.read(cx);
                let loaded = workspace.side.panels.read(cx).loaded().read(cx);
                let (filter, rows) = loaded.filtered(cx);
                (workspace.editor.read(cx).text(cx), filter, rows)
            })
        };
        let (_, _, all_rows) = typed(cx);

        // Down the panel and the Code pane a row opens under it, over the
        // tabs first and then clear of them.
        let spots = [380., 200.]
            .into_iter()
            .flat_map(|x| (46..1040).step_by(7).map(move |y| (x, y as f32)))
            // The field's own padding shows it focused but takes no text.
            .filter(|&(x, y)| x != 380. || !(110. ..150.).contains(&y));
        for (x, y) in spots {
            let (prompt, filter, _) = typed(cx);

            cx.simulate_click(point(size.width - px(x), px(y)), Modifiers::none());
            cx.run_until_parked();
            cx.simulate_input("z");
            cx.run_until_parked();

            let (prompt_now, filter_now, _) = typed(cx);
            assert!(
                (prompt_now.len() > prompt.len()) != (filter_now.len() > filter.len()),
                "typing was lost {x} from the right, {y} down"
            );
        }

        let picked = cx.read(|cx| {
            let loaded = workspace.read(cx).side.panels.read(cx).loaded();
            loaded.read(cx).source().read(cx).file().is_some()
        });
        let (_, filter, rows) = typed(cx);
        assert!(picked, "no click picked a file");
        assert!(
            !filter.is_empty() && rows < all_rows,
            "the filter did nothing"
        );
    }
}
