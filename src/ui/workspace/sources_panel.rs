//! Opening the Sources Panel and scanning for it off the UI thread.

use std::path::PathBuf;

use gpui::{AppContext as _, Context, Entity, Subscription, Task, Window};

use super::Workspace;
use crate::sources::{self, Cache, Scan};
use crate::ui::sources::{SourcesEvent, SourcesPanel};

/// The Sources Panel while it is open.
pub(super) struct OpenSources {
    panel: Entity<SourcesPanel>,
    _subscription: Subscription,
    /// What scans read, which the next scan reuses. A scan under way holds
    /// it, and gives it back when it is done.
    cache: Option<Cache>,
    /// Whether the person allowed asking polars for dataframes' columns.
    read_frames: bool,
    scanning: Option<Task<()>>,
    /// Whether something changed while a scan was under way, which another
    /// scan should see.
    stale: bool,
}

impl OpenSources {
    /// The panel's view.
    pub(super) fn panel(&self) -> Entity<SourcesPanel> {
        self.panel.clone()
    }
}

impl Workspace {
    /// Shows the Sources Panel in place of the Scope Panel, or hides it.
    pub(super) fn toggle_sources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sources.take().is_none() {
            self.scope = None;
            let panel = cx.new(|_| SourcesPanel::default());
            let subscription = cx.subscribe_in(
                &panel,
                window,
                |this, _, event: &SourcesEvent, window, cx| match event {
                    SourcesEvent::Insert(text) => this.caret().update(cx, |editor, cx| {
                        editor.insert(text, window, cx);
                        editor.focus(window, cx);
                    }),
                    SourcesEvent::ReadFrames => {
                        if let Some(open) = this.sources.as_mut() {
                            open.read_frames = true;
                        }
                        this.refresh_sources(cx);
                    }
                    SourcesEvent::Close => {
                        this.sources = None;
                        cx.notify();
                    }
                },
            );
            self.sources = Some(OpenSources {
                panel,
                _subscription: subscription,
                cache: Some(Cache::default()),
                read_frames: false,
                scanning: None,
                stale: false,
            });
            self.refresh_sources(cx);
        }
        cx.notify();
    }

    /// Scans again for an open Sources Panel, as an Entry may have written
    /// a file, changed directory or made a dataframe.
    pub(super) fn refresh_sources(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = self.snapshot.clone() else {
            return;
        };
        let cwd = PathBuf::from(self.cwd.as_ref());
        let Some(open) = self.sources.as_mut() else {
            return;
        };
        // One scan at a time, so two never read the same file; the one
        // under way scans again when it is done.
        let Some(mut cache) = open.cache.take() else {
            open.stale = true;
            return;
        };
        open.stale = false;
        let scan = Scan {
            cwd,
            snapshot,
            read_frames: open.read_frames,
        };
        let scanning = cx.background_spawn(async move {
            let listing = sources::scan(&scan, &mut cache);
            (listing, cache)
        });
        let panel = open.panel.clone();
        open.scanning = Some(cx.spawn(async move |this, cx| {
            let (listing, cache) = scanning.await;
            panel.update(cx, |panel, cx| panel.set_listing(listing, cx));
            let _ = this.update(cx, |this, cx| {
                let Some(open) = this.sources.as_mut() else {
                    return;
                };
                open.cache = Some(cache);
                if open.stale {
                    this.refresh_sources(cx);
                }
            });
        }));
    }
}
