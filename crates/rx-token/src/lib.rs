#![deny(unsafe_op_in_unsafe_fn)]
//! Runtime-loaded wrapper around a token decoder library (WARP tokens).
//!
//! This is the only crate in the workspace that is allowed to contain `unsafe`
//! code. The library is loaded at runtime because it is optional and not
//! part of the Rust build.
//!
//! The exported functions map to Rust as follows:
//!
//! | C symbol | C signature | Rust wrapper |
//! |---|---|---|
//! | `token_decoder_version` | `struct s_semver (*)()` | [`TokenDecoderLib::version`] |
//! | `token_decoder_open` | `void* (*)(int, int, int, int, int, int)` | [`TokenDecoderLib::open`] |
//! | `token_decoder_options` | `void (*)(void*, char*, size_t)` | [`Decoder::set_options`] |
//! | `token_decoder_decode` | `uint16_t* (*)(void*, uint16_t*, uint32_t*, uint16_t*, struct s_decode_parameter*, size_t)` | [`Decoder::decode`] |
//! | `token_decoder_get_errors` | `bool (*)(void*, char*, int)` | [`Decoder::errors`] |
//! | `token_decoder_last_statistic` | `bool (*)(void*, char*, int)` | [`Decoder::last_statistic`] |
//! | `token_decoder_close` | `void (*)(void*)` | [`Drop` for `Decoder`] |
//!
//! The version struct is `{ unsigned major, minor, patch; }`; major must be 2.
//! The decode parameter struct is `{ uint16_t offset_x, offset_y; }` and is
//! passed by pointer together with its size (4 bytes).
//!
//! The decoder always takes a `3072 x 64` raw `uint16_t` token image and returns a `region_width x
//! region_height` `uint16_t` result. If an overlay is requested it is a `region_width x
//! region_height` buffer of 32-bit ARGB values. Both output buffers are validated/allocated here
//! before the C call; the input length is checked against [`TOKEN_INPUT_SAMPLES`].
//!
//! The decoder handle is not thread-safe. A [`Decoder`] keeps the underlying
//! [`libloading::Library`] alive through an `Arc`, and closes the handle in
//! [`Drop`].

use std::ffi::{c_char, c_int, c_uint, c_void, OsStr};
use std::mem::size_of;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Arc;

use libloading::Library;
use thiserror::Error;

/// Number of transport channels used by the token decoder.
pub const TOKEN_CHANNEL: u32 = 32;
/// Width of the raw token image handed to `token_decoder_decode`.
pub const TOKEN_INPUT_WIDTH: usize = 3072;
/// Height of the raw token image handed to `token_decoder_decode`.
pub const TOKEN_INPUT_HEIGHT: usize = 64;
/// Number of `u16` samples in the raw token image.
pub const TOKEN_INPUT_SAMPLES: usize = TOKEN_INPUT_WIDTH * TOKEN_INPUT_HEIGHT;

const ENV_LIBRARY: &str = "RX_TOKEN_DECODER_LIB";
const MAX_OPTION_BYTES: usize = 9999;
const DIAGNOSTIC_BUFFER_SIZE: usize = 4096;
const MAX_DIAGNOSTIC_LINES: usize = 1024;

#[cfg(windows)]
const LIBRARY_NAMES: [&str; 2] = ["TokenDecoderLib.dll", "libTokenDecoderLib.so"];
#[cfg(not(windows))]
const LIBRARY_NAMES: [&str; 2] = ["libTokenDecoderLib.so", "TokenDecoderLib.dll"];

const SYM_VERSION: &[u8] = b"token_decoder_version\0";
const SYM_OPEN: &[u8] = b"token_decoder_open\0";
const SYM_OPTIONS: &[u8] = b"token_decoder_options\0";
const SYM_DECODE: &[u8] = b"token_decoder_decode\0";
const SYM_GET_ERRORS: &[u8] = b"token_decoder_get_errors\0";
const SYM_LAST_STATISTIC: &[u8] = b"token_decoder_last_statistic\0";
const SYM_CLOSE: &[u8] = b"token_decoder_close\0";

#[repr(C)]
struct CSemver {
    major: c_uint,
    minor: c_uint,
    patch: c_uint,
}

#[repr(C)]
struct CDecodeParameter {
    offset_x: u16,
    offset_y: u16,
}

type VersionFn = unsafe extern "C" fn() -> CSemver;
type OpenFn = unsafe extern "C" fn(c_int, c_int, c_int, c_int, c_int, c_int) -> *mut c_void;
type OptionsFn = unsafe extern "C" fn(*mut c_void, *mut c_char, usize);
type DecodeFn = unsafe extern "C" fn(
    *mut c_void,
    *mut u16,
    *mut u32,
    *mut u16,
    *mut CDecodeParameter,
    usize,
) -> *mut u16;
type DiagnosticsFn = unsafe extern "C" fn(*mut c_void, *mut c_char, c_int) -> bool;
type CloseFn = unsafe extern "C" fn(*mut c_void);

#[derive(Clone, Copy)]
struct Functions {
    open: OpenFn,
    options: OptionsFn,
    decode: DecodeFn,
    get_errors: DiagnosticsFn,
    last_statistic: DiagnosticsFn,
    close: CloseFn,
}

struct LibraryInner {
    _library: Library,
    functions: Functions,
    version: (u32, u32, u32),
}

/// A loaded token decoder library.
///
/// Cheap to clone; clones share the same library. Kept alive by every
/// [`Decoder`] opened from it.
#[derive(Clone)]
pub struct TokenDecoderLib {
    inner: Arc<LibraryInner>,
}

/// Parameters for `token_decoder_open`.
///
/// The channel defaults to [`TOKEN_CHANNEL`] and `tokens` to `-1`.
/// All other fields default to zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenParams {
    pub channel: u32,
    pub sensor_width: u32,
    pub region_width: u32,
    pub region_height: u32,
    pub region_y_offset: u32,
    pub tokens: i32,
}

impl Default for OpenParams {
    fn default() -> Self {
        Self {
            channel: TOKEN_CHANNEL,
            sensor_width: 0,
            region_width: 0,
            region_height: 0,
            region_y_offset: 0,
            tokens: -1,
        }
    }
}

/// Result of a successful token decode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoded {
    /// Decoded region values, left-to-right and top-to-bottom.
    pub values: Vec<u16>,
    /// Optional ARGB overlay, same dimensions as `values`.
    pub overlay: Option<Vec<u32>>,
}

/// Errors from loading and using the token decoder library.
#[derive(Debug, Error)]
pub enum TokenError {
    #[error("could not load the token decoder library (tried {tried:?}): {last_error}")]
    LibraryNotFound {
        tried: Vec<PathBuf>,
        last_error: String,
    },

    #[error("failed to load the token decoder library from {path}: {source}")]
    LibraryLoad {
        path: PathBuf,
        #[source]
        source: libloading::Error,
    },

    #[error("the token decoder library is missing the symbol `{0}`")]
    MissingSymbol(&'static str),

    #[error(
        "unsupported token decoder library version {major}.{minor}.{patch} (required major version 2)"
    )]
    IncompatibleVersion { major: u32, minor: u32, patch: u32 },

    #[error("invalid open parameters: {0}")]
    InvalidParams(String),

    #[error("token_decoder_open returned a null handle")]
    OpenFailed,

    #[error("input buffer too small: {got} u16 samples, need at least {needed}")]
    InputTooSmall { got: usize, needed: usize },

    #[error("token_decoder_decode returned a null pointer: {0}")]
    DecodeFailed(String),
}

impl TokenDecoderLib {
    /// Loads the decoder library.
    ///
    /// With `Some(path)` only that file or directory is tried. With `None` the
    /// search order is: `RX_TOKEN_DECODER_LIB` (file or directory), the
    /// executable's directory, then the system loader path. In
    /// each directory both `libTokenDecoderLib.so` and
    /// `TokenDecoderLib.dll` are tried.
    pub fn load(path: Option<&Path>) -> Result<Self, TokenError> {
        let env_library = std::env::var_os(ENV_LIBRARY);
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        let candidates = search_paths(path, env_library.as_deref(), exe_dir.as_deref());

        let mut last_error = String::new();
        for candidate in &candidates {
            match Self::load_candidate(candidate) {
                Ok(inner) => {
                    return Ok(Self {
                        inner: Arc::new(inner),
                    })
                }
                Err(TokenError::LibraryLoad { source, .. }) => {
                    last_error = source.to_string();
                }
                Err(error) => return Err(error),
            }
        }

        Err(TokenError::LibraryNotFound {
            tried: candidates,
            last_error,
        })
    }

    /// Returns the library's `(major, minor, patch)` interface version.
    pub fn version(&self) -> (u32, u32, u32) {
        self.inner.version
    }

    /// Opens a decoder instance.
    pub fn open(&self, params: OpenParams) -> Result<Decoder, TokenError> {
        let channel = checked_c_int("channel", params.channel)?;
        let sensor_width = checked_c_int("sensor_width", params.sensor_width)?;
        let region_width = checked_c_int("region_width", params.region_width)?;
        let region_height = checked_c_int("region_height", params.region_height)?;
        let region_y_offset = checked_c_int("region_y_offset", params.region_y_offset)?;

        let region_samples = usize::try_from(params.region_width)
            .ok()
            .and_then(|width| {
                usize::try_from(params.region_height)
                    .ok()
                    .and_then(|height| width.checked_mul(height))
            })
            .ok_or_else(|| {
                TokenError::InvalidParams("region dimensions overflow usize".to_owned())
            })?;

        // SAFETY: the function pointer was resolved from the live library and
        // has the C signature listed in the crate documentation.
        let handle = unsafe {
            (self.inner.functions.open)(
                channel,
                sensor_width,
                region_width,
                region_height,
                region_y_offset,
                params.tokens,
            )
        };
        if handle.is_null() {
            return Err(TokenError::OpenFailed);
        }

        Ok(Decoder {
            inner: Arc::clone(&self.inner),
            handle,
            region_samples,
        })
    }

    fn load_candidate(path: &Path) -> Result<LibraryInner, TokenError> {
        // SAFETY: loading a shared library is inherently unsafe, but the
        // Library is stored in LibraryInner and all resolved function pointers
        // are only used while it remains alive.
        let library = unsafe { Library::new(path) }.map_err(|source| TokenError::LibraryLoad {
            path: path.to_path_buf(),
            source,
        })?;

        let version_fn: VersionFn = resolve_symbol(&library, SYM_VERSION)?;
        let open: OpenFn = resolve_symbol(&library, SYM_OPEN)?;
        let options: OptionsFn = resolve_symbol(&library, SYM_OPTIONS)?;
        let decode: DecodeFn = resolve_symbol(&library, SYM_DECODE)?;
        let get_errors: DiagnosticsFn = resolve_symbol(&library, SYM_GET_ERRORS)?;
        let last_statistic: DiagnosticsFn = resolve_symbol(&library, SYM_LAST_STATISTIC)?;
        let close: CloseFn = resolve_symbol(&library, SYM_CLOSE)?;

        // SAFETY: `version_fn` is a resolved `token_decoder_version` symbol
        // with the signature from the crate documentation, and takes no arguments.
        let semver = unsafe { version_fn() };
        let version = (semver.major, semver.minor, semver.patch);
        if version.0 != 2 {
            return Err(TokenError::IncompatibleVersion {
                major: version.0,
                minor: version.1,
                patch: version.2,
            });
        }

        Ok(LibraryInner {
            _library: library,
            functions: Functions {
                open,
                options,
                decode,
                get_errors,
                last_statistic,
                close,
            },
            version,
        })
    }
}

/// An open token decoder handle.
///
/// The handle is closed automatically. It is not `Send`/`Sync`: the C library
/// is called from the thread that owns the decoder.
pub struct Decoder {
    inner: Arc<LibraryInner>,
    handle: *mut c_void,
    region_samples: usize,
}

impl Decoder {
    /// Sets decoder options.
    ///
    /// At most 9999 bytes are passed to the library.
    pub fn set_options(&mut self, opts: &str) {
        let bytes = opts.as_bytes();
        let len = bytes.len().min(MAX_OPTION_BYTES);
        let mut buffer = Vec::with_capacity(len + 1);
        buffer.extend_from_slice(&bytes[..len]);
        buffer.push(0);

        // SAFETY: the handle came from token_decoder_open, the buffer is valid
        // for `len` bytes plus the trailing NUL, and the function pointer has
        // the signature from the crate documentation.
        unsafe {
            (self.inner.functions.options)(self.handle, buffer.as_mut_ptr().cast(), len);
        }
    }

    /// Decodes one raw 3072x64 token image.
    ///
    /// `offset_x`/`offset_y` is the `s_decode_parameter` passed to the C API.
    /// `want_overlay` asks for an ARGB overlay buffer. The input must contain
    /// at least [`TOKEN_INPUT_SAMPLES`] samples; the output length is
    /// `region_width * region_height` as passed to [`TokenDecoderLib::open`].
    pub fn decode(
        &mut self,
        input: &[u16],
        offset_x: u16,
        offset_y: u16,
        want_overlay: bool,
    ) -> Result<Decoded, TokenError> {
        validate_input_len(input.len())?;

        let mut values = vec![0u16; self.region_samples];
        let mut overlay = want_overlay.then(|| vec![0u32; self.region_samples]);
        let overlay_ptr = overlay
            .as_mut()
            .map_or(ptr::null_mut(), |pixels| pixels.as_mut_ptr());
        let mut params = CDecodeParameter { offset_x, offset_y };
        // The C API takes a non-const input pointer; hand it an owned copy so a library that
        // writes into its input cannot alias the caller's shared slice.
        let mut input = input[..TOKEN_INPUT_SAMPLES].to_vec();

        // SAFETY: `values` has region_samples u16 elements, `overlay` (when
        // present) has the same number of u32 elements, the owned input copy
        // holds exactly 3072*64 samples, and `params` matches the C struct
        // layout (two u16 values). The handle is valid until drop.
        let result = unsafe {
            (self.inner.functions.decode)(
                self.handle,
                values.as_mut_ptr(),
                overlay_ptr,
                input.as_mut_ptr(),
                &mut params,
                size_of::<CDecodeParameter>(),
            )
        };

        if result.is_null() {
            let diagnostics = self.errors();
            let detail = if diagnostics.is_empty() {
                "no diagnostic available".to_owned()
            } else {
                diagnostics
            };
            return Err(TokenError::DecodeFailed(detail));
        }

        Ok(Decoded { values, overlay })
    }

    /// Drains `token_decoder_get_errors`, one line per entry.
    ///
    /// Returns an empty string when the library has no more messages.
    pub fn errors(&mut self) -> String {
        let read = self.inner.functions.get_errors;
        self.collect_diagnostics(read)
    }

    /// Drains `token_decoder_last_statistic`, one line per entry.
    ///
    /// Returns an empty string when the library has no more messages.
    pub fn last_statistic(&mut self) -> String {
        let read = self.inner.functions.last_statistic;
        self.collect_diagnostics(read)
    }

    fn collect_diagnostics(&mut self, read: DiagnosticsFn) -> String {
        let mut messages = Vec::new();

        for _ in 0..MAX_DIAGNOSTIC_LINES {
            let mut buffer = [0u8; DIAGNOSTIC_BUFFER_SIZE];
            // SAFETY: the handle is valid, the buffer is writable for its whole
            // length, and the C signature is (handle, char*, int).
            let more = unsafe {
                read(
                    self.handle,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as c_int,
                )
            };
            if !more {
                break;
            }

            let end = buffer
                .iter()
                .position(|&byte| byte == 0)
                .unwrap_or(buffer.len());
            if end == 0 {
                break;
            }
            messages.push(String::from_utf8_lossy(&buffer[..end]).into_owned());
        }

        messages.join("\n")
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: the handle was returned by token_decoder_open and the
            // library stays alive through `inner` until after this call.
            unsafe {
                (self.inner.functions.close)(self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

fn checked_c_int(field: &'static str, value: u32) -> Result<c_int, TokenError> {
    c_int::try_from(value).map_err(|_| {
        TokenError::InvalidParams(format!("{field} value {value} does not fit in a C int"))
    })
}

fn validate_input_len(len: usize) -> Result<(), TokenError> {
    if len < TOKEN_INPUT_SAMPLES {
        Err(TokenError::InputTooSmall {
            got: len,
            needed: TOKEN_INPUT_SAMPLES,
        })
    } else {
        Ok(())
    }
}

fn resolve_symbol<T: Copy>(library: &Library, name: &'static [u8]) -> Result<T, TokenError> {
    // SAFETY: `name` is a NUL-terminated symbol name for a symbol with the
    // exact signature represented by T. The caller only uses the resulting
    // pointer while `library` is alive (it is stored beside it).
    let symbol = unsafe { library.get::<T>(name) }
        .map_err(|_| TokenError::MissingSymbol(symbol_name(name)))?;
    Ok(*symbol)
}

fn symbol_name(name: &'static [u8]) -> &'static str {
    std::str::from_utf8(name)
        .unwrap_or("<invalid symbol name>")
        .trim_end_matches('\0')
}

fn search_paths(
    explicit: Option<&Path>,
    env_library: Option<&OsStr>,
    exe_dir: Option<&Path>,
) -> Vec<PathBuf> {
    let mut paths = Vec::new();

    if let Some(path) = explicit {
        push_file_or_directory(&mut paths, path);
        return paths;
    }

    if let Some(env_library) = env_library {
        push_file_or_directory(&mut paths, Path::new(env_library));
    }

    if let Some(exe_dir) = exe_dir {
        push_library_names(&mut paths, exe_dir);
    }

    for name in LIBRARY_NAMES {
        paths.push(PathBuf::from(name));
    }

    paths
}

fn push_file_or_directory(paths: &mut Vec<PathBuf>, path: &Path) {
    if path.is_dir() {
        push_library_names(paths, path);
    } else {
        paths.push(path.to_path_buf());
    }
}

fn push_library_names(paths: &mut Vec<PathBuf>, directory: &Path) {
    for name in LIBRARY_NAMES {
        paths.push(directory.join(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_path_is_tried_first_and_alone() {
        let explicit = Path::new("/given/libTokenDecoderLib.so");
        let paths = search_paths(
            Some(explicit),
            Some(OsStr::new("/env/libTokenDecoderLib.so")),
            Some(Path::new("/exe")),
        );

        assert_eq!(paths, vec![explicit.to_path_buf()]);

        let dir = std::env::temp_dir();
        let paths = search_paths(Some(&dir), None, None);
        assert_eq!(paths, LIBRARY_NAMES.map(|name| dir.join(name)));
    }

    #[test]
    fn search_path_order_matches_documented_order() {
        let env = OsStr::new("/env/libTokenDecoderLib.so");
        let exe_dir = Path::new("/exe");
        let paths = search_paths(None, Some(env), Some(exe_dir));

        let mut expected = vec![PathBuf::from(env)];
        for name in LIBRARY_NAMES {
            expected.push(exe_dir.join(name));
        }
        for name in LIBRARY_NAMES {
            expected.push(PathBuf::from(name));
        }

        assert_eq!(paths, expected);
    }

    #[test]
    fn missing_explicit_library_is_an_error() {
        let path =
            std::env::temp_dir().join(format!("rx-token-does-not-exist-{}.so", std::process::id()));
        let _ = std::fs::remove_file(&path);

        let error = match TokenDecoderLib::load(Some(&path)) {
            Ok(_) => panic!("unexpectedly loaded {path:?}"),
            Err(error) => error,
        };

        assert!(
            matches!(&error, TokenError::LibraryNotFound { tried, .. } if *tried == [path]),
            "unexpected error: {error:?}"
        );
    }

    #[test]
    fn input_length_is_validated() {
        let short = TOKEN_INPUT_SAMPLES - 1;
        assert!(matches!(
            validate_input_len(short),
            Err(TokenError::InputTooSmall {
                got,
                needed: TOKEN_INPUT_SAMPLES
            }) if got == short
        ));
        assert!(validate_input_len(TOKEN_INPUT_SAMPLES).is_ok());
        assert!(validate_input_len(TOKEN_INPUT_SAMPLES + 1).is_ok());
    }

    #[test]
    #[ignore = "needs the token decoder library (RX_TOKEN_DECODER_LIB)"]
    fn real_library_version_open_decode_close() {
        let library = TokenDecoderLib::load(None).expect("load the real library");

        let (major, minor, patch) = library.version();
        assert_eq!(major, 2, "unexpected version {major}.{minor}.{patch}");

        let mut decoder = library
            .open(OpenParams {
                sensor_width: TOKEN_INPUT_WIDTH as u32,
                region_width: 1024,
                region_height: 64,
                ..OpenParams::default()
            })
            .expect("open decoder");

        let input = vec![0u16; TOKEN_INPUT_SAMPLES];
        let decoded = decoder
            .decode(&input, 0, 0, true)
            .expect("decode empty token image");
        assert_eq!(decoded.values.len(), 1024 * 64);
        assert_eq!(decoded.overlay.as_ref().map(Vec::len), Some(1024 * 64));
        assert!(!decoder.errors().is_empty());
        assert!(decoder.last_statistic().contains("Idle Token"));
    }
}
