//! Pure aspect-preserving fitting and packed monochrome rendering.

use embedded_graphics::{
    Pixel,
    draw_target::DrawTarget,
    geometry::{Point, Size},
    pixelcolor::BinaryColor,
};

use super::AssetError;

/// Destination rectangle for an image fitted into a canvas without distortion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FittedRect {
    /// Top-left destination pixel within the canvas.
    pub offset: Point,
    /// Fitted destination dimensions.
    pub size: Size,
}

/// Failure while rendering a raw asset to an `embedded-graphics` target.
#[derive(Debug)]
pub enum RenderError<E> {
    /// The source metadata or byte length is invalid.
    Asset(AssetError),
    /// The display target rejected a pixel or clear operation.
    Target(E),
}

/// Fits `source` inside `canvas`, preserving aspect ratio and never enlarging the source.
///
/// The arithmetic is integer-only and rounds scaled dimensions to the nearest pixel. A zero-sized
/// source or canvas has no meaningful destination and returns [`AssetError::Corrupted`].
pub fn fit_to_canvas(source: Size, canvas: Size) -> Result<FittedRect, AssetError> {
    if source.width == 0 || source.height == 0 || canvas.width == 0 || canvas.height == 0 {
        return Err(AssetError::Corrupted);
    }
    let (width, height) = if source.width <= canvas.width && source.height <= canvas.height {
        (source.width, source.height)
    } else if u64::from(source.width) * u64::from(canvas.height)
        > u64::from(source.height) * u64::from(canvas.width)
    {
        (
            canvas.width,
            rounded_ratio(source.height, canvas.width, source.width),
        )
    } else {
        (
            rounded_ratio(source.width, canvas.height, source.height),
            canvas.height,
        )
    };
    let width = width.max(1).min(canvas.width);
    let height = height.max(1).min(canvas.height);
    Ok(FittedRect {
        offset: Point::new(
            ((canvas.width - width) / 2) as i32,
            ((canvas.height - height) / 2) as i32,
        ),
        size: Size::new(width, height),
    })
}

/// Renders MSB-first packed monochrome source rows into a centered fitted rectangle.
///
/// `source` contains `ceil(source_size.width / 8) * source_size.height` bytes. Every canvas pixel
/// outside the fitted rectangle receives `background`; nearest-neighbor sampling fills the fitted
/// rectangle without stretching its aspect ratio.
pub fn render_raw_mono<D>(
    target: &mut D,
    source: &[u8],
    source_size: Size,
    background: BinaryColor,
) -> Result<FittedRect, RenderError<D::Error>>
where
    D: DrawTarget<Color = BinaryColor>,
{
    let canvas = target.bounding_box().size;
    let fitted = fit_to_canvas(source_size, canvas).map_err(RenderError::Asset)?;
    let row_bytes = source_size.width.div_ceil(8) as usize;
    if source.len() < row_bytes * source_size.height as usize {
        return Err(RenderError::Asset(AssetError::Corrupted));
    }

    target.clear(background).map_err(RenderError::Target)?;
    for y in 0..fitted.size.height {
        let source_y =
            (u64::from(y) * u64::from(source_size.height) / u64::from(fitted.size.height)) as usize;
        for x in 0..fitted.size.width {
            let source_x = (u64::from(x) * u64::from(source_size.width)
                / u64::from(fitted.size.width)) as usize;
            let byte = source[source_y * row_bytes + source_x / 8];
            let color = if byte & (0x80 >> (source_x % 8)) != 0 {
                BinaryColor::On
            } else {
                BinaryColor::Off
            };
            target
                .draw_iter(core::iter::once(Pixel(
                    Point::new(fitted.offset.x + x as i32, fitted.offset.y + y as i32),
                    color,
                )))
                .map_err(RenderError::Target)?;
        }
    }
    Ok(fitted)
}

fn rounded_ratio(value: u32, numerator: u32, denominator: u32) -> u32 {
    ((u64::from(value) * u64::from(numerator) + u64::from(denominator) / 2)
        / u64::from(denominator)) as u32
}
