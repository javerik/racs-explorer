//! Colour palettes: the `.pal` file format, the bundled palettes, LUT mapping and colour-slider
//! helpers (B.4 `.pal`, C.5).
//!
//! File format: the number of entries (≤ 256), then `r g b` triples (0..=255), whitespace
//! separated. Tables are padded to 256 entries with `0xff777777`.
//!
//! The bundled palettes are racs-explorer's own: formulas or control points defined in this
//! file (linear interpolation in sRGB to 256 entries, computed once), plus open colour maps
//! whose source and licence are named next to their data. Names are generic lower-case words;
//! older palette names (from saved settings or scripts) resolve through [`resolve_palette_name`].

use crate::view::DataView;

/// ARGB colour used to pad tables to 256 entries.
pub const PAD_ARGB: u32 = 0xff77_7777;

/// Name of the default palette, a linear grey scale.
pub const DEFAULT_PALETTE: &str = "grey";

/// Palette errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PaletteError {
    #[error("palette has no entry count")]
    MissingCount,
    #[error("invalid number {0:?} in palette")]
    InvalidNumber(String),
    #[error("palette declares {declared} entries but has only {found}")]
    Truncated { declared: usize, found: usize },
}

/// A colour table of 1..=256 entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Palette {
    pub name: String,
    colors: Vec<[u8; 3]>,
}

impl Palette {
    /// Parses `.pal` text. Counts above 256 are clamped; component values are clamped to 0..=255.
    pub fn parse(name: &str, text: &str) -> Result<Palette, PaletteError> {
        let mut nums = text.split_whitespace().map(|t| {
            t.parse::<i64>()
                .map_err(|_| PaletteError::InvalidNumber(t.to_string()))
        });
        let count = nums.next().ok_or(PaletteError::MissingCount)??;
        let count = count.clamp(0, 256) as usize;
        let mut colors = Vec::with_capacity(count);
        for i in 0..count {
            let mut c = [0u8; 3];
            for v in &mut c {
                *v = match nums.next() {
                    Some(n) => n?.clamp(0, 255) as u8,
                    None => {
                        return Err(PaletteError::Truncated {
                            declared: count,
                            found: i,
                        })
                    }
                };
            }
            colors.push(c);
        }
        Ok(Palette {
            name: name.to_string(),
            colors,
        })
    }

    /// Default 256-entry grey scale ([`DEFAULT_PALETTE`]).
    pub fn grey() -> Palette {
        Palette {
            name: DEFAULT_PALETTE.into(),
            colors: (0..=255u8).map(|i| [i, i, i]).collect(),
        }
    }

    /// Builds a palette from RGB entries (truncated to 256).
    pub fn from_colors(name: &str, mut colors: Vec<[u8; 3]>) -> Palette {
        colors.truncate(256);
        Palette {
            name: name.to_string(),
            colors,
        }
    }

    /// Number of declared entries (the LUT maps onto these).
    pub fn len(&self) -> usize {
        self.colors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.colors.is_empty()
    }

    /// Declared RGB entries.
    pub fn colors(&self) -> &[[u8; 3]] {
        &self.colors
    }

    /// RGB of entry `i`; entries beyond the declared count are the grey pad colour.
    pub fn rgb(&self, i: usize) -> [u8; 3] {
        self.colors.get(i).copied().unwrap_or([0x77, 0x77, 0x77])
    }

    /// 256-entry ARGB table, padded with [`PAD_ARGB`].
    pub fn table_argb(&self) -> [u32; 256] {
        let mut t = [PAD_ARGB; 256];
        for (dst, [r, g, b]) in t.iter_mut().zip(&self.colors) {
            *dst = 0xff00_0000 | (u32::from(*r) << 16) | (u32::from(*g) << 8) | u32::from(*b);
        }
        t
    }

    /// Serialises to `.pal` text (count line, then `r g b` lines).
    pub fn to_pal_string(&self) -> String {
        let mut s = format!("{}\n", self.colors.len());
        for [r, g, b] in &self.colors {
            s.push_str(&format!("{r} {g} {b}\n"));
        }
        s
    }
}

type Rgb = [u8; 3];

/// `0xRRGGBB` → `[r, g, b]`.
const fn hex(c: u32) -> Rgb {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

/// How a bundled palette is made.
enum Recipe {
    /// 256 entries, interpolated linearly between evenly spaced control points.
    Even(&'static [Rgb]),
    /// 256 entries, interpolated linearly between control points at ascending positions
    /// `0.0..=1.0` (the first at 0, the last at 1).
    Stops(&'static [(f32, Rgb)]),
    /// 256 entries from a formula `t ∈ [0, 1]` → `[r, g, b]` in `[0, 1]`.
    Formula(fn(f32) -> [f32; 3]),
    /// `n` entries: the turbo map sampled at the band centres (contour / banded display).
    Bands(usize),
}

struct Spec {
    name: &'static str,
    about: &'static str,
    recipe: Recipe,
}

fn grey(t: f32) -> [f32; 3] {
    [t, t, t]
}

fn grey_inverted(t: f32) -> [f32; 3] {
    grey(1.0 - t)
}

/// Black → red → yellow → white, each channel a linear ramp over one third.
fn hot(t: f32) -> [f32; 3] {
    [3.0 * t, 3.0 * t - 1.0, 3.0 * t - 2.0]
}

/// Fully saturated hue sweep from blue (240°) to red (0°).
fn rainbow(t: f32) -> [f32; 3] {
    let h = 4.0 * (1.0 - t.clamp(0.0, 1.0)); // hue in sixths of the circle, 4 = blue
    let x = 1.0 - (h % 2.0 - 1.0).abs();
    match h as u32 {
        0 => [1.0, x, 0.0],
        1 => [x, 1.0, 0.0],
        2 => [0.0, 1.0, x],
        3 => [0.0, x, 1.0],
        _ => [0.0, 0.0, 1.0],
    }
}

/// Turbo, colour map by Anton Mikhailov, polynomial GLSL approximation by Ruofei Du ("Turbo, An Improved Rainbow Colormap
/// for Visualization", Google AI blog, 2019; `turbo_colormap.glsl`).
/// Copyright 2019 Google LLC, licensed under the Apache License, Version 2.0.
fn turbo(t: f32) -> [f32; 3] {
    const R: [f64; 6] = [
        0.135_721_38,
        4.615_392_6,
        -42.660_322_58,
        132.131_082_34,
        -152.942_393_96,
        59.286_379_43,
    ];
    const G: [f64; 6] = [
        0.091_402_61,
        2.194_188_39,
        4.842_966_58,
        -14.185_033_33,
        4.277_298_57,
        2.829_566_04,
    ];
    const B: [f64; 6] = [
        0.106_673_3,
        12.641_946_08,
        -60.582_048_36,
        110.362_767_71,
        -89.903_109_12,
        27.348_249_73,
    ];
    let t = f64::from(t.clamp(0.0, 1.0));
    let poly = |c: &[f64; 6]| c.iter().rev().fold(0.0, |acc, k| acc * t + k) as f32;
    [poly(&R), poly(&G), poly(&B)]
}

// viridis, magma, inferno, plasma: 9 evenly spaced samples of the matplotlib colour maps by
// Stéfan van der Walt and Nathaniel Smith (https://bids.github.io/colormap/), released under
// CC0 1.0 (public domain dedication). The linear interpolation in between approximates them.
const VIRIDIS: &[Rgb] = &[
    hex(0x440154),
    hex(0x472c7a),
    hex(0x3b528b),
    hex(0x2c728e),
    hex(0x21918c),
    hex(0x28ae80),
    hex(0x5ec962),
    hex(0xaddc30),
    hex(0xfde725),
];
const MAGMA: &[Rgb] = &[
    hex(0x000004),
    hex(0x1c1044),
    hex(0x4f127b),
    hex(0x812581),
    hex(0xb5367a),
    hex(0xe55964),
    hex(0xfb8761),
    hex(0xfec287),
    hex(0xfcfdbf),
];
const INFERNO: &[Rgb] = &[
    hex(0x000004),
    hex(0x1f0c48),
    hex(0x550f6d),
    hex(0x88226a),
    hex(0xba3655),
    hex(0xe35933),
    hex(0xf98e09),
    hex(0xf9cb35),
    hex(0xfcffa4),
];
const PLASMA: &[Rgb] = &[
    hex(0x0d0887),
    hex(0x4c02a1),
    hex(0x7e03a8),
    hex(0xa92395),
    hex(0xcc4778),
    hex(0xe56b5d),
    hex(0xf89441),
    hex(0xfdc328),
    hex(0xf0f921),
];

// Our own control points.
const THERMAL: &[(f32, Rgb)] = &[
    (0.0, [0, 0, 0]),
    (0.12, [20, 0, 80]),
    (0.28, [95, 0, 150]),
    (0.42, [175, 20, 140]),
    (0.56, [225, 60, 70]),
    (0.70, [250, 120, 10]),
    (0.84, [255, 195, 40]),
    (1.0, [255, 255, 235]),
];
const SPECTRUM: &[Rgb] = &[
    [0, 0, 0],
    [80, 0, 120],
    [0, 0, 255],
    [0, 190, 255],
    [0, 200, 60],
    [255, 235, 0],
    [255, 90, 0],
    [220, 0, 0],
    [255, 255, 255],
];
const ICE: &[Rgb] = &[
    [0, 0, 0],
    [10, 30, 90],
    [30, 100, 180],
    [110, 190, 230],
    [240, 250, 255],
];
const BRONZE: &[Rgb] = &[
    [0, 0, 0],
    [70, 35, 15],
    [150, 80, 30],
    [215, 145, 70],
    [255, 225, 170],
];
const DIVERGING: &[Rgb] = &[
    [35, 75, 175],
    [130, 165, 220],
    [245, 245, 245],
    [225, 140, 120],
    [180, 25, 40],
];

/// The bundled palettes in menu order; the first is the default.
static SPECS: &[Spec] = &[
    Spec {
        name: DEFAULT_PALETTE,
        about: "linear grey scale, black to white, the default",
        recipe: Recipe::Formula(grey),
    },
    Spec {
        name: "grey-inverted",
        about: "grey scale, white to black",
        recipe: Recipe::Formula(grey_inverted),
    },
    Spec {
        name: "thermal",
        about: "black, violet, red, orange, yellow, white, like a thermal camera",
        recipe: Recipe::Stops(THERMAL),
    },
    Spec {
        name: "hot",
        about: "black, red, yellow, white",
        recipe: Recipe::Formula(hot),
    },
    Spec {
        name: "rainbow",
        about: "saturated hues from blue to red",
        recipe: Recipe::Formula(rainbow),
    },
    Spec {
        name: "spectrum",
        about: "black, violet, blue, cyan, green, yellow, red, white",
        recipe: Recipe::Even(SPECTRUM),
    },
    Spec {
        name: "turbo",
        about: "smooth rainbow from dark blue to dark red, Google's turbo",
        recipe: Recipe::Formula(turbo),
    },
    Spec {
        name: "viridis",
        about: "perceptually uniform, dark blue to yellow",
        recipe: Recipe::Even(VIRIDIS),
    },
    Spec {
        name: "magma",
        about: "perceptually uniform, black to light yellow through purple and pink",
        recipe: Recipe::Even(MAGMA),
    },
    Spec {
        name: "inferno",
        about: "perceptually uniform, black to light yellow through purple and orange",
        recipe: Recipe::Even(INFERNO),
    },
    Spec {
        name: "plasma",
        about: "perceptually uniform, blue to yellow through magenta",
        recipe: Recipe::Even(PLASMA),
    },
    Spec {
        name: "bands-4",
        about: "4 colour bands for contours",
        recipe: Recipe::Bands(4),
    },
    Spec {
        name: "bands-6",
        about: "6 colour bands for contours",
        recipe: Recipe::Bands(6),
    },
    Spec {
        name: "bands-12",
        about: "12 colour bands for contours",
        recipe: Recipe::Bands(12),
    },
    Spec {
        name: "bands-16",
        about: "16 colour bands for contours",
        recipe: Recipe::Bands(16),
    },
    Spec {
        name: "red",
        about: "black, red, pale red",
        recipe: Recipe::Even(&[[0, 0, 0], [230, 20, 20], [255, 215, 205]]),
    },
    Spec {
        name: "green",
        about: "black, green, pale green",
        recipe: Recipe::Even(&[[0, 0, 0], [20, 190, 40], [215, 255, 215]]),
    },
    Spec {
        name: "blue",
        about: "black, blue, pale blue",
        recipe: Recipe::Even(&[[0, 0, 0], [30, 80, 240], [205, 220, 255]]),
    },
    Spec {
        name: "yellow",
        about: "black, yellow, pale yellow",
        recipe: Recipe::Even(&[[0, 0, 0], [230, 190, 0], [255, 250, 200]]),
    },
    Spec {
        name: "purple",
        about: "black, purple, pale purple",
        recipe: Recipe::Even(&[[0, 0, 0], [160, 50, 230], [235, 210, 255]]),
    },
    Spec {
        name: "ice",
        about: "black, dark blue, light blue, white",
        recipe: Recipe::Even(ICE),
    },
    Spec {
        name: "bronze",
        about: "black, brown, orange, pale yellow",
        recipe: Recipe::Even(BRONZE),
    },
    Spec {
        name: "diverging",
        about: "blue, white, red, for deviations around the middle of the range",
        recipe: Recipe::Even(DIVERGING),
    },
];

/// Former palette names (case-insensitive) and the bundled palette that replaces each.
static ALIASES: &[(&str, &str)] = &[
    ("gray", "grey"),
    ("greyscal", "grey"),
    ("greyscl", "grey"),
    ("titanium", "grey"),
    ("invert", "grey-inverted"),
    ("IRON", "thermal"),
    ("tsa", "thermal"),
    ("tsa_inv", "thermal"),
    ("flame", "hot"),
    ("flame2", "hot"),
    ("flame3", "hot"),
    ("hotcoal", "hot"),
    ("autumn", "hot"),
    ("RAIN", "rainbow"),
    ("rainbow1", "rainbow"),
    ("rainbow2", "spectrum"),
    ("neon", "plasma"),
    ("sunset", "inferno"),
    ("cntour04", "bands-4"),
    ("cntour06", "bands-6"),
    ("cntour12", "bands-12"),
    ("cntour16", "bands-16"),
    ("green1", "green"),
    ("green2", "green"),
    ("grenscal", "green"),
    ("limegren", "green"),
    ("blue2", "blue"),
    ("liteblue", "blue"),
    ("sailing", "blue"),
    ("iceberg", "ice"),
    ("litepurp", "purple"),
    ("pinkscal", "purple"),
    ("gold", "yellow"),
    ("goldorng", "bronze"),
    ("gold_bro", "bronze"),
    ("rust", "bronze"),
    ("bicolor", "diverging"),
];

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn lerp(a: Rgb, b: Rgb, f: f32) -> Rgb {
    std::array::from_fn(|c| {
        let (a, b) = (f32::from(a[c]), f32::from(b[c]));
        (a + (b - a) * f).round().clamp(0.0, 255.0) as u8
    })
}

/// Colour at `t ∈ [0, 1]` of the control points `stops` (ascending positions).
fn interpolate(stops: &[(f32, Rgb)], t: f32) -> Rgb {
    let k = stops
        .windows(2)
        .position(|w| t <= w[1].0)
        .unwrap_or(stops.len() - 2);
    let ((t0, c0), (t1, c1)) = (stops[k], stops[k + 1]);
    let f = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
    lerp(c0, c1, f.clamp(0.0, 1.0))
}

fn steps() -> impl Iterator<Item = f32> {
    (0..256).map(|i| i as f32 / 255.0)
}

fn build(spec: &Spec) -> Palette {
    let colors = match &spec.recipe {
        Recipe::Even(points) => {
            let last = (points.len() - 1) as f32;
            let stops: Vec<(f32, Rgb)> = points
                .iter()
                .enumerate()
                .map(|(i, c)| (i as f32 / last, *c))
                .collect();
            steps().map(|t| interpolate(&stops, t)).collect()
        }
        Recipe::Stops(stops) => steps().map(|t| interpolate(stops, t)).collect(),
        Recipe::Formula(f) => steps().map(|t| f(t).map(to_u8)).collect(),
        Recipe::Bands(n) => (0..*n)
            .map(|i| turbo((i as f32 + 0.5) / *n as f32).map(to_u8))
            .collect(),
    };
    Palette::from_colors(spec.name, colors)
}

/// The bundled palettes in menu order, starting with the default grey scale.
pub fn bundled_palettes() -> &'static [Palette] {
    static ALL: std::sync::OnceLock<Vec<Palette>> = std::sync::OnceLock::new();
    ALL.get_or_init(|| SPECS.iter().map(build).collect())
}

/// `(name, short description)` of every bundled palette, in menu order (for documentation).
pub fn bundled_palette_docs() -> impl Iterator<Item = (&'static str, &'static str)> {
    SPECS.iter().map(|s| (s.name, s.about))
}

/// Former palette names and the bundled palette each resolves to.
pub fn palette_aliases() -> &'static [(&'static str, &'static str)] {
    ALIASES
}

/// Bundled palette name for `name`: a bundled name or a former name (both case-insensitive,
/// surrounding spaces ignored). `None` for unknown names.
pub fn resolve_palette_name(name: &str) -> Option<&'static str> {
    let name = name.trim();
    SPECS
        .iter()
        .map(|s| s.name)
        .find(|n| n.eq_ignore_ascii_case(name))
        .or_else(|| {
            ALIASES
                .iter()
                .find(|(old, _)| old.eq_ignore_ascii_case(name))
                .map(|(_, new)| *new)
        })
}

/// The bundled palette for `name` (see [`resolve_palette_name`]); its `name` is the bundled one.
pub fn bundled_palette(name: &str) -> Option<Palette> {
    let name = resolve_palette_name(name)?;
    bundled_palettes().iter().find(|p| p.name == name).cloned()
}

/// Palette entry for `value` with colour range `[min, max]` over `n` entries: `value ≤ min` → 0,
/// `value ≥ max` → n-1, else `⌊(value-min) · n/(max-min+1)⌋`. `min > max` is treated as `min =
/// max`.
pub fn lut_index(value: i64, min: i64, max: i64, n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    let min = min.min(max);
    if value <= min {
        0
    } else if value >= max {
        n - 1
    } else {
        let k = n as f32 / (max - min + 1) as f32;
        (((value - min) as f32 * k) as usize).min(n - 1)
    }
}

/// Full LUT for raw values `0..size` (256 for 8-bit, 65536 for 16-bit views).
pub fn build_lut(min: i64, max: i64, n: usize, size: usize) -> Vec<u8> {
    (0..size)
        .map(|v| lut_index(v as i64, min, max, n) as u8)
        .collect()
}

/// Auto colour range `(min, max)` of the values; with `include_zeros == false` zeros are
/// skipped (Zeros button). `None` when no value qualifies.
pub fn auto_range<I: IntoIterator<Item = u16>>(
    values: I,
    include_zeros: bool,
) -> Option<(u16, u16)> {
    values
        .into_iter()
        .filter(|&v| include_zeros || v != 0)
        .fold(None, |acc, v| match acc {
            None => Some((v, v)),
            Some((lo, hi)) => Some((lo.min(v), hi.max(v))),
        })
}

/// [`auto_range`] over a whole view.
pub fn view_auto_range(view: &DataView<'_>, include_zeros: bool) -> Option<(u16, u16)> {
    auto_range((0..view.height()).flat_map(|y| view.row(y)), include_zeros)
}

/// Colour-slider zoom range: `[max(scaleMin - 0.5·scaleMax, 0), 1.5·scaleMax]`
/// (truncated to integers).
pub fn zoom_range(scale_min: i64, scale_max: i64) -> (i64, i64) {
    let lo = (scale_min - (0.5 * scale_max as f64) as i64).max(0);
    let hi = (1.5 * scale_max as f64) as i64;
    (lo, hi)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_pad() {
        let p = Palette::parse("t", "2\r\n 255 0 0\r\n0 0 255\r\n").unwrap();
        assert_eq!(p.len(), 2);
        let t = p.table_argb();
        assert_eq!(t[0], 0xffff0000);
        assert_eq!(t[1], 0xff0000ff);
        assert_eq!(t[2], PAD_ARGB);
        assert_eq!(t[255], PAD_ARGB);
        assert_eq!(p.rgb(5), [0x77, 0x77, 0x77]);
        let back = Palette::parse("t", &p.to_pal_string()).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn parse_errors() {
        assert_eq!(Palette::parse("x", ""), Err(PaletteError::MissingCount));
        assert!(matches!(
            Palette::parse("x", "2 1 2 3 4"),
            Err(PaletteError::Truncated {
                declared: 2,
                found: 1
            })
        ));
        assert!(matches!(
            Palette::parse("x", "1 a 2 3"),
            Err(PaletteError::InvalidNumber(_))
        ));
        assert_eq!(
            Palette::parse("x", "1 300 -4 7").unwrap().rgb(0),
            [255, 0, 7]
        );
    }

    #[test]
    fn grey_default() {
        let g = Palette::grey();
        assert_eq!(g.len(), 256);
        assert_eq!(g.table_argb()[128], 0xff808080);
    }

    /// Rec. 709 luma of an sRGB colour (monotonic lightness check).
    fn luma([r, g, b]: [u8; 3]) -> f32 {
        0.2126 * f32::from(r) + 0.7152 * f32::from(g) + 0.0722 * f32::from(b)
    }

    #[test]
    fn bundled_set() {
        let all = bundled_palettes();
        assert_eq!(all.len(), SPECS.len());
        assert_eq!(all[0].name, DEFAULT_PALETTE);
        assert_eq!(all[0], Palette::grey());
        let mut names: Vec<&str> = all.iter().map(|p| p.name.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), all.len(), "duplicate palette names");
        for p in all {
            assert_eq!(p.name, p.name.to_ascii_lowercase());
            let n = match p.name.strip_prefix("bands-") {
                Some(n) => n.parse().unwrap(),
                None => 256,
            };
            assert_eq!(p.len(), n, "{}", p.name);
            // A bundled palette can be saved as `.pal` and loaded back unchanged.
            assert_eq!(&Palette::parse(&p.name, &p.to_pal_string()).unwrap(), p);
        }
        assert_eq!(
            bundled_palette_docs().map(|d| d.0).collect::<Vec<_>>(),
            all.iter().map(|p| p.name.as_str()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn purposes_are_covered() {
        for name in [
            "grey",
            "grey-inverted",
            "thermal",
            "rainbow",
            "viridis",
            "bands-4",
            "bands-6",
            "bands-12",
            "bands-16",
            "red",
            "green",
            "blue",
            "diverging",
        ] {
            assert!(bundled_palette(name).is_some(), "{name}");
        }
    }

    #[test]
    fn formulas_and_control_points() {
        let get = |n: &str| bundled_palette(n).unwrap();
        let grey = get("grey");
        let inv = get("grey-inverted");
        for i in 0..256 {
            assert_eq!(grey.rgb(i), [i as u8; 3]);
            assert_eq!(inv.rgb(i), [255 - i as u8; 3]);
        }
        // Even control points are hit exactly: 9 points → every 255/8 entries, ends exact.
        let viridis = get("viridis");
        assert_eq!(viridis.rgb(0), hex(0x440154));
        assert_eq!(viridis.rgb(255), hex(0xfde725));
        let thermal = get("thermal");
        assert_eq!(thermal.rgb(0), [0, 0, 0]);
        assert_eq!(thermal.rgb(255), [255, 255, 235]);
        let hot = get("hot");
        assert_eq!(hot.rgb(0), [0, 0, 0]);
        assert_eq!(hot.rgb(85), [255, 0, 0]);
        assert_eq!(hot.rgb(170), [255, 255, 0]);
        assert_eq!(hot.rgb(255), [255, 255, 255]);
        let rainbow = get("rainbow");
        assert_eq!(rainbow.rgb(0), [0, 0, 255]);
        assert_eq!(rainbow.rgb(255), [255, 0, 0]);
        let mid = rainbow.rgb(128);
        assert!(mid[1] == 255 && mid[0] < 10, "{mid:?}"); // green near the middle
                                                          // Turbo: dark blue → green/yellow → dark red.
        let turbo = get("turbo");
        let [r, g, b] = turbo.rgb(0);
        assert!(r < 60 && g < 40 && b > 20 && b < 80, "{:?}", turbo.rgb(0));
        let [r, g, b] = turbo.rgb(128);
        assert!(g > 230 && r > 120 && b < 110, "{:?}", turbo.rgb(128));
        let [r, g, b] = turbo.rgb(255);
        assert!(r > 110 && g < 30 && b < 30, "{:?}", turbo.rgb(255));
        let div = get("diverging");
        assert_eq!(div.rgb(0), [35, 75, 175]);
        assert_eq!(div.rgb(255), [180, 25, 40]);
        assert!(div.rgb(128).iter().all(|&c| c > 235), "{:?}", div.rgb(128));
    }

    #[test]
    fn sequential_maps_get_lighter() {
        for name in [
            "grey", "thermal", "hot", "viridis", "magma", "inferno", "plasma", "red", "green",
            "blue", "yellow", "purple", "ice", "bronze",
        ] {
            let p = bundled_palette(name).unwrap();
            for i in 1..p.len() {
                assert!(
                    luma(p.rgb(i)) + 0.5 >= luma(p.rgb(i - 1)),
                    "{name} gets darker at {i}"
                );
            }
            assert!(luma(p.rgb(255)) - luma(p.rgb(0)) > 100.0, "{name}");
        }
    }

    #[test]
    fn bands_are_distinct() {
        for n in [4, 6, 12, 16] {
            let p = bundled_palette(&format!("bands-{n}")).unwrap();
            assert_eq!(p.len(), n);
            for w in p.colors().windows(2) {
                assert_ne!(w[0], w[1], "bands-{n}");
            }
        }
    }

    #[test]
    fn names_resolve_case_insensitively_with_aliases() {
        assert_eq!(resolve_palette_name("thermal"), Some("thermal"));
        assert_eq!(resolve_palette_name(" Viridis "), Some("viridis"));
        assert_eq!(resolve_palette_name("IRON"), Some("thermal"));
        assert_eq!(resolve_palette_name("iron"), Some("thermal"));
        assert_eq!(resolve_palette_name("greyscal"), Some("grey"));
        assert_eq!(resolve_palette_name("invert"), Some("grey-inverted"));
        assert_eq!(resolve_palette_name("cntour12"), Some("bands-12"));
        assert_eq!(resolve_palette_name("RAIN"), Some("rainbow"));
        assert_eq!(resolve_palette_name("nope"), None);
        assert_eq!(resolve_palette_name(""), None);
        let p = bundled_palette("IRON").unwrap();
        assert_eq!(p.name, "thermal");
        assert_eq!(p, bundled_palette("thermal").unwrap());
        assert!(bundled_palette("nope").is_none());
    }

    #[test]
    fn every_former_name_resolves() {
        // The 38 palette names racs-explorer shipped before its own set.
        let former = [
            "autumn", "bicolor", "blue2", "cntour04", "cntour06", "cntour12", "cntour16", "flame",
            "flame2", "flame3", "gold", "gold_bro", "goldorng", "green1", "green2", "grenscal",
            "greyscal", "greyscl", "hotcoal", "iceberg", "invert", "IRON", "limegren", "liteblue",
            "litepurp", "neon", "pinkscal", "rainbow1", "rainbow2", "RAIN", "red", "rust",
            "sailing", "sunset", "titanium", "tsa", "tsa_inv", "yellow",
        ];
        assert_eq!(former.len(), 38);
        for name in former {
            assert!(bundled_palette(name).is_some(), "{name}");
        }
        for (old, new) in palette_aliases() {
            assert!(
                SPECS.iter().any(|s| s.name == *new),
                "alias {old} → unknown {new}"
            );
            assert!(
                !SPECS.iter().any(|s| s.name.eq_ignore_ascii_case(old)),
                "alias {old} shadows a bundled name"
            );
        }
    }

    #[test]
    fn lut_mapping() {
        // n = 256, range 0..255 → identity
        for v in 0..256 {
            assert_eq!(lut_index(v, 0, 255, 256), v as usize, "{v}");
        }
        assert_eq!(lut_index(5, 10, 20, 256), 0);
        assert_eq!(lut_index(10, 10, 20, 256), 0);
        assert_eq!(lut_index(20, 10, 20, 256), 255);
        assert_eq!(lut_index(25, 10, 20, 256), 255);
        // k = 4/11: (15-10)*4/11 = 1.8 → 1
        assert_eq!(lut_index(15, 10, 20, 4), 1);
        // min > max → min = max
        assert_eq!(lut_index(7, 30, 20, 4), 0);
        assert_eq!(lut_index(25, 30, 20, 4), 3);
        let lut = build_lut(100, 200, 16, 65536);
        assert_eq!(lut.len(), 65536);
        assert_eq!(lut[0], 0);
        assert_eq!(lut[150], 7);
        assert_eq!(lut[65535], 15);
    }

    #[test]
    fn slider_helpers() {
        assert_eq!(auto_range([0, 5, 3, 9], true), Some((0, 9)));
        assert_eq!(auto_range([0, 5, 3, 9], false), Some((3, 9)));
        assert_eq!(auto_range([0, 0], false), None);
        let v = DataView::from_u16(vec![0, 4, 2, 8], 2, 2);
        assert_eq!(view_auto_range(&v, false), Some((2, 8)));
        assert_eq!(zoom_range(100, 1000), (0, 1500));
        assert_eq!(zoom_range(800, 1000), (300, 1500));
        assert_eq!(zoom_range(10, 3), (9, 4));
    }
}
