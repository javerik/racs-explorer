//! Typed read-only views over the parts of a frame.
//!
//! 8-bit parts borrow the payload directly. Parts with more than 8 bits are decoded into an
//! owned `u16` buffer: little-endian words are copied (the payload carries no alignment
//! guarantee and this crate forbids `unsafe`), packed formats are unpacked.

use crate::layout::PartDesc;
use crate::pixel::{self, Packing, PixelFormat, ViewDepth};

/// 8-bit view borrowing the payload.
#[derive(Debug, Clone, Copy)]
pub struct View8<'a> {
    pub data: &'a [u8],
    pub width: usize,
    pub height: usize,
    /// Bytes between row starts.
    pub stride: usize,
}

/// 16-bit view with its own buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View16 {
    pub data: Vec<u16>,
    pub width: usize,
    pub height: usize,
    /// Elements between row starts.
    pub stride: usize,
}

/// View over one image part.
#[derive(Debug, Clone)]
pub enum DataView<'a> {
    U8(View8<'a>),
    U16(View16),
}

impl<'a> DataView<'a> {
    /// Builds the view of `part` inside `payload`. Bytes missing at the end of the payload
    /// read as 0.
    pub fn from_part(payload: &'a [u8], part: &PartDesc) -> DataView<'a> {
        let w = part.width as usize;
        let h = part.height as usize;
        let start = part.offset.min(payload.len());
        let end = (part.offset + part.size).min(payload.len());
        let bytes = &payload[start..end];
        let fmt = part.pixel_format;
        match fmt.view_depth() {
            ViewDepth::U8 => DataView::U8(View8 {
                data: bytes,
                width: w,
                height: h,
                stride: part.stride.max(w),
            }),
            ViewDepth::U16 => DataView::U16(decode16(bytes, fmt, w, h, part.stride)),
        }
    }

    /// Builds a 16-bit view over already decoded pixels (e.g. TIFF import, token decoder).
    pub fn from_u16(data: Vec<u16>, width: usize, height: usize) -> DataView<'static> {
        DataView::U16(View16 {
            data,
            width,
            height,
            stride: width,
        })
    }

    pub fn width(&self) -> usize {
        match self {
            DataView::U8(v) => v.width,
            DataView::U16(v) => v.width,
        }
    }

    pub fn height(&self) -> usize {
        match self {
            DataView::U8(v) => v.height,
            DataView::U16(v) => v.height,
        }
    }

    pub fn depth(&self) -> ViewDepth {
        match self {
            DataView::U8(_) => ViewDepth::U8,
            DataView::U16(_) => ViewDepth::U16,
        }
    }

    /// Pixel value, `None` outside the view. Missing payload bytes read as 0.
    pub fn get(&self, x: usize, y: usize) -> Option<u16> {
        if x >= self.width() || y >= self.height() {
            return None;
        }
        Some(match self {
            DataView::U8(v) => v.data.get(y * v.stride + x).copied().map_or(0, u16::from),
            DataView::U16(v) => v.data.get(y * v.stride + x).copied().unwrap_or(0),
        })
    }

    /// Iterates the values of row `y` (empty when out of range).
    pub fn row(&self, y: usize) -> impl Iterator<Item = u16> + '_ {
        let w = if y < self.height() { self.width() } else { 0 };
        (0..w).map(move |x| self.get(x, y).unwrap_or(0))
    }
}

fn decode16(bytes: &[u8], fmt: PixelFormat, w: usize, h: usize, stride: usize) -> View16 {
    let mut data = vec![0u16; w * h];
    let row_bytes = fmt.row_bytes(w);
    let stride = stride.max(row_bytes);
    let continuous = fmt.packing() == Packing::LsbBitStream
        && stride == row_bytes
        && !(w * fmt.bits_per_pixel() as usize).is_multiple_of(8);
    if continuous {
        // PFNC p formats without padding form one bit stream across rows.
        pixel::unpack_into(fmt, bytes, &mut data);
    } else {
        for (y, out) in data.chunks_mut(w.max(1)).enumerate().take(h) {
            let s = (y * stride).min(bytes.len());
            pixel::unpack_into(fmt, &bytes[s..], out);
        }
    }
    View16 {
        data,
        width: w,
        height: h,
        stride: w,
    }
}

/// Zeroes the part bytes behind the delivered rows of an incomplete part:
/// everything from `(row_bytes + padding) · delivered_height` to the end of the part.
pub fn zero_fill_incomplete(payload: &mut [u8], part: &PartDesc, delivered_height: u32) {
    let start = (part.offset + part.valid_bytes(delivered_height)).min(payload.len());
    let end = (part.offset + part.size).min(payload.len());
    if start < end {
        payload[start..end].fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::region_id::{Purpose, RegionId};

    fn part(fmt: PixelFormat, offset: usize, w: u32, h: u32, stride: usize) -> PartDesc {
        PartDesc {
            offset,
            size: stride * (h as usize - 1) + fmt.row_bytes(w as usize),
            width: w,
            height: h,
            pixel_format: fmt,
            purpose: Purpose::Range,
            region_id: RegionId(0),
            source_id: 0,
            stride,
            padding: 0,
            offset_x: 0,
            offset_y: 0,
        }
    }

    #[test]
    fn view8_with_stride() {
        let payload = [9, 1, 2, 0xAA, 3, 4, 0xBB];
        let v = DataView::from_part(&payload, &part(PixelFormat::Mono8, 1, 2, 2, 3));
        assert_eq!(v.depth(), ViewDepth::U8);
        assert_eq!(v.get(0, 0), Some(1));
        assert_eq!(v.get(1, 1), Some(4));
        assert_eq!(v.get(2, 0), None);
        assert_eq!(v.row(1).collect::<Vec<_>>(), vec![3, 4]);
    }

    #[test]
    fn view16_le_interleaved() {
        // two rows of 2 px, stride 8 bytes (another channel interleaved)
        let payload = [1, 0, 2, 0, 0xFF, 0xFF, 0xFF, 0xFF, 3, 0, 4, 1];
        let v = DataView::from_part(&payload, &part(PixelFormat::Mono16, 0, 2, 2, 8));
        assert_eq!(v.get(1, 0), Some(2));
        assert_eq!(v.get(1, 1), Some(0x104));
    }

    #[test]
    fn view_packed_continuous_stream() {
        // 3x2 Mono12p: 6 px in 9 bytes, rows not byte aligned (3*12 = 36 bits)
        let vals: [u16; 6] = [0x001, 0x002, 0x003, 0x004, 0x005, 0x006];
        let mut packed = vec![0u8; 9];
        for (i, &v) in vals.iter().enumerate() {
            for b in 0..12 {
                if (v >> b) & 1 == 1 {
                    let p = i * 12 + b;
                    packed[p / 8] |= 1 << (p % 8);
                }
            }
        }
        let mut pd = part(PixelFormat::Mono12p, 0, 3, 2, 5);
        pd.size = 9;
        let v = DataView::from_part(&packed, &pd);
        assert_eq!(v.get(0, 1), Some(4));
        assert_eq!(v.get(2, 1), Some(6));
    }

    #[test]
    fn view_gige_packed_rows() {
        let payload = [0x12, 0x63, 0x45, 0x00, 0x12, 0x63, 0x45, 0x00];
        let v = DataView::from_part(&payload, &part(PixelFormat::Mono12Packed, 0, 2, 2, 4));
        assert_eq!(v.get(0, 1), Some(0x123));
        assert_eq!(v.get(1, 1), Some(0x456));
    }

    #[test]
    fn truncated_payload_reads_zero() {
        let payload = [5u8, 6];
        let v = DataView::from_part(&payload, &part(PixelFormat::Mono8, 0, 2, 2, 2));
        assert_eq!(v.get(1, 0), Some(6));
        assert_eq!(v.get(1, 1), Some(0));
    }

    #[test]
    fn zero_fill() {
        let mut payload = vec![0xEEu8; 12];
        let mut pd = part(PixelFormat::Mono8, 2, 3, 3, 3);
        pd.padding = 0;
        zero_fill_incomplete(&mut payload, &pd, 1);
        assert_eq!(&payload[..5], &[0xEE; 5]);
        assert_eq!(&payload[5..11], &[0; 6]);
        assert_eq!(payload[11], 0xEE);
        // fully delivered → untouched
        let mut p2 = vec![1u8; 12];
        zero_fill_incomplete(&mut p2, &pd, 3);
        assert!(p2.iter().all(|&b| b == 1));
    }
}
