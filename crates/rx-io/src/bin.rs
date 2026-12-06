//! Raw payload `.bin` export.
//!
//! The file is the frame payload byte-for-byte, no header. The caller passes the payload of the
//! frame it wants, normally the latest one.

use std::io::{Read, Write};
use std::path::Path;

use crate::Result;

/// Writes `payload` verbatim.
pub fn write_bin<W: Write>(mut w: W, payload: &[u8]) -> Result<()> {
    w.write_all(payload)?;
    w.flush()?;
    Ok(())
}

/// Saves `payload` to `path`.
pub fn save_bin(path: &Path, payload: &[u8]) -> Result<()> {
    write_bin(std::fs::File::create(path)?, payload)
}

/// Reads a whole raw payload.
pub fn read_bin<R: Read>(mut r: R) -> Result<Vec<u8>> {
    let mut v = Vec::new();
    r.read_to_end(&mut v)?;
    Ok(v)
}

/// Loads a raw payload file.
pub fn load_bin(path: &Path) -> Result<Vec<u8>> {
    Ok(std::fs::read(path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let payload: Vec<u8> = (0..=255).collect();
        let mut out = Vec::new();
        write_bin(&mut out, &payload).unwrap();
        assert_eq!(out, payload);
        assert_eq!(read_bin(&out[..]).unwrap(), payload);
    }

    #[test]
    fn file_roundtrip() {
        let p = std::env::temp_dir().join(format!("rx-io-bin-{}.bin", std::process::id()));
        save_bin(&p, &[1, 2, 3]).unwrap();
        assert_eq!(load_bin(&p).unwrap(), [1, 2, 3]);
        std::fs::remove_file(&p).unwrap();
    }
}
