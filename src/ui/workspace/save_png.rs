//! Saving a Block as PNG: the table with cells selected, or else the last
//! Block in the Transcript, drawn whole under its Entry's source.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::component::WindowExt as _;
use gpui::component::notification::Notification;
use gpui::{AnyView, App, AppContext as _, Context, Entity, SharedString, Window};

use super::{BlockView, Workspace};
use crate::picture::{self, PictureError};
use crate::ui::Look;
use crate::ui::chart::ChartView;
use crate::ui::picture::{self as drawing, Picture};
use crate::ui::table::TableView;
use crate::ui::text::TextView;

/// The longest a picture waits for Markdown to be parsed before drawing it
/// anyway.
const PARSE_WAIT: Duration = Duration::from_secs(2);
/// How often it looks.
const PARSE_POLL: Duration = Duration::from_millis(16);

/// A Block a picture can be taken of.
enum Subject {
    Table(Entity<TableView>),
    Text(Entity<TextView>),
    Chart(Entity<ChartView>),
}

impl Workspace {
    /// The Block to take a picture of, with its Entry's source.
    ///
    /// Fails with what to tell the user when there is no Block, or the
    /// Block is one a picture cannot show.
    fn picture_subject(&self, cx: &App) -> Result<(Option<SharedString>, Subject), &'static str> {
        let caption = |source: &SharedString| (!source.is_empty()).then(|| source.clone());
        if let Some(table) = self
            .selected_table
            .as_ref()
            .filter(|table| table.read(cx).selection().is_some())
        {
            let source = self.entries.iter().find(|entry| {
                entry
                    .blocks
                    .iter()
                    .any(|block| matches!(block, BlockView::Table(view) if view == table))
            });
            let caption = source.and_then(|entry| caption(&entry.source_text));
            return Ok((caption, Subject::Table(table.clone())));
        }
        let (entry, block) = self
            .entries
            .iter()
            .rev()
            .find_map(|entry| {
                entry
                    .shown_blocks(cx)
                    .rev()
                    .find(|block| !matches!(block, BlockView::Note(_)))
                    .map(|block| (entry, block))
            })
            .ok_or("There is no result to save as PNG yet")?;
        let subject = match block {
            BlockView::Table(view) => Subject::Table(view.clone()),
            BlockView::Text(view) => Subject::Text(view.clone()),
            BlockView::Chart(view) => Subject::Chart(view.clone()),
            BlockView::Terminal(_) => return Err("A terminal Block cannot be saved as PNG"),
            BlockView::Ask(_) => return Err("A question cannot be saved as PNG"),
            BlockView::Note(_) => return Err("There is no result to save as PNG yet"),
        };
        Ok((caption(&entry.source_text), subject))
    }

    /// Whether a picture now would be of a chart, which suits PNG better
    /// than any data format.
    pub(super) fn picture_is_chart(&self, cx: &App) -> bool {
        matches!(self.picture_subject(cx), Ok((_, Subject::Chart(_))))
    }

    /// Saves a Block as PNG at `path`: the table with cells selected, or
    /// else the last Block in the Transcript, drawn whole under its Entry's
    /// source, then says how it went.
    ///
    /// # Arguments
    ///
    /// * `path` - Where to write the PNG.
    /// * `window` - The window, whose display sets the picture's scale.
    /// * `cx` - The view's context.
    pub fn save_png_to(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let (caption, subject) = match self.picture_subject(cx) {
            Ok(found) => found,
            Err(message) => {
                window.push_notification(Notification::warning(message), cx);
                return;
            }
        };
        let look = cx.global::<Look>().clone();
        let room = Picture::room(&look, window.scale_factor(), caption.as_deref());
        // Formatted Markdown, which must be parsed before it is drawn.
        let mut parsing = None;
        let (block, size, cut): (AnyView, _, _) = match subject {
            Subject::Table(view) => {
                let (copy, cut) = view.read(cx).picture(room, &look);
                let copy = cx.new(|_| copy);
                let size = copy.update(cx, |copy, _| copy.natural_size(&look, window));
                (copy.into(), size, cut)
            }
            Subject::Text(view) => {
                let (copy, cut) = view.read(cx).picture(room, &look);
                let size = copy.natural_size(&look);
                let copy = cx.new(|_| copy);
                if copy.read(cx).is_formatted() {
                    copy.update(cx, |copy, cx| copy.markdown_document(cx));
                    parsing = Some(copy.clone());
                }
                (copy.into(), size, cut)
            }
            Subject::Chart(view) => {
                let (id, table, request, carried) = {
                    let chart = view.read(cx);
                    let carried = chart.is_carried_over();
                    (
                        chart.id(),
                        chart.table().clone(),
                        chart.request().clone(),
                        carried,
                    )
                };
                let copy = cx.new(|cx| {
                    ChartView::new(id, table, request, cx)
                        .carried_over(carried)
                        .for_picture()
                });
                let size = copy.update(cx, |copy, cx| copy.picture_size(&look, window, cx));
                (copy.into(), size, None)
            }
        };
        let picture = Picture {
            caption,
            block,
            size,
            scale: window.scale_factor(),
        };
        let mut notes: Vec<String> = cut.iter().map(ToString::to_string).collect();
        if picture.too_wide() {
            notes.push("cut at the right edge".to_string());
        }
        // Held until the image is written, or isn't, so that quitting waits
        // for it.
        let done = crate::ui::writes::start(cx);
        cx.spawn_in(window, async move |_, cx| {
            if let Some(text) = parsing {
                let deadline = Instant::now() + PARSE_WAIT;
                while cx
                    .update(|_, cx| text.read(cx).is_parsing(cx))
                    .unwrap_or(false)
                    && Instant::now() < deadline
                {
                    cx.background_executor().timer(PARSE_POLL).await;
                }
            }
            let Ok(taken) = cx.update(|_, cx| drawing::take(&picture, cx)) else {
                return;
            };
            let written = match taken {
                Ok(drawing::Taken {
                    image,
                    cut_at_bottom,
                }) => {
                    if cut_at_bottom {
                        notes.push("cut at the bottom edge".to_string());
                    }
                    let path = path.clone();
                    cx.background_spawn(async move {
                        let _done = done;
                        crate::files::write(&path, picture::png(&image)?)
                            .map_err(PictureError::from)
                    })
                    .await
                }
                Err(err) => Err(err),
            };
            let _ = cx.update(|window, cx| {
                let notification = match written {
                    Ok(()) if notes.is_empty() => {
                        Notification::success(format!("Saved {}", path.display()))
                    }
                    Ok(()) => Notification::success(format!(
                        "Saved {} ({})",
                        path.display(),
                        notes.join(", ")
                    )),
                    Err(err) => {
                        log::error!("{err}");
                        Notification::error(err.to_string())
                    }
                };
                window.push_notification(notification, cx);
            });
        })
        .detach();
    }
}
