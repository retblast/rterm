//! Bounded Kitty graphics.
//!
//! The terminal owns the images and their placements. This module owns
//! the limits of the protocol and the pure rules that turn the stored
//! data into the data of a snapshot and into the geometry of a pane.
//!
//! The protocol has three transfer media. rterm accepts the direct
//! medium only. The file, temporary file and shared memory media read
//! the host file system, so the terminal keeps them disabled.

use std::sync::Arc;

/// The storage limit of one session, in bytes.
///
/// The limit covers the decoded images of the active screen. A program
/// that sends more images than the limit can hold loses the oldest
/// images.
pub const STORAGE_LIMIT: u64 = 64 * 1024 * 1024;

/// The largest buffered Kitty escape sequence, in bytes.
///
/// The protocol sends an image in one or more escape sequences. Each
/// sequence is buffered before it is parsed, so the limit bounds the
/// memory of one transfer.
pub const CHUNK_LIMIT: usize = 4 * 1024 * 1024;

/// The largest width and height of a decoded image, in pixels.
pub const MAX_DIMENSION: u32 = 4096;

/// The largest decoded image, in bytes.
pub const MAX_BYTES: usize = 32 * 1024 * 1024;

/// The largest number of placements of one screen.
pub const MAX_PLACEMENTS: usize = 256;

/// The pixel format of a stored image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    /// Three bytes per pixel: red, green and blue.
    Rgb,
    /// Four bytes per pixel: red, green, blue and alpha.
    Rgba,
    /// One byte per pixel: grey.
    Gray,
    /// Two bytes per pixel: grey and alpha.
    GrayAlpha,
}

impl Format {
    /// The bytes per pixel of the format.
    pub fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgb => 3,
            Self::Rgba => 4,
            Self::Gray => 1,
            Self::GrayAlpha => 2,
        }
    }

    /// The format of the stored pixels with the given library value.
    ///
    /// The library stores decoded pixels, so the PNG value never occurs.
    pub fn from_library(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Rgb),
            1 => Some(Self::Rgba),
            3 => Some(Self::GrayAlpha),
            4 => Some(Self::Gray),
            _ => None,
        }
    }
}

/// One decoded image.
#[derive(Clone, Debug)]
pub struct Image {
    /// The image number of the protocol.
    pub id: u32,
    /// The generation of the stored pixels. A new generation means that
    /// the image was replaced.
    pub generation: u64,
    /// The width of the image, in pixels.
    pub width: u32,
    /// The height of the image, in pixels.
    pub height: u32,
    /// The pixels of the image, four bytes per pixel.
    pub pixels: Arc<[u8]>,
}

/// One placement of an image in the viewport.
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    /// The number of the image of the placement.
    pub image_id: u32,
    /// The index of the image in the image list of the snapshot.
    pub image: usize,
    /// The number of the placement.
    pub placement_id: u32,
    /// The layer of the placement. A negative value draws below the text.
    pub z: i32,
    /// The crop of the source image, in pixels.
    pub source_x: u32,
    /// The origin of the crop, in pixels.
    pub source_y: u32,
    /// The width of the crop, in pixels.
    pub source_width: u32,
    /// The height of the crop, in pixels.
    pub source_height: u32,
    /// The width of the placement, in cells.
    pub cols: u32,
    /// The height of the placement, in cells.
    pub rows: u32,
    /// The column of the placement in the viewport. The value can be
    /// negative when the placement is partly left of the viewport.
    pub col: i32,
    /// The row of the placement in the viewport. The value can be
    /// negative when the placement is partly above the viewport.
    pub row: i32,
    /// True when the placement is at least partly visible.
    pub visible: bool,
}

/// The images and the placements of one screen.
#[derive(Clone, Debug, Default)]
pub struct Graphics {
    /// The decoded images of the screen.
    pub images: Arc<[Arc<Image>]>,
    /// The placements of the screen.
    pub placements: Arc<[Placement]>,
}

impl Graphics {
    /// The image of a placement.
    pub fn image(&self, placement: &Placement) -> Option<&Arc<Image>> {
        self.images.get(placement.image)
    }

    /// True when the screen holds an image with the given number.
    pub fn has_image(&self, id: u32) -> bool {
        self.images.iter().any(|image| image.id == id)
    }
}

/// A rectangle in pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    /// The left edge.
    pub x: f32,
    /// The top edge.
    pub y: f32,
    /// The width.
    pub width: f32,
    /// The height.
    pub height: f32,
}

/// True when an image of the given size fits the limits.
pub fn within_limits(width: u32, height: u32) -> bool {
    if width == 0 || height == 0 || width > MAX_DIMENSION || height > MAX_DIMENSION {
        return false;
    }
    (width as usize)
        .checked_mul(height as usize)
        .and_then(|count| count.checked_mul(4))
        .is_some_and(|bytes| bytes <= MAX_BYTES)
}

/// The destination rectangles of a placement.
///
/// The crop fills the area of the placement. The full image is the crop
/// scaled by the size of the source image, so a crop can be shown
/// without a copy of the pixels of the image. The result is the crop
/// and the full image.
pub fn destination(image: &Image, placement: &Placement, area: Rect) -> Option<(Rect, Rect)> {
    if area.width <= 0.0 || area.height <= 0.0 {
        return None;
    }
    if placement.source_width == 0 || placement.source_height == 0 {
        return None;
    }
    let source_width = f32::from(placement.source_width);
    let source_height = f32::from(placement.source_height);
    let full = Rect {
        x: area.x - (f32::from(placement.source_x) / source_width) * area.width,
        y: area.y - (f32::from(placement.source_y) / source_height) * area.height,
        width: area.width * (f32::from(image.width) / source_width),
        height: area.height * (f32::from(image.height) / source_height),
    };
    Some((area, full))
}

/// The stored pixels as four bytes per pixel.
///
/// The pixels of a snapshot are always red, green, blue and alpha. The
/// result is None when the stored pixels do not match the size of the
/// image or when the image is too large.
pub fn to_rgba(format: Format, pixels: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    if !within_limits(width, height) {
        return None;
    }
    let count = (width as usize).checked_mul(height as usize)?;
    let source = count.checked_mul(format.bytes_per_pixel())?;
    if pixels.len() < source {
        return None;
    }
    let mut out = Vec::with_capacity(count * 4);
    match format {
        Format::Rgba => out.extend_from_slice(&pixels[..count * 4]),
        Format::Rgb => {
            for pixel in pixels[..count * 3].chunks_exact(3) {
                out.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
            }
        }
        Format::Gray => {
            for pixel in &pixels[..count] {
                out.extend_from_slice(&[*pixel, *pixel, *pixel, 255]);
            }
        }
        Format::GrayAlpha => {
            for pixel in pixels[..count * 2].chunks_exact(2) {
                out.extend_from_slice(&[pixel[0], pixel[0], pixel[0], pixel[1]]);
            }
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(width: u32, height: u32) -> Image {
        Image {
            id: 1,
            generation: 1,
            width,
            height,
            pixels: Arc::new(vec![0; (width * height * 4) as usize]),
        }
    }

    fn placement(source_width: u32, source_height: u32) -> Placement {
        Placement {
            image_id: 1,
            image: 0,
            placement_id: 1,
            z: 0,
            source_x: 0,
            source_y: 0,
            source_width,
            source_height,
            cols: 2,
            rows: 2,
            col: 0,
            row: 0,
            visible: true,
        }
    }

    #[test]
    fn the_limits_reject_large_images() {
        assert!(within_limits(16, 16));
        assert!(!within_limits(0, 16));
        assert!(!within_limits(16, 0));
        assert!(!within_limits(MAX_DIMENSION + 1, 16));
        assert!(!within_limits(16, MAX_DIMENSION + 1));
        assert!(!within_limits(MAX_DIMENSION, MAX_DIMENSION));
    }

    #[test]
    fn the_pixels_of_every_format_become_rgba() {
        let rgba = to_rgba(Format::Rgba, &[1, 2, 3, 4], 1, 1).unwrap();
        assert_eq!(rgba, vec![1, 2, 3, 4]);
        let rgb = to_rgba(Format::Rgb, &[1, 2, 3], 1, 1).unwrap();
        assert_eq!(rgb, vec![1, 2, 3, 255]);
        let gray = to_rgba(Format::Gray, &[7], 1, 1).unwrap();
        assert_eq!(gray, vec![7, 7, 7, 255]);
        let gray_alpha = to_rgba(Format::GrayAlpha, &[7, 8], 1, 1).unwrap();
        assert_eq!(gray_alpha, vec![7, 7, 7, 8]);
    }

    #[test]
    fn short_pixels_are_refused() {
        assert!(to_rgba(Format::Rgba, &[1, 2, 3], 1, 1).is_none());
        assert!(to_rgba(Format::Gray, &[1, 2], 2, 1).is_none());
    }

    #[test]
    fn a_full_image_fills_the_area() {
        let image = image(4, 4);
        let placement = placement(4, 4);
        let area = Rect {
            x: 10.,
            y: 20.,
            width: 40.,
            height: 20.,
        };
        let (crop, full) = destination(&image, &placement, area).unwrap();
        assert_eq!(crop, area);
        assert_eq!(full, area);
    }

    #[test]
    fn a_crop_scales_the_full_image() {
        let image = image(4, 4);
        let mut placement = placement(2, 2);
        placement.source_x = 1;
        placement.source_y = 2;
        let area = Rect {
            x: 0.,
            y: 0.,
            width: 20.,
            height: 10.,
        };
        let (crop, full) = destination(&image, &placement, area).unwrap();
        assert_eq!(crop, area);
        // The full image is twice the size of the crop.
        assert_eq!(full.width, 40.);
        assert_eq!(full.height, 20.);
        // The crop starts in the middle of the full image.
        assert_eq!(full.x, -10.);
        assert_eq!(full.y, -10.);
    }

    #[test]
    fn an_empty_area_has_no_destination() {
        let image = image(4, 4);
        let placement = placement(4, 4);
        let area = Rect {
            x: 0.,
            y: 0.,
            width: 0.,
            height: 10.,
        };
        assert!(destination(&image, &placement, area).is_none());
    }
}
