#![forbid(unsafe_code)]
//! Pure data logic: layouts, pixel formats, region ids, profiles, statistics, palettes.
//!
//! No I/O and no camera access: everything here takes plain values and is unit-tested.
//! See docs/architecture.md.
//!
//! | module | content |
//! |---|---|
//! | [`pixel`] | PFNC formats, bit depths, 10p/12p/10Packed/12Packed unpacking |
//! | [`region_id`] | 16-bit RegionID, labels, calibration slots, purpose IDs |
//! | [`layout`] | `PartDesc` / `Layout`, legacy / multipart / single-part builders, chunk trailer |
//! | [`view`] | typed frame views (`DataView`), zero-fill of incomplete parts |
//! | [`raster`] | directed line raster (`pointAt`) and profile sampling |
//! | [`stats`] | line / rect statistics, whole-image statistics |
//! | [`linefit`] | robust line fit and detrend |
//! | [`lua`] | Lua tokens for syntax colours, lines in error messages |
//! | [`markdown`] | Markdown of chat answers |
//! | [`norming`] | PixelNorming `z = g·scale + offset` |
//! | [`palette`] | `.pal` parsing, bundled palettes (formulas, control points, open colour maps), name aliases, LUT, colour-slider helpers |
//! | [`display`] | display rate, screen refresh estimate, "limited by the screen" rule |
//! | [`latest`] | one-slot newest-wins mailbox between threads (image render worker) |
//! | [`plot_area`] | window layout: image place, slots / tabs / windows of the analysis views |
//! | [`range`] | display range modes (Full / Manual / Auto), histogram, range-control drag maths |

pub mod display;
pub mod latest;
pub mod layout;
pub mod linefit;
pub mod lua;
pub mod markdown;
pub mod norming;
pub mod palette;
pub mod pixel;
pub mod plot_area;
pub mod range;
pub mod raster;
pub mod region_id;
pub mod stats;
pub mod view;

pub use layout::{Layout, LayoutError, PartDesc};
pub use norming::PixelNorming;
pub use palette::Palette;
pub use pixel::PixelFormat;
pub use raster::{Line, Point};
pub use region_id::{Purpose, RegionId};
pub use stats::Stats;
pub use view::DataView;
