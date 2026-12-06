//! 8/16-bit grayscale TIFF read/write.
//!
//! Layout of written files: one IFD, uncompressed, `PhotometricInterpretation =
//! MinIsBlack`, one sample per pixel, `SampleFormat = Uint`, `RowsPerStrip = 1`, 72 dpi (unit inch),
//! planar config contiguous, `Software = "racs-explorer"`.
//!
//! Reading accepts any 8- or 16-bit single-channel TIFF the `tiff` crate decodes (any strip/tile
//! layout, LZW/Deflate/PackBits/... compression). Only the first IFD is read.
//!
//! Multi-view saves go through [`multi_part_paths`]: with more than one view, `dir/name.tif`
//! becomes `dir/name_0.tif`, `dir/name_1.tif`, ...

use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

use tiff::decoder::{Decoder, DecodingResult};
use tiff::encoder::{colortype, Rational, TiffEncoder};
use tiff::tags::{ResolutionUnit, Tag};
use tiff::ColorType;

use crate::{Image16, Image8, ImageRef, IoError, Result};

/// Value of the TIFF `Software` tag.
pub const SOFTWARE: &str = "racs-explorer";

/// Pixel data of a decoded TIFF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TiffPixels {
    U8(Vec<u8>),
    U16(Vec<u16>),
}

/// A decoded grayscale TIFF.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TiffImage {
    pub width: u32,
    pub height: u32,
    pub pixels: TiffPixels,
}

impl TiffImage {
    /// Bits per sample (8 or 16).
    pub fn bits(&self) -> u8 {
        match self.pixels {
            TiffPixels::U8(_) => 8,
            TiffPixels::U16(_) => 16,
        }
    }
}

macro_rules! write_gray {
    ($w:expr, $ct:ty, $img:expr) => {{
        let img = $img;
        let n = crate::check_dims(img.width, img.height, img.data.len())?;
        let mut enc = TiffEncoder::new($w)?;
        let mut image = enc.new_image::<$ct>(img.width, img.height)?;
        image.rows_per_strip(1)?;
        image.resolution(ResolutionUnit::Inch, Rational { n: 72, d: 1 });
        image.encoder().write_tag(Tag::Software, SOFTWARE)?;
        image.encoder().write_tag(Tag::PlanarConfiguration, 1u16)?;
        image.write_data(&img.data[..n])?;
        Ok(())
    }};
}

/// Writes an 8-bit grayscale TIFF.
pub fn write_tiff8<W: Write + Seek>(w: W, img: Image8<'_>) -> Result<()> {
    write_gray!(w, colortype::Gray8, img)
}

/// Writes a 16-bit grayscale TIFF.
pub fn write_tiff16<W: Write + Seek>(w: W, img: Image16<'_>) -> Result<()> {
    write_gray!(w, colortype::Gray16, img)
}

/// Saves an 8-bit grayscale TIFF file.
pub fn save_tiff8(path: &Path, img: Image8<'_>) -> Result<()> {
    write_tiff8(crate::create(path)?, img)
}

/// Saves a 16-bit grayscale TIFF file.
pub fn save_tiff16(path: &Path, img: Image16<'_>) -> Result<()> {
    write_tiff16(crate::create(path)?, img)
}

/// Reads the first image of an 8- or 16-bit single-channel TIFF.
pub fn read_tiff<R: Read + Seek>(r: R) -> Result<TiffImage> {
    let mut dec = Decoder::new(r)?;
    let (width, height) = dec.dimensions()?;
    match dec.colortype()? {
        ColorType::Gray(8) | ColorType::Gray(16) => {}
        other => {
            return Err(IoError::Unsupported(format!(
                "TIFF color type {other:?} (only 8/16-bit grayscale)"
            )))
        }
    }
    let pixels = match dec.read_image()? {
        DecodingResult::U8(v) => TiffPixels::U8(v),
        DecodingResult::U16(v) => TiffPixels::U16(v),
        _ => return Err(IoError::Unsupported("TIFF sample format".into())),
    };
    Ok(TiffImage {
        width,
        height,
        pixels,
    })
}

/// Opens and reads a TIFF file, see [`read_tiff`].
pub fn open_tiff(path: &Path) -> Result<TiffImage> {
    read_tiff(std::io::BufReader::new(std::fs::File::open(path)?))
}

/// File names for a save of `count` views. One view keeps `path` unchanged; more views get
/// `<stem>_<idx>.<ext>` in the same directory.
///
/// The stem reaches up to the last dot, so `scan.v2.tif` becomes `scan.v2_0.tif` instead of
/// silently dropping `.v2`.
pub fn multi_part_paths(path: &Path, count: usize) -> Vec<PathBuf> {
    if count <= 1 {
        return vec![path.to_path_buf(); count];
    }
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path.extension().map(|e| e.to_string_lossy().into_owned());
    (0..count)
        .map(|i| {
            let name = match &ext {
                Some(ext) => format!("{stem}_{i}.{ext}"),
                None => format!("{stem}_{i}"),
            };
            path.with_file_name(name)
        })
        .collect()
}

/// Saves all views using [`multi_part_paths`]; returns the written paths.
pub fn save_tiff_views(path: &Path, views: &[ImageRef<'_>]) -> Result<Vec<PathBuf>> {
    let paths = multi_part_paths(path, views.len());
    for (p, v) in paths.iter().zip(views) {
        match *v {
            ImageRef::U8(img) => save_tiff8(p, img)?,
            ImageRef::U16(img) => save_tiff16(p, img)?,
        }
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use tiff::tags::Tag;

    fn encode16(img: Image16<'_>) -> Vec<u8> {
        let mut c = Cursor::new(Vec::new());
        write_tiff16(&mut c, img).unwrap();
        c.into_inner()
    }

    #[test]
    fn roundtrip_16() {
        let data: Vec<u16> = (0..12).map(|i| i * 5000).collect();
        let img = Image16 {
            width: 4,
            height: 3,
            data: &data,
        };
        let bytes = encode16(img);
        let back = read_tiff(Cursor::new(bytes)).unwrap();
        assert_eq!(back.width, 4);
        assert_eq!(back.height, 3);
        assert_eq!(back.bits(), 16);
        assert_eq!(back.pixels, TiffPixels::U16(data));
    }

    #[test]
    fn roundtrip_8() {
        let data: Vec<u8> = (0..6).map(|i| i * 40).collect();
        let mut c = Cursor::new(Vec::new());
        write_tiff8(
            &mut c,
            Image8 {
                width: 3,
                height: 2,
                data: &data,
            },
        )
        .unwrap();
        let back = read_tiff(Cursor::new(c.into_inner())).unwrap();
        assert_eq!((back.width, back.height, back.bits()), (3, 2, 8));
        assert_eq!(back.pixels, TiffPixels::U8(data));
    }

    #[test]
    fn written_tags_match_the_layout() {
        let data = [1u16, 2, 3, 4, 5, 6];
        let bytes = encode16(Image16 {
            width: 2,
            height: 3,
            data: &data,
        });
        let mut dec = Decoder::new(Cursor::new(bytes)).unwrap();
        let u = |dec: &mut Decoder<_>, t| dec.get_tag_u32(t).unwrap();
        assert_eq!(u(&mut dec, Tag::RowsPerStrip), 1);
        assert_eq!(u(&mut dec, Tag::Compression), 1);
        assert_eq!(u(&mut dec, Tag::PhotometricInterpretation), 1); // MinIsBlack
        assert_eq!(u(&mut dec, Tag::SamplesPerPixel), 1);
        assert_eq!(u(&mut dec, Tag::BitsPerSample), 16);
        assert_eq!(u(&mut dec, Tag::ResolutionUnit), 2); // inch
        assert_eq!(u(&mut dec, Tag::PlanarConfiguration), 1);
        assert_eq!(dec.get_tag_ascii_string(Tag::Software).unwrap(), SOFTWARE);
        let xres = dec.get_tag_u32_vec(Tag::XResolution).unwrap();
        assert_eq!(xres, vec![72, 1]);
        // 3 strips of one row (2 px * 2 bytes) each.
        assert_eq!(
            dec.get_tag_u32_vec(Tag::StripByteCounts).unwrap(),
            [4, 4, 4]
        );
    }

    #[test]
    fn golden_header_and_pixel_bytes() {
        let bytes = encode16(Image16 {
            width: 2,
            height: 1,
            data: &[0x1234, 0xABCD],
        });
        // Little-endian classic TIFF.
        assert_eq!(&bytes[..4], b"II*\0");
        // Uncompressed little-endian pixel data is present verbatim.
        assert!(bytes.windows(4).any(|w| w == [0x34, 0x12, 0xCD, 0xAB]));
    }

    #[test]
    fn reads_compressed_tiff() {
        let data: Vec<u16> = (0..64).map(|i| (i % 7) * 100).collect();
        let mut c = Cursor::new(Vec::new());
        TiffEncoder::new(&mut c)
            .unwrap()
            .with_compression(tiff::encoder::Compression::Lzw)
            .write_image::<colortype::Gray16>(8, 8, &data)
            .unwrap();
        let back = read_tiff(Cursor::new(c.into_inner())).unwrap();
        assert_eq!(back.pixels, TiffPixels::U16(data));
    }

    #[test]
    fn rejects_rgb() {
        let mut c = Cursor::new(Vec::new());
        TiffEncoder::new(&mut c)
            .unwrap()
            .write_image::<colortype::RGB8>(1, 1, &[1, 2, 3])
            .unwrap();
        assert!(matches!(
            read_tiff(Cursor::new(c.into_inner())),
            Err(IoError::Unsupported(_))
        ));
    }

    #[test]
    fn rejects_short_buffer() {
        let mut c = Cursor::new(Vec::new());
        let r = write_tiff16(
            &mut c,
            Image16 {
                width: 4,
                height: 4,
                data: &[0; 3],
            },
        );
        assert!(matches!(r, Err(IoError::BadDimensions { .. })));
    }

    #[test]
    fn multi_part_names() {
        let p = Path::new("/tmp/out/scan.tif");
        assert_eq!(multi_part_paths(p, 1), vec![p.to_path_buf()]);
        assert_eq!(
            multi_part_paths(p, 2),
            vec![
                PathBuf::from("/tmp/out/scan_0.tif"),
                PathBuf::from("/tmp/out/scan_1.tif")
            ]
        );
        assert_eq!(multi_part_paths(Path::new("x"), 2)[1], PathBuf::from("x_1"));
        assert!(multi_part_paths(p, 0).is_empty());
    }

    #[test]
    fn save_views_to_disk() {
        let dir = std::env::temp_dir().join(format!("rx-io-tiff-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let a = [1u8, 2, 3, 4];
        let b = [10u16, 20, 30, 40];
        let paths = save_tiff_views(
            &dir.join("v.tif"),
            &[
                ImageRef::U8(Image8 {
                    width: 2,
                    height: 2,
                    data: &a,
                }),
                ImageRef::U16(Image16 {
                    width: 2,
                    height: 2,
                    data: &b,
                }),
            ],
        )
        .unwrap();
        assert_eq!(
            open_tiff(&paths[0]).unwrap().pixels,
            TiffPixels::U8(a.to_vec())
        );
        assert_eq!(
            open_tiff(&paths[1]).unwrap().pixels,
            TiffPixels::U16(b.to_vec())
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
