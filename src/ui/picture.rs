//! Drawing one Block whole in a window that is never shown, and reading
//! that window back from the GPU, for saving the Block as PNG.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui::component::Root;
use gpui::{
    AnyView, AnyWindowHandle, App, AppContext as _, Bounds, Context, IntoElement, ParentElement,
    Pixels, Render, SharedString, Size, Styled, Window, WindowBounds, WindowOptions, canvas, div,
    point, px, size,
};
use image::RgbaImage;
use unicode_width::UnicodeWidthStr;

use super::Look;
use crate::picture::{self, PictureError};

/// The space around the Block.
const MARGIN: f32 = 24.;
/// The gap between the caption and the Block.
const GAP: f32 = 8.;
/// Room beyond the size the Block was measured at, so a short guess does
/// not clip it. The picture is cut to what was drawn.
const SLACK: f32 = 96.;
/// How long a picture's window waits for the platform to go idle before
/// it closes anyway.
const CLOSE_ANYWAY: Duration = Duration::from_secs(5);

/// A Block made for a picture, and what goes above it.
pub struct Picture {
    /// The source of the Entry the Block belongs to.
    pub caption: Option<SharedString>,
    /// The Block, drawn whole.
    pub block: AnyView,
    /// The Block's size, as measured.
    pub size: Size<Pixels>,
    /// Device pixels per point of the display it is drawn for.
    pub scale: f32,
}

impl Picture {
    /// The most height a Block may take in a picture, after the margins
    /// and the caption.
    ///
    /// # Arguments
    ///
    /// * `look` - The look the picture is drawn in.
    /// * `scale` - Device pixels per point of the display it is drawn for.
    /// * `caption` - What goes above the Block.
    pub fn room(look: &Look, scale: f32, caption: Option<&str>) -> Pixels {
        px(picture::largest_side(scale) - 2. * MARGIN - SLACK) - caption_height(look, caption)
    }

    /// Whether the Block is wider than a picture can be, so its right edge
    /// is cut off.
    pub fn too_wide(&self) -> bool {
        self.size.width + px(2. * MARGIN) > px(picture::largest_side(self.scale))
    }
}

/// A picture as read back.
pub struct Taken {
    /// The caption and Block, cut out of the window.
    pub image: RgbaImage,
    /// Whether the Block ran past the tallest a picture can be, so its
    /// bottom is cut off.
    pub cut_at_bottom: bool,
}

/// A window as read back, and where the caption and Block were drawn in it.
struct Drawn {
    image: RgbaImage,
    scale: f32,
    bounds: Bounds<Pixels>,
}

/// How tall the caption is.
fn caption_height(look: &Look, caption: Option<&str>) -> Pixels {
    caption.map_or(Pixels::ZERO, |caption| {
        look.line_height() * caption.lines().count().max(1) as f32 + px(GAP)
    })
}

/// How wide the caption is: its longest line, in the monospace font.
fn caption_width(look: &Look, caption: Option<&str>) -> Pixels {
    let columns = caption.map_or(0, |caption| {
        caption
            .lines()
            .map(UnicodeWidthStr::width)
            .max()
            .unwrap_or(0)
    });
    look.cell_width * columns as f32
}

/// The view a picture's window shows: the caption, then the Block, on the
/// canvas color.
struct PictureView {
    caption: Option<SharedString>,
    block: AnyView,
    width: Pixels,
    /// Where the caption and Block were drawn, filled in as they are.
    drawn: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Render for PictureView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = cx.global::<Look>().clone();
        let palette = &look.palette;
        let drawn = self.drawn.clone();
        div().size_full().bg(palette.canvas).child(
            div()
                .relative()
                .w(self.width + px(2. * MARGIN))
                .p(px(MARGIN))
                .flex()
                .flex_col()
                .gap(px(GAP))
                .children(self.caption.clone().map(|caption| {
                    div()
                        .whitespace_nowrap()
                        .font_family(look.mono_font.clone())
                        .text_size(look.font_size)
                        .line_height(look.line_height())
                        .text_color(palette.muted)
                        .child(caption)
                }))
                .child(self.block.clone())
                .child(
                    canvas(move |bounds, _, _| drawn.set(Some(bounds)), |_, _, _, _| {})
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                ),
        )
    }
}

/// Closes a picture's window once the platform has presented the frame
/// drawn for it. Drawing woke the platform, which asks the window for one
/// more frame; a window removed before that request runs leaves it finding
/// the window missing. Should the request never come, the window closes
/// after a while regardless.
fn close_when_idle(handle: AnyWindowHandle, cx: &mut App) {
    let _ = cx.update_window(handle, |_, window, _| {
        window.on_next_frame(move |_, cx| {
            // After this frame has run to its end.
            cx.spawn(async move |cx| {
                let _ = cx.update_window(handle, |_, window, _| window.remove_window());
            })
            .detach();
        });
    });
    cx.spawn(async move |cx| {
        cx.background_executor().timer(CLOSE_ANYWAY).await;
        let _ = cx.update_window(handle, |_, window, _| window.remove_window());
    })
    .detach();
}

/// Draws `picture` in a window that is never shown and reads it back, cut
/// to what was drawn.
///
/// # Arguments
///
/// * `picture` - What to draw.
/// * `cx` - The app, which opens and closes the window.
///
/// # Errors
///
/// Returns [`PictureError::Draw`] when the window cannot open or be read
/// back, as on platforms without GPU readback, and
/// [`PictureError::Empty`] when nothing was drawn.
pub fn take(picture: &Picture, cx: &mut App) -> Result<Taken, PictureError> {
    let look = cx.global::<Look>().clone();
    let caption = picture.caption.as_deref();
    let width = picture.size.width.max(caption_width(&look, caption));
    // Never larger than a texture; a wider Block is cut at the right.
    let largest = px(picture::largest_side(picture.scale));
    let window_size = |height: Pixels| {
        size(
            (width + px(2. * MARGIN + SLACK)).min(largest),
            height.min(largest),
        )
    };
    let guessed =
        window_size(picture.size.height + caption_height(&look, caption) + px(2. * MARGIN + SLACK));
    let mut drawn = draw(picture, width, guessed, cx)?;
    // A Block whose height was only guessed, as formatted Markdown's is,
    // may run past the window: draw it again at the height it took.
    let needed = drawn.bounds.bottom();
    if needed > guessed.height && guessed.height < largest {
        drawn = draw(picture, width, window_size(needed), cx)?;
    }
    let image = picture::crop(
        &drawn.image,
        (
            f32::from(drawn.bounds.origin.x),
            f32::from(drawn.bounds.origin.y),
        ),
        (
            f32::from(drawn.bounds.size.width),
            f32::from(drawn.bounds.size.height),
        ),
        drawn.scale,
    )
    .ok_or(PictureError::Empty)?;
    Ok(Taken {
        image,
        cut_at_bottom: needed > largest,
    })
}

/// Draws `picture`, `width` wide, in a window of `window_size` that is
/// never shown, and reads the window back.
fn draw(
    picture: &Picture,
    width: Pixels,
    window_size: Size<Pixels>,
    cx: &mut App,
) -> Result<Drawn, PictureError> {
    let drawn = Rc::new(Cell::new(None));
    let view = PictureView {
        caption: picture.caption.clone(),
        block: picture.block.clone(),
        width,
        drawn: drawn.clone(),
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.), px(0.)),
            window_size,
        ))),
        titlebar: None,
        focus: false,
        show: false,
        is_movable: false,
        ..WindowOptions::default()
    };
    let draw_error = |err: anyhow::Error| PictureError::Draw(format!("{err:#}"));
    let handle = cx
        .open_window(options, |window, cx| {
            let view = cx.new(|_| view);
            cx.new(|cx| Root::new(view, window, cx))
        })
        .map_err(draw_error)?;
    let read = cx
        .update_window(handle.into(), |_, window, cx| {
            // Twice, so lists draw the rows the first frame laid out.
            for _ in 0..2 {
                window.refresh();
                window.draw(cx).clear(cx);
            }
            let image = window.render_to_image();
            image.map(|image| (image, window.scale_factor()))
        })
        .map_err(draw_error);
    close_when_idle(handle.into(), cx);
    let (image, scale) = read?.map_err(draw_error)?;
    let bounds = drawn.get().ok_or(PictureError::Empty)?;
    Ok(Drawn {
        image,
        scale,
        bounds,
    })
}
