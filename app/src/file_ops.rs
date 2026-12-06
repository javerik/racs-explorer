//! File menu operations on images (F-407, F-601..F-603): open / save TIFF, export
//! `.bin` / `.xyz` / `.stl`. Formats live in rx-io; this module picks files and adapts data.

use std::path::{Path, PathBuf};

use rx_camera::acquisition::Frame;
use rx_io::{Image16, Image8, ImageRef};

use crate::image_view::{decode, Decoded};

/// Directory part of `path` as a string for the persisted folders.
pub fn dir_of(path: &Path) -> String {
    path.parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn dialog(folder: &str) -> rfd::FileDialog {
    let d = rfd::FileDialog::new();
    if folder.is_empty() {
        d
    } else {
        d.set_directory(folder)
    }
}

pub fn pick_open_tiff(folder: &str) -> Option<PathBuf> {
    dialog(folder)
        .add_filter("TIFF", &["tif", "tiff", "TIF", "TIFF"])
        .pick_file()
}

pub fn pick_save_tiff(folder: &str) -> Option<PathBuf> {
    dialog(folder)
        .add_filter("TIFF", &["tif", "tiff"])
        .set_file_name("image.tif")
        .save_file()
}

pub fn pick_open_script(folder: &str) -> Option<PathBuf> {
    dialog(folder).add_filter("Lua", &["lua"]).pick_file()
}

pub fn pick_save_script(folder: &str) -> Option<PathBuf> {
    dialog(folder)
        .add_filter("Lua", &["lua"])
        .set_file_name("script.lua")
        .save_file()
}

pub fn pick_open_chat(folder: &str) -> Option<PathBuf> {
    dialog(folder).add_filter("JSON", &["json"]).pick_file()
}

pub fn pick_save_chat(folder: &str) -> Option<PathBuf> {
    dialog(folder)
        .add_filter("JSON", &["json"])
        .set_file_name("chat.json")
        .save_file()
}

/// `id`: the plugin's, for the file name.
pub fn pick_save_plugin(folder: &str, id: &str) -> Option<PathBuf> {
    dialog(folder)
        .add_filter("Plugin package", &["zip"])
        .set_file_name(format!("{}.zip", id.trim()))
        .save_file()
}

/// `name`: the key's, for the file name.
pub fn pick_save_key(folder: &str, name: &str) -> Option<PathBuf> {
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' {
                c
            } else {
                '-'
            }
        })
        .collect();
    dialog(folder)
        .add_filter("Public key", &["pub"])
        .set_file_name(format!("{name}.pub"))
        .save_file()
}

pub fn pick_export(folder: &str) -> Option<PathBuf> {
    dialog(folder)
        .add_filter("Raw payload", &["bin"])
        .add_filter("Point list", &["xyz"])
        .add_filter("STL mesh", &["stl"])
        .set_file_name("image.bin")
        .save_file()
}

/// File → Open Graphics File: an 8/16-bit grey TIFF as a one-part frame.
pub fn load_tiff(path: &Path, frame_id: u64) -> Result<Frame, String> {
    let img = rx_io::tiff_io::open_tiff(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (bits16, data) = match img.pixels {
        rx_io::tiff_io::TiffPixels::U8(v) => (false, v),
        rx_io::tiff_io::TiffPixels::U16(v) => {
            (true, v.iter().flat_map(|x| x.to_le_bytes()).collect())
        }
    };
    Ok(Frame::from_gray(
        frame_id, img.width, img.height, bits16, data,
    ))
}

/// All parts of `frame`, decoded.
fn parts(frame: &Frame) -> Vec<Decoded> {
    (0..frame.layout.parts.len())
        .filter_map(|i| decode(frame, i))
        .collect()
}

/// 8-bit parts narrowed back from the widened view values.
fn narrow(d: &Decoded) -> Vec<u8> {
    d.values().iter().map(|&v| v as u8).collect()
}

fn image_ref<'a>(d: &'a Decoded, narrowed: &'a Option<Vec<u8>>) -> ImageRef<'a> {
    match narrowed {
        Some(b) => ImageRef::U8(Image8 {
            width: d.width as u32,
            height: d.height as u32,
            data: b,
        }),
        None => ImageRef::U16(Image16 {
            width: d.width as u32,
            height: d.height as u32,
            data: d.values(),
        }),
    }
}

/// File → Save Image As Tiff: every part, `_N` suffixes for more than one.
pub fn save_tiff(path: &Path, frame: &Frame) -> Result<Vec<PathBuf>, String> {
    let decoded = parts(frame);
    let narrowed: Vec<Option<Vec<u8>>> = decoded
        .iter()
        .map(|d| (d.bits == 8).then(|| narrow(d)))
        .collect();
    let refs: Vec<ImageRef<'_>> = decoded
        .iter()
        .zip(&narrowed)
        .map(|(d, n)| image_ref(d, n))
        .collect();
    rx_io::tiff_io::save_tiff_views(path, &refs).map_err(|e| e.to_string())
}

/// File → Export Image: `.bin` (whole payload of the latest frame), `.xyz` / `.stl` (active
/// part, pixel units; mm in M7). The extension decides the format. Returns what was written.
pub fn export_image(
    path: &Path,
    frame: &Frame,
    active: Option<&Decoded>,
) -> Result<String, String> {
    let ext = path
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let res = match (ext.as_str(), active) {
        ("bin", _) | ("", _) => {
            rx_io::bin::save_bin(path, &frame.data).map(|()| format!("{} bytes", frame.data.len()))
        }
        ("xyz", Some(d)) => {
            let n = (d.bits == 8).then(|| narrow(d));
            rx_io::xyz::save_xyz_raw(path, image_ref(d, &n)).map(|l| format!("{l} points"))
        }
        ("stl", Some(d)) => {
            let img = Image16 {
                width: d.width as u32,
                height: d.height as u32,
                data: d.values(),
            };
            rx_io::stl::save_stl(path, img, &rx_io::pixel_mapping).map(|t| format!("{t} triangles"))
        }
        (_, None) => return Err("no image part to export".into()),
        (other, _) => return Err(format!("unknown export format .{other}")),
    };
    res.map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiff_roundtrip_through_frame() {
        let dir = std::env::temp_dir().join(format!("rx-fileops-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t16.tif");
        let data: Vec<u16> = (0..12).map(|v| v * 1000).collect();
        rx_io::tiff_io::save_tiff16(
            &path,
            Image16 {
                width: 4,
                height: 3,
                data: &data,
            },
        )
        .unwrap();
        let frame = load_tiff(&path, 7).unwrap();
        let d = decode(&frame, 0).unwrap();
        assert_eq!((d.width, d.height, d.bits), (4, 3, 16));
        assert_eq!(d.values(), &data[..]);

        let path8 = dir.join("t8.tif");
        let data8: Vec<u8> = (0..6).collect();
        rx_io::tiff_io::save_tiff8(
            &path8,
            Image8 {
                width: 3,
                height: 2,
                data: &data8,
            },
        )
        .unwrap();
        let d = decode(&load_tiff(&path8, 8).unwrap(), 0).unwrap();
        assert_eq!(d.bits, 8);
        assert_eq!(narrow(&d), data8);
        std::fs::remove_dir_all(&dir).ok();
    }
}
