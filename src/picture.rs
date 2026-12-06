//! Pictures of Blocks: how much of a Block fits in one, the note naming
//! what was left out, and the PNG they are saved as.

use std::io::Cursor;

use image::{ImageFormat, RgbaImage};

/// The longest side, in device pixels, a GPU texture may have, on Metal
/// and Direct3D 11 alike.
pub const MAX_SIDE: f32 = 16384.;

/// What can go wrong making a picture.
#[derive(Debug, thiserror::Error)]
pub enum PictureError {
    /// The window it is drawn in could not open, draw or be read back.
    #[error("could not draw the picture: {0}")]
    Draw(String),
    /// Nothing was drawn to keep.
    #[error("the picture came out empty")]
    Empty,
    /// The pixels could not be written as PNG.
    #[error("could not write the picture as PNG: {0}")]
    Encode(#[from] image::ImageError),
    /// The PNG could not be saved.
    #[error("could not save the picture: {0}")]
    Write(#[from] std::io::Error),
}

/// The longest side a picture may have, in points, on a display of
/// `scale` device pixels per point.
///
/// # Arguments
///
/// * `scale` - Device pixels per point, such as 2 on a Retina display.
pub fn largest_side(scale: f32) -> f32 {
    MAX_SIDE / scale.max(1.)
}

/// How many of the first rows fit in `room`, given each row's height:
/// at least one when there are any, so a picture is never blank.
///
/// # Arguments
///
/// * `heights` - Each row's height, in order.
/// * `room` - The height there is for them.
///
/// # Examples
///
/// ```
/// assert_eq!(jake::picture::rows_within([10., 10., 10.], 25.), 2);
/// ```
pub fn rows_within(heights: impl IntoIterator<Item = f32>, room: f32) -> usize {
    let mut used = 0.;
    let mut fitted = 0;
    for height in heights {
        used += height;
        if used > room && fitted > 0 {
            break;
        }
        fitted += 1;
    }
    fitted
}

/// What a picture leaves out when a Block is too long for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cut {
    /// How many rows or lines it shows.
    pub shown: usize,
    /// How many there are.
    pub total: usize,
    /// `"rows"` or `"lines"`.
    pub unit: &'static str,
}

impl Cut {
    /// The cut, when `shown` is fewer than `total`.
    ///
    /// # Arguments
    ///
    /// * `shown` - How many fit.
    /// * `total` - How many there are.
    /// * `unit` - What they are, plural.
    pub fn of(shown: usize, total: usize, unit: &'static str) -> Option<Self> {
        (shown < total).then_some(Self { shown, total, unit })
    }
}

impl std::fmt::Display for Cut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the first {} of {} {}",
            self.shown, self.total, self.unit
        )
    }
}

/// The part of `image` inside a rectangle given in points.
///
/// # Arguments
///
/// * `image` - The window as read back, in device pixels.
/// * `origin` - The rectangle's top left, in points.
/// * `size` - The rectangle's width and height, in points.
/// * `scale` - Device pixels per point.
///
/// # Returns
///
/// The rectangle's pixels, kept inside the image; `None` when nothing of
/// it is.
pub fn crop(
    image: &RgbaImage,
    origin: (f32, f32),
    size: (f32, f32),
    scale: f32,
) -> Option<RgbaImage> {
    // Pixels a rectangle touches at all are kept, so edges are not shaved.
    let device = |points: f32| (points * scale).max(0.);
    let left = (device(origin.0).floor() as u32).min(image.width());
    let top = (device(origin.1).floor() as u32).min(image.height());
    let right = (device(origin.0 + size.0).ceil() as u32).min(image.width());
    let bottom = (device(origin.1 + size.1).ceil() as u32).min(image.height());
    (right > left && bottom > top)
        .then(|| image::imageops::crop_imm(image, left, top, right - left, bottom - top).to_image())
}

/// `image` encoded as PNG.
///
/// # Errors
///
/// Returns [`PictureError::Encode`] when the encoder fails.
pub fn png(image: &RgbaImage) -> Result<Vec<u8>, PictureError> {
    let mut bytes = Cursor::new(Vec::new());
    image.write_to(&mut bytes, ImageFormat::Png)?;
    Ok(bytes.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn rows_fit_until_the_room_runs_out() {
        assert_eq!(rows_within([10., 10., 10.], 30.), 3);
        assert_eq!(rows_within([10., 30., 10.], 30.), 1);
        assert_eq!(rows_within([50.], 30.), 1, "one row even when too tall");
        assert_eq!(rows_within([], 30.), 0);
    }

    #[test]
    fn a_cut_names_what_is_shown() {
        let cut = Cut::of(370, 1000, "rows");

        assert_eq!(
            cut.map(|cut| cut.to_string()).as_deref(),
            Some("the first 370 of 1000 rows")
        );
        assert_eq!(Cut::of(5, 5, "lines"), None);
    }

    #[test]
    fn the_largest_side_shrinks_with_the_scale() {
        assert_eq!(largest_side(2.), 8192.);
        assert_eq!(largest_side(0.5), MAX_SIDE, "never more than a texture");
    }

    #[test]
    fn crop_keeps_the_pixels_a_rectangle_touches() {
        let mut image = RgbaImage::new(8, 6);
        image.put_pixel(2, 2, Rgba([255, 0, 0, 255]));

        let cropped = crop(&image, (1., 1.), (1.5, 1.), 2.).expect("inside");

        assert_eq!(cropped.dimensions(), (3, 2));
        assert_eq!(cropped.get_pixel(0, 0), &Rgba([255, 0, 0, 255]));
        assert_eq!(
            crop(&image, (3., 2.), (10., 10.), 2.).map(|c| c.dimensions()),
            Some((2, 2)),
            "kept inside the image"
        );
        assert!(crop(&image, (9., 0.), (1., 1.), 2.).is_none());
    }

    #[test]
    fn png_round_trips() {
        let mut image = RgbaImage::new(3, 2);
        image.put_pixel(1, 1, Rgba([1, 2, 3, 255]));

        let bytes = png(&image).expect("encodes");
        let decoded = image::load_from_memory(&bytes).expect("decodes").to_rgba8();

        assert_eq!(decoded, image);
    }
}
