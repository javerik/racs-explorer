//! LinePlot profile export to CSV and JSON.
//!
//! **CSV**: header `line1-x,line1-y,line2-x,line2-y,...` in series order, then one row per point
//! index up to the longest series; values in fixed notation with 10 decimals. A series shorter
//! than the longest one gets two empty fields (`,`) in the remaining rows, so every row has
//! `2 * series` columns.
//!
//! **JSON** (4-space indented, sorted keys):
//! ```json
//! { "plotOptions": {...passthrough...},
//!   "rects": [ { "height": 1, "width": 100, "x": 0, "y": 10 } ],
//!   "series": [ { "color": "#rrggbb", "name": "Active Part #1",
//!                 "points": [ { "x": 0, "y": 512.5 } ],
//!                 "statistics": { "count": 1, "max": .., "mean": .., "min": .., "range": .., "std": .. } } ],
//!   "timestamp": "2026-12-02T10:15:00Z",
//!   "version": 1 }
//! ```
//! Numbers that are whole are written as integers, non-finite numbers as `null`.
//! Statistics are computed over the exported points' y values
//! (population standard deviation); see [`ProfileStats`].
//!
//! Default file name: [`default_file_stem`] = `linedisplay_export_yyyyMMdd_hhmmss` (local time),
//! plus `.csv` / `.json`.

use std::io::Write;
use std::path::Path;

use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};

use crate::Result;

/// JSON format version written to `"version"`.
pub const JSON_VERSION: i64 = 1;

/// One exported line.
#[derive(Debug, Clone, PartialEq)]
pub struct Profile {
    /// e.g. `"Active Part #1"` or `"<view title> #<rect>"`.
    pub name: String,
    /// RGB; written as `#rrggbb`.
    pub color: [u8; 3],
    /// `[x, y]` points in plot units.
    pub points: Vec<[f64; 2]>,
}

/// Statistics over the y values of a profile.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ProfileStats {
    pub count: u64,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    /// Population standard deviation.
    pub std: f64,
    pub range: f64,
}

impl ProfileStats {
    /// Computes the statistics; all zero for an empty profile.
    pub fn from_points(points: &[[f64; 2]]) -> Self {
        if points.is_empty() {
            return Self::default();
        }
        let n = points.len() as f64;
        let (mut min, mut max, mut sum) = (f64::INFINITY, f64::NEG_INFINITY, 0.0);
        for p in points {
            min = min.min(p[1]);
            max = max.max(p[1]);
            sum += p[1];
        }
        let mean = sum / n;
        let var = points.iter().map(|p| (p[1] - mean).powi(2)).sum::<f64>() / n;
        Self {
            count: points.len() as u64,
            min,
            max,
            mean,
            std: var.sqrt(),
            range: (max - min).abs(),
        }
    }
}

/// Rectangle of a line selection in image pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// The LinePlot options stored in `"plotOptions"`. [`write_json`] takes any JSON value,
/// this is a convenience builder for the usual set.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlotOptions {
    pub metric: bool,
    pub pixel_unit: bool,
    pub absolute: bool,
    pub no_zeros: bool,
    /// `"raw"`, `"fit"` or `"dTrend"`.
    pub overlay_mode: String,
}

impl PlotOptions {
    pub fn to_json(&self) -> Value {
        json!({
            "metric": self.metric,
            "pixelUnit": self.pixel_unit,
            "absolute": self.absolute,
            "noZeros": self.no_zeros,
            "overlayMode": self.overlay_mode,
        })
    }
}

/// `linedisplay_export_yyyyMMdd_hhmmss` for the given local time.
pub fn default_file_stem(now: NaiveDateTime) -> String {
    format!("linedisplay_export_{}", now.format("%Y%m%d_%H%M%S"))
}

/// [`default_file_stem`] for the current local time.
pub fn default_file_stem_now() -> String {
    default_file_stem(chrono::Local::now().naive_local())
}

/// Writes the CSV export.
pub fn write_csv<W: Write>(w: W, series: &[Profile]) -> Result<()> {
    let mut w = std::io::BufWriter::new(w);
    let header: Vec<String> = (1..=series.len())
        .map(|i| format!("line{i}-x,line{i}-y"))
        .collect();
    writeln!(w, "{}", header.join(","))?;
    let rows = series.iter().map(|s| s.points.len()).max().unwrap_or(0);
    for row in 0..rows {
        for (si, s) in series.iter().enumerate() {
            if si > 0 {
                w.write_all(b",")?;
            }
            match s.points.get(row) {
                Some(p) => write!(w, "{:.10},{:.10}", p[0], p[1])?,
                None => w.write_all(b",")?,
            }
        }
        w.write_all(b"\n")?;
    }
    w.flush()?;
    Ok(())
}

/// Saves the CSV export.
pub fn save_csv(path: &Path, series: &[Profile]) -> Result<()> {
    write_csv(std::fs::File::create(path)?, series)
}

/// A JSON number: whole numbers as integers, NaN/inf as null.
fn num(v: f64) -> Value {
    const EXACT: f64 = 9_007_199_254_740_992.0; // 2^53
    if !v.is_finite() {
        Value::Null
    } else if v.fract() == 0.0 && v.abs() < EXACT {
        Value::from(v as i64)
    } else {
        Value::from(v)
    }
}

/// Builds the JSON document.
pub fn to_json(
    series: &[Profile],
    plot_options: Value,
    rects: &[Rect],
    timestamp: DateTime<Utc>,
) -> Value {
    let rects: Vec<Value> = rects
        .iter()
        .map(|r| json!({"x": r.x, "y": r.y, "width": r.width, "height": r.height}))
        .collect();
    let series: Vec<Value> = series
        .iter()
        .map(|s| {
            let st = ProfileStats::from_points(&s.points);
            let points: Vec<Value> = s
                .points
                .iter()
                .map(|p| json!({"x": num(p[0]), "y": num(p[1])}))
                .collect();
            let [r, g, b] = s.color;
            json!({
                "name": s.name,
                "color": format!("#{r:02x}{g:02x}{b:02x}"),
                "points": points,
                "statistics": {
                    "count": st.count,
                    "min": num(st.min),
                    "max": num(st.max),
                    "mean": num(st.mean),
                    "std": num(st.std),
                    "range": num(st.range),
                },
            })
        })
        .collect();
    let mut root = Map::new();
    root.insert("version".into(), JSON_VERSION.into());
    root.insert(
        "timestamp".into(),
        timestamp.to_rfc3339_opts(SecondsFormat::Secs, true).into(),
    );
    root.insert("plotOptions".into(), plot_options);
    root.insert("rects".into(), rects.into());
    root.insert("series".into(), series.into());
    Value::Object(root)
}

/// Writes the JSON export with 4-space indentation.
pub fn write_json<W: Write>(
    w: W,
    series: &[Profile],
    plot_options: Value,
    rects: &[Rect],
    timestamp: DateTime<Utc>,
) -> Result<()> {
    let mut w = std::io::BufWriter::new(w);
    let doc = to_json(series, plot_options, rects, timestamp);
    let fmt = serde_json::ser::PrettyFormatter::with_indent(b"    ");
    let mut ser = serde_json::Serializer::with_formatter(&mut w, fmt);
    serde::Serialize::serialize(&doc, &mut ser)?;
    w.write_all(b"\n")?;
    w.flush()?;
    Ok(())
}

/// Saves the JSON export stamped with the current UTC time.
pub fn save_json(
    path: &Path,
    series: &[Profile],
    plot_options: Value,
    rects: &[Rect],
) -> Result<()> {
    write_json(
        std::fs::File::create(path)?,
        series,
        plot_options,
        rects,
        Utc::now(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{NaiveDate, TimeZone};

    fn series() -> Vec<Profile> {
        vec![
            Profile {
                name: "Active Part #1".into(),
                color: [0, 0, 0],
                points: vec![[0.0, 10.0], [1.0, 20.5], [2.0, 30.0]],
            },
            Profile {
                name: "Range #1".into(),
                color: [255, 128, 1],
                points: vec![[0.0, 1.0 / 3.0]],
            },
        ]
    }

    #[test]
    fn csv_golden() {
        let mut out = Vec::new();
        write_csv(&mut out, &series()).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "line1-x,line1-y,line2-x,line2-y\n\
             0.0000000000,10.0000000000,0.0000000000,0.3333333333\n\
             1.0000000000,20.5000000000,,\n\
             2.0000000000,30.0000000000,,\n"
        );
    }

    #[test]
    fn csv_ragged_first_column() {
        let mut s = series();
        s.swap(0, 1);
        let mut out = Vec::new();
        write_csv(&mut out, &s).unwrap();
        let text = String::from_utf8(out).unwrap();
        let last = text.lines().last().unwrap();
        assert_eq!(last, ",,2.0000000000,30.0000000000");
        assert!(text.lines().all(|l| l.split(',').count() == 4));
    }

    #[test]
    fn stats_match_compute_statistics() {
        let st = ProfileStats::from_points(&[
            [0.0, 2.0],
            [1.0, 4.0],
            [2.0, 4.0],
            [3.0, 4.0],
            [4.0, 5.0],
            [5.0, 5.0],
            [6.0, 7.0],
            [7.0, 9.0],
        ]);
        assert_eq!(st.count, 8);
        assert_eq!(
            (st.min, st.max, st.mean, st.std, st.range),
            (2.0, 9.0, 5.0, 2.0, 7.0)
        );
        assert_eq!(ProfileStats::from_points(&[]), ProfileStats::default());
    }

    #[test]
    fn json_structure_and_roundtrip() {
        let ts = Utc.with_ymd_and_hms(2026, 12, 2, 10, 15, 0).unwrap();
        let opts = PlotOptions {
            no_zeros: true,
            overlay_mode: "raw".into(),
            ..Default::default()
        };
        let rects = [Rect {
            x: 0,
            y: 10,
            width: 100,
            height: 1,
        }];
        let mut out = Vec::new();
        write_json(&mut out, &series(), opts.to_json(), &rects, ts).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("\n    \"plotOptions\": {\n        \"absolute\": false,"));
        assert!(text.contains("\"x\": 1,"), "whole numbers as integers");

        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(v["timestamp"], "2026-12-02T10:15:00Z");
        assert_eq!(v["plotOptions"]["overlayMode"], "raw");
        assert_eq!(v["plotOptions"]["noZeros"], true);
        assert_eq!(
            v["rects"][0],
            json!({"x": 0, "y": 10, "width": 100, "height": 1})
        );
        let s0 = &v["series"][0];
        assert_eq!(s0["name"], "Active Part #1");
        assert_eq!(s0["color"], "#000000");
        assert_eq!(s0["points"][1], json!({"x": 1, "y": 20.5}));
        assert_eq!(s0["statistics"]["count"], 3);
        assert_eq!(s0["statistics"]["min"], 10);
        assert_eq!(s0["statistics"]["range"], 20);
        assert_eq!(v["series"][1]["color"], "#ff8001");
    }

    #[test]
    fn non_finite_is_null() {
        assert_eq!(num(f64::NAN), Value::Null);
        assert_eq!(num(2.5), json!(2.5));
        assert_eq!(num(-3.0), json!(-3));
    }

    #[test]
    fn default_name() {
        let t = NaiveDate::from_ymd_opt(2026, 1, 2)
            .unwrap()
            .and_hms_opt(3, 4, 5)
            .unwrap();
        assert_eq!(default_file_stem(t), "linedisplay_export_20260102_030405");
        assert!(default_file_stem_now().starts_with("linedisplay_export_"));
    }
}
