//! Reading and writing plugin packages: a zip or an unpacked development directory.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

use crate::manifest::{Manifest, ManifestError, MANIFEST_FILE};

/// Maximum number of files in a package.
pub const MAX_FILES: usize = 1000;
/// Maximum size of one file in a package (16 MiB).
pub const MAX_FILE_SIZE: u64 = 16 * 1024 * 1024;
/// Maximum total uncompressed size of a package (64 MiB).
pub const MAX_TOTAL_SIZE: u64 = 64 * 1024 * 1024;

/// A parsed, validated plugin package.
#[derive(Debug, Clone)]
pub struct Package {
    manifest: Manifest,
    files: BTreeMap<String, Vec<u8>>,
}

impl Package {
    /// Reads a package from zip bytes.
    pub fn from_zip(bytes: &[u8]) -> Result<Self, PackageError> {
        let mut archive = ZipArchive::new(Cursor::new(bytes))?;
        // `ZipArchive` collapses duplicate central-directory entries in a map, so look at the raw
        // central directory before reading any file.
        reject_duplicate_central_entries(bytes, archive.central_directory_start())?;
        let mut files = BTreeMap::new();
        let mut total = 0u64;

        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            let raw = entry.name().to_string();
            if raw.ends_with('/') {
                let directory = raw.trim_end_matches('/');
                if !directory.is_empty() {
                    validate_path(directory)?;
                }
                continue;
            }
            let path = validate_path(&raw)?;
            if files.contains_key(&path) {
                return Err(PackageError::Duplicate(path));
            }
            if files.len() >= MAX_FILES {
                return Err(PackageError::TooManyFiles);
            }

            let declared = entry.size();
            if declared > MAX_FILE_SIZE {
                return Err(PackageError::FileTooLarge {
                    path,
                    size: declared,
                });
            }
            let mut data = Vec::new();
            entry
                .by_ref()
                .take(MAX_FILE_SIZE + 1)
                .read_to_end(&mut data)?;
            if data.len() as u64 > MAX_FILE_SIZE {
                return Err(PackageError::FileTooLarge {
                    path,
                    size: data.len() as u64,
                });
            }
            total = total.saturating_add(data.len() as u64);
            if total > MAX_TOTAL_SIZE {
                return Err(PackageError::TooLarge);
            }
            files.insert(path, data);
        }

        Self::finish(files)
    }

    /// Reads a package from a `.zip` file.
    pub fn load_zip(path: impl AsRef<Path>) -> Result<Self, PackageError> {
        Self::from_zip(&fs::read(path)?)
    }

    /// Reads an unpacked package directory (development).
    pub fn from_dir(path: impl AsRef<Path>) -> Result<Self, PackageError> {
        let root = path.as_ref();
        if !root.is_dir() {
            return Err(PackageError::NotADirectory(root.display().to_string()));
        }
        let mut files = BTreeMap::new();
        let mut total = 0u64;
        read_dir_into(root, Path::new(""), &mut files, &mut total)?;
        Self::finish(files)
    }

    /// Reads a package from either a directory or a zip file.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, PackageError> {
        let path = path.as_ref();
        if path.is_dir() {
            Self::from_dir(path)
        } else {
            Self::load_zip(path)
        }
    }

    /// Builds a package from an in-memory file map. `manifest.toml` must be present.
    pub fn from_files(files: BTreeMap<String, Vec<u8>>) -> Result<Self, PackageError> {
        let mut validated = BTreeMap::new();
        let mut total = 0u64;
        for (raw, data) in files {
            let path = validate_path(&raw)?;
            if validated.contains_key(&path) {
                return Err(PackageError::Duplicate(path));
            }
            if validated.len() >= MAX_FILES {
                return Err(PackageError::TooManyFiles);
            }
            if data.len() as u64 > MAX_FILE_SIZE {
                return Err(PackageError::FileTooLarge {
                    path,
                    size: data.len() as u64,
                });
            }
            total = total.saturating_add(data.len() as u64);
            if total > MAX_TOTAL_SIZE {
                return Err(PackageError::TooLarge);
            }
            validated.insert(path, data);
        }
        Self::finish(validated)
    }

    /// A package of one Lua file, `manifest.entry`, with this source. Validates the manifest.
    pub fn from_script(manifest: &Manifest, source: &str) -> Result<Self, PackageError> {
        let files = BTreeMap::from([
            (MANIFEST_FILE.to_string(), manifest.to_toml().into_bytes()),
            (manifest.entry.clone(), source.as_bytes().to_vec()),
        ]);
        Self::from_files(files)
    }

    /// The package with a `signature.toml` by `key`, replacing an earlier one.
    pub fn signed(mut self, key: &ed25519_dalek::SigningKey) -> Result<Self, PackageError> {
        let signature = crate::signing::sign(&self, key);
        self.insert_file(crate::signing::SIGNATURE_FILE, signature.into_bytes())?;
        Ok(self)
    }

    /// The parsed and validated manifest.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// All files in the package, sorted by path.
    pub fn files(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.files
            .iter()
            .map(|(path, data)| (path.as_str(), data.as_slice()))
    }

    /// Paths of all files in the package, sorted.
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    /// The contents of one file.
    pub fn file(&self, path: &str) -> Option<&[u8]> {
        self.files.get(path).map(Vec::as_slice)
    }

    /// Inserts or replaces one file. Used to add `signature.toml` after signing.
    pub fn insert_file(
        &mut self,
        path: impl Into<String>,
        data: Vec<u8>,
    ) -> Result<(), PackageError> {
        let path = validate_path(&path.into())?;
        let replacing = self.files.contains_key(&path);
        if !replacing && self.files.len() >= MAX_FILES {
            return Err(PackageError::TooManyFiles);
        }
        if data.len() as u64 > MAX_FILE_SIZE {
            return Err(PackageError::FileTooLarge {
                path,
                size: data.len() as u64,
            });
        }
        let total: u64 = self
            .files
            .iter()
            .filter(|(existing, _)| existing.as_str() != path)
            .map(|(_, bytes)| bytes.len() as u64)
            .sum::<u64>()
            .saturating_add(data.len() as u64);
        if total > MAX_TOTAL_SIZE {
            return Err(PackageError::TooLarge);
        }
        self.files.insert(path, data);
        Ok(())
    }

    /// Writes a deterministic zip: sorted paths and a fixed timestamp.
    pub fn pack(&self) -> Result<Vec<u8>, PackageError> {
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .last_modified_time(DateTime::default());
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (path, data) in &self.files {
            writer.start_file(path, options)?;
            writer.write_all(data)?;
        }
        Ok(writer.finish()?.into_inner())
    }

    fn finish(files: BTreeMap<String, Vec<u8>>) -> Result<Self, PackageError> {
        let manifest = files
            .get(MANIFEST_FILE)
            .ok_or(PackageError::MissingManifest)?;
        let text = std::str::from_utf8(manifest).map_err(|_| PackageError::ManifestEncoding)?;
        let manifest = Manifest::from_toml(text)?;
        if !files.contains_key(&manifest.entry) {
            return Err(PackageError::MissingEntry(manifest.entry.clone()));
        }
        Ok(Self { manifest, files })
    }
}

/// Packs an unpacked package directory into deterministic zip bytes.
pub fn pack(dir: impl AsRef<Path>) -> Result<Vec<u8>, PackageError> {
    Package::from_dir(dir)?.pack()
}

/// Any error while reading or writing a package.
#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    #[error("package I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("package is not a valid zip: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("package has no `manifest.toml`")]
    MissingManifest,
    #[error("`manifest.toml` is not UTF-8")]
    ManifestEncoding,
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error("package entry `{0}` is missing")]
    MissingEntry(String),
    #[error("unsafe path in package: `{0}`")]
    UnsafePath(String),
    #[error("duplicate path in package: `{0}`")]
    Duplicate(String),
    #[error("package has more than 1000 files")]
    TooManyFiles,
    #[error("package file `{path}` is {size} bytes, more than the 16 MiB limit")]
    FileTooLarge { path: String, size: u64 },
    #[error("package is more than 64 MiB uncompressed")]
    TooLarge,
    #[error("not a directory: {0}")]
    NotADirectory(String),
}

fn reject_duplicate_central_entries(bytes: &[u8], start: u64) -> Result<(), PackageError> {
    fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
        bytes
            .get(offset..offset + 2)
            .map(|slice| u16::from_le_bytes([slice[0], slice[1]]))
    }

    fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
        bytes
            .get(offset..offset + 4)
            .map(|slice| u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
    }

    let mut offset = start as usize;
    let mut seen = HashSet::new();
    while let Some(signature) = u32_at(bytes, offset) {
        if signature != 0x0201_4b50 {
            break;
        }
        let Some(name_len) = u16_at(bytes, offset + 28).map(usize::from) else {
            break;
        };
        let Some(extra_len) = u16_at(bytes, offset + 30).map(usize::from) else {
            break;
        };
        let Some(comment_len) = u16_at(bytes, offset + 32).map(usize::from) else {
            break;
        };
        let name_start = offset + 46;
        let Some(name_end) = name_start.checked_add(name_len) else {
            break;
        };
        let Some(name) = bytes.get(name_start..name_end) else {
            break;
        };
        let name = String::from_utf8_lossy(name).into_owned();
        if !seen.insert(name.clone()) {
            return Err(PackageError::Duplicate(name));
        }
        let Some(next) = name_end
            .checked_add(extra_len)
            .and_then(|value| value.checked_add(comment_len))
        else {
            break;
        };
        offset = next;
    }
    Ok(())
}

fn validate_path(raw: &str) -> Result<String, PackageError> {
    if raw.is_empty()
        || raw.contains('\\')
        || raw.contains(':')
        || raw.bytes().any(|b| b == b'\0' || b == b'\n' || b == b'\r')
    {
        return Err(PackageError::UnsafePath(raw.to_string()));
    }
    let path = Path::new(raw);
    if path.is_absolute() {
        return Err(PackageError::UnsafePath(raw.to_string()));
    }
    for component in path.components() {
        match component {
            Component::Normal(part) if !part.is_empty() => {}
            _ => return Err(PackageError::UnsafePath(raw.to_string())),
        }
    }
    Ok(raw.to_string())
}

fn read_dir_into(
    root: &Path,
    relative: &Path,
    files: &mut BTreeMap<String, Vec<u8>>,
    total: &mut u64,
) -> Result<(), PackageError> {
    let directory = root.join(relative);
    let mut entries = fs::read_dir(&directory)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        let name = entry.file_name();
        let child = relative.join(&name);
        let file_type = entry.file_type()?;
        let metadata = entry.metadata()?;
        if file_type.is_dir() || metadata.is_dir() {
            read_dir_into(root, &child, files, total)?;
        } else if file_type.is_file() || metadata.is_file() {
            let path = path_to_string(&child);
            let path = validate_path(&path)?;
            if files.contains_key(&path) {
                return Err(PackageError::Duplicate(path));
            }
            if files.len() >= MAX_FILES {
                return Err(PackageError::TooManyFiles);
            }
            if metadata.len() > MAX_FILE_SIZE {
                return Err(PackageError::FileTooLarge {
                    path,
                    size: metadata.len(),
                });
            }
            let data = fs::read(entry.path())?;
            if data.len() as u64 > MAX_FILE_SIZE {
                return Err(PackageError::FileTooLarge {
                    path,
                    size: data.len() as u64,
                });
            }
            *total = total.saturating_add(data.len() as u64);
            if *total > MAX_TOTAL_SIZE {
                return Err(PackageError::TooLarge);
            }
            files.insert(path, data);
        }
    }
    Ok(())
}

fn path_to_string(path: &Path) -> String {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    const MANIFEST: &str = r#"
id = "dev.example.test"
name = "Test"
version = "1.0.0"
author = "Tests"
description = "A test package"
entry = "main.lua"
api_version = ">=0.1"
"#;

    #[test]
    fn a_script_becomes_a_signed_package() {
        let manifest = Manifest::from_toml(MANIFEST).unwrap();
        let package = Package::from_script(&manifest, "print('hi')").unwrap();
        assert_eq!(package.manifest(), &manifest);
        assert_eq!(package.file("main.lua"), Some(&b"print('hi')"[..]));

        let key = crate::KeyPair::generate();
        let signed = package.signed(key.signing_key()).unwrap();
        crate::verify_with(&signed, key.public_key()).unwrap();
        // The zip reads back with its signature.
        let read = Package::from_zip(&signed.pack().unwrap()).unwrap();
        crate::verify_with(&read, key.public_key()).unwrap();
        // Signing again replaces the signature.
        let other = crate::KeyPair::generate();
        let resigned = read.signed(other.signing_key()).unwrap();
        crate::verify_with(&resigned, other.public_key()).unwrap();
        assert!(crate::verify_with(&resigned, key.public_key()).is_err());
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "rx-plugin-package-{}-{}",
                std::process::id(),
                NEXT_DIR.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn write(&self, path: &str, data: &[u8]) {
            let path = self.0.join(path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, data).unwrap();
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    use std::path::PathBuf;

    fn package_dir() -> TempDir {
        let dir = TempDir::new();
        dir.write("manifest.toml", MANIFEST.as_bytes());
        dir.write("main.lua", b"print('hello')\n");
        dir.write("assets/data.txt", b"asset");
        dir
    }

    fn zip_with(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        for (path, data) in entries {
            writer.start_file(*path, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn loads_a_directory() {
        let dir = package_dir();
        let package = Package::from_dir(&dir.0).unwrap();
        assert_eq!(package.manifest().id, "dev.example.test");
        assert_eq!(
            package.file("main.lua"),
            Some(b"print('hello')\n".as_slice())
        );
        assert_eq!(package.files().count(), 3);
    }

    #[test]
    fn loads_a_zip() {
        let bytes = zip_with(&[
            ("manifest.toml", MANIFEST.as_bytes()),
            ("main.lua", b"return 1"),
        ]);
        let package = Package::from_zip(&bytes).unwrap();
        assert_eq!(package.file("main.lua"), Some(b"return 1".as_slice()));
    }

    #[test]
    fn refuses_a_missing_entry() {
        let bytes = zip_with(&[("manifest.toml", MANIFEST.as_bytes())]);
        assert!(matches!(
            Package::from_zip(&bytes),
            Err(PackageError::MissingEntry(entry)) if entry == "main.lua"
        ));
    }

    #[test]
    fn refuses_zip_slip_variants() {
        for bad in [
            "../evil.lua",
            "/etc/evil.lua",
            "src\\evil.lua",
            "C:/evil.lua",
            "src/../../evil.lua",
            "./evil.lua",
        ] {
            let bytes = zip_with(&[
                ("manifest.toml", MANIFEST.as_bytes()),
                ("main.lua", b"return 1"),
                (bad, b"evil"),
            ]);
            assert!(
                matches!(Package::from_zip(&bytes), Err(PackageError::UnsafePath(_))),
                "{bad:?} was accepted"
            );
        }
    }

    fn zip_with_duplicates(entries: &[(&str, &[u8])]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = 0xffff_ffffu32;
            for byte in data {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xedb8_8320 & mask);
                }
            }
            !crc
        }

        fn u16_at(out: &mut Vec<u8>, value: u16) {
            out.extend_from_slice(&value.to_le_bytes());
        }

        fn u32_at(out: &mut Vec<u8>, value: u32) {
            out.extend_from_slice(&value.to_le_bytes());
        }

        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in entries {
            let offset = out.len() as u32;
            let crc = crc32(data);
            u32_at(&mut out, 0x0403_4b50);
            u16_at(&mut out, 20);
            u16_at(&mut out, 0);
            u16_at(&mut out, 0);
            u16_at(&mut out, 0);
            u16_at(&mut out, 33);
            u32_at(&mut out, crc);
            u32_at(&mut out, data.len() as u32);
            u32_at(&mut out, data.len() as u32);
            u16_at(&mut out, name.len() as u16);
            u16_at(&mut out, 0);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(data);

            u32_at(&mut central, 0x0201_4b50);
            u16_at(&mut central, 20);
            u16_at(&mut central, 20);
            u16_at(&mut central, 0);
            u16_at(&mut central, 0);
            u16_at(&mut central, 0);
            u16_at(&mut central, 33);
            u32_at(&mut central, crc);
            u32_at(&mut central, data.len() as u32);
            u32_at(&mut central, data.len() as u32);
            u16_at(&mut central, name.len() as u16);
            u16_at(&mut central, 0);
            u16_at(&mut central, 0);
            u16_at(&mut central, 0);
            u16_at(&mut central, 0);
            u32_at(&mut central, 0);
            u32_at(&mut central, offset);
            central.extend_from_slice(name.as_bytes());
        }
        let central_offset = out.len() as u32;
        out.extend_from_slice(&central);
        u32_at(&mut out, 0x0605_4b50);
        u16_at(&mut out, 0);
        u16_at(&mut out, 0);
        u16_at(&mut out, entries.len() as u16);
        u16_at(&mut out, entries.len() as u16);
        u32_at(&mut out, central.len() as u32);
        u32_at(&mut out, central_offset);
        u16_at(&mut out, 0);
        out
    }

    #[test]
    fn refuses_duplicate_entries() {
        let bytes = zip_with_duplicates(&[
            ("manifest.toml", MANIFEST.as_bytes()),
            ("main.lua", b"return 1"),
            ("main.lua", b"return 2"),
        ]);
        let result = Package::from_zip(&bytes);
        assert!(
            matches!(
                &result,
                Err(PackageError::Duplicate(path)) if path == "main.lua"
            ),
            "{result:?}"
        );
    }

    #[test]
    fn refuses_too_many_files() {
        let mut entries = vec![
            ("manifest.toml", MANIFEST.as_bytes()),
            ("main.lua", b"return 1"),
        ];
        let names: Vec<String> = (0..MAX_FILES).map(|i| format!("f{i}.txt")).collect();
        for name in &names {
            entries.push((name.as_str(), b"x"));
        }
        let bytes = zip_with(&entries);
        assert!(matches!(
            Package::from_zip(&bytes),
            Err(PackageError::TooManyFiles)
        ));
    }

    #[test]
    fn refuses_a_file_over_the_limit() {
        let large = vec![0u8; MAX_FILE_SIZE as usize + 1];
        let bytes = zip_with(&[
            ("manifest.toml", MANIFEST.as_bytes()),
            ("main.lua", b"return 1"),
            ("large.bin", &large),
        ]);
        assert!(matches!(
            Package::from_zip(&bytes),
            Err(PackageError::FileTooLarge { path, .. }) if path == "large.bin"
        ));
    }

    #[test]
    fn packing_is_deterministic_and_sorted() {
        let dir = package_dir();
        let first = pack(&dir.0).unwrap();
        let second = pack(&dir.0).unwrap();
        assert_eq!(first, second);

        let package = Package::from_zip(&first).unwrap();
        let paths: Vec<_> = package.paths().collect();
        let mut sorted = paths.clone();
        sorted.sort();
        assert_eq!(paths, sorted);
        assert_eq!(package.pack().unwrap(), first);
    }

    #[test]
    fn insert_file_replaces_and_validates() {
        let dir = package_dir();
        let mut package = Package::from_dir(&dir.0).unwrap();
        package
            .insert_file("signature.toml", b"sig".to_vec())
            .unwrap();
        assert_eq!(package.file("signature.toml"), Some(b"sig".as_slice()));
        package
            .insert_file("signature.toml", b"sig2".to_vec())
            .unwrap();
        assert_eq!(package.file("signature.toml"), Some(b"sig2".as_slice()));
        assert!(matches!(
            package.insert_file("../evil", vec![]),
            Err(PackageError::UnsafePath(_))
        ));
    }
}
