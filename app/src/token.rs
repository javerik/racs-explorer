//! WARP token parts (purpose 42) decoded through the optional token decoder library (F-902): the
//! raw part is a 3072×64 u16 token image, the result is the region (part width × height). The
//! library and the decoder handle live on the image render thread (`crate::render`; the handle
//! is not `Send`, so the state is thread-local) and are reopened when the region changes.
//!
//! With the "Show token decoder overlay" preference the library also returns an ARGB overlay,
//! which is drawn over the image; after each successful decode
//! `token_decoder_last_statistic` is drained into [`TokenOut::stats`] for the Info panel,
//! and failures are counted for the Info panel too.

use std::cell::RefCell;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use rx_token::{Decoder, OpenParams, TokenDecoderLib, TOKEN_INPUT_SAMPLES, TOKEN_INPUT_WIDTH};

#[derive(Default)]
struct State {
    /// File or folder from the preferences, empty = search.
    library: String,
    lib: Option<Result<TokenDecoderLib, String>>,
    /// (region width, height, y offset) the decoder was opened for.
    dec: Option<((u32, u32, u32), Decoder)>,
    options: String,
    applied: Option<String>,
    overlay: bool,
}

/// Failed decodes since start; read by the GUI thread while the render thread decodes.
static ERRORS: AtomicU64 = AtomicU64::new(0);

/// Result of one decode.
pub struct TokenOut {
    pub values: Vec<u16>,
    /// ARGB32 per region pixel (`0xAARRGGBB`), when the overlay preference is on.
    pub overlay: Option<Vec<u32>>,
    /// Decoder statistics lines (`token_decoder_last_statistic`).
    pub stats: String,
}

/// "Show token decoder overlay" preference.
pub fn set_overlay(on: bool) {
    STATE.with(|s| s.borrow_mut().overlay = on);
}

/// Library path from the preferences (empty = search). Returns true when it changed: the next
/// decode then loads the library again.
pub fn set_library(path: &str) -> bool {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.library == path {
            return false;
        }
        s.library = path.into();
        s.lib = None;
        s.dec = None;
        true
    })
}

/// Failed decodes since start (Info panel).
pub fn error_count() -> u64 {
    ERRORS.load(Ordering::Relaxed)
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Decoder options string (Preferences "Token Decoder options").
pub fn set_options(opts: &str) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        if s.options != opts {
            s.options = opts.to_string();
        }
    });
}

/// Decodes the raw token bytes (little-endian u16, zero-padded to 3072×64) into `w`×`h` values.
pub fn decode(
    raw: &[u8],
    w: u32,
    h: u32,
    offset_x: u32,
    offset_y: u32,
) -> Result<TokenOut, String> {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let State { lib, library, .. } = &mut *s;
        let lib = lib
            .get_or_insert_with(|| {
                let path = Some(library.trim()).filter(|p| !p.is_empty());
                TokenDecoderLib::load(path.map(Path::new)).map_err(|e| e.to_string())
            })
            .as_ref()
            .map_err(|e| format!("token decoder: {e}"))?
            .clone();
        let key = (w, h, offset_y);
        if s.dec.as_ref().is_none_or(|(k, _)| *k != key) {
            let d = lib
                .open(OpenParams {
                    sensor_width: TOKEN_INPUT_WIDTH as u32,
                    region_width: w,
                    region_height: h,
                    region_y_offset: offset_y,
                    ..OpenParams::default()
                })
                .map_err(|e| format!("token decoder: {e}"))?;
            s.dec = Some((key, d));
            s.applied = None;
        }
        let State {
            dec,
            applied,
            options,
            overlay,
            ..
        } = &mut *s;
        let (_, dec) = dec.as_mut().expect("opened above");
        if applied.as_deref() != Some(options.as_str()) {
            dec.set_options(options);
            *applied = Some(options.clone());
        }
        let mut input = vec![0u16; TOKEN_INPUT_SAMPLES];
        for (v, b) in input.iter_mut().zip(raw.as_chunks::<2>().0) {
            *v = u16::from_le_bytes([b[0], b[1]]);
        }
        match dec.decode(
            &input,
            offset_x.min(u32::from(u16::MAX)) as u16,
            offset_y.min(u32::from(u16::MAX)) as u16,
            *overlay,
        ) {
            Ok(d) => Ok(TokenOut {
                values: d.values,
                overlay: d.overlay,
                stats: dec.last_statistic(),
            }),
            Err(e) => {
                ERRORS.fetch_add(1, Ordering::Relaxed);
                Err(format!("token decoder: {e}"))
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_library_path_is_loaded() {
        let error = || decode(&[], 16, 16, 0, 0).err().expect("no library there");
        for path in ["/nowhere/first.so", "/nowhere/second.so"] {
            assert!(set_library(path));
            assert!(!set_library(path));
            assert!(error().contains(path), "{}", error());
        }
    }

    #[test]
    #[ignore = "needs the token decoder library (RX_TOKEN_DECODER_LIB)"]
    fn decode_with_overlay_and_stats() {
        set_overlay(true);
        let raw = vec![0u8; TOKEN_INPUT_SAMPLES * 2];
        let out = decode(&raw, 1024, 64, 0, 0).expect("decode");
        assert_eq!(out.values.len(), 1024 * 64);
        assert_eq!(out.overlay.map(|o| o.len()), Some(1024 * 64));
        assert!(!out.stats.is_empty());
        set_overlay(false);
        assert!(decode(&raw, 1024, 64, 0, 0).unwrap().overlay.is_none());
    }
}
