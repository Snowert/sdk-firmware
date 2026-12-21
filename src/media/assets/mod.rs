//! Asset-pack metadata, data-partition reads, fitting, and monochrome
//! rendering.

/// Asset-pack metadata types and errors.
pub mod format;
/// Fixed-capacity asset metadata index loading and source reads.
pub mod index;
/// Aspect-preserving fit calculation and packed monochrome rendering.
pub mod render;
/// Direct asset reads from a data partition or application-defined storage.
pub mod storage;

pub use format::{AssetError, AssetId, AssetTableEntry, ImageFormat, Residency};
pub use index::AssetIndex;
pub use render::{FittedRect, RenderError, fit_to_canvas, render_raw_mono};
pub use storage::{AssetStorage, FlashAssetStorage, ReadOnlyFlashAssetStorage};

/// Declares stable asset identifiers without embedding source image bytes into
/// the firmware.
///
/// ```ignore
/// asset_manifest! {
///     pub mod assets {
///         SPLASH = 0,
///         LOADER = 1,
///     }
/// }
/// ```
#[macro_export]
macro_rules! asset_manifest {
	($visibility:vis mod $module:ident { $($name:ident = $id:expr),* $(,)? }) => {
		$visibility mod $module {
			$(
				pub const $name: $crate::media::assets::AssetId =
					$crate::media::assets::AssetId($id);
			)*
		}
	};
}
