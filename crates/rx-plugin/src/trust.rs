//! The trust store: which public keys may sign plugins.

use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use ed25519_dalek::VerifyingKey;
use serde::{Deserialize, Serialize};

use crate::signing::{key_id, parse_public_key, public_key_text, SigningError};

/// The public key of the key pair that signs the bundled plugins in CI.
///
/// The private half is kept offline by the maintainer and only exists as the masked, protected CI
/// variable `RX_FACTORY_SIGNING_KEY`. See `docs/scripting/factory-key.md` for rotation.
pub const FACTORY_PUBLIC_KEY: &str = include_str!("../../../keys/factory.pub");

/// Where a trusted key came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeySource {
    /// Shipped with the application.
    Factory,
    /// Added by the user.
    User,
}

/// One key the application trusts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedKey {
    /// [`key_id`] of `public_key`.
    pub id: String,
    /// Display name, e.g. the plugin author.
    pub name: String,
    /// Public key text (header line plus base64).
    pub public_key: String,
    /// RFC 3339 date the key was added, e.g. `2026-12-03`.
    pub added: String,
    /// Factory or user.
    pub source: KeySource,
    /// Disabled keys stay in the store but do not verify packages.
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

/// The list of trusted public keys.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustStore {
    #[serde(default)]
    pub keys: Vec<TrustedKey>,
}

impl TrustStore {
    /// A store whose only key is the compiled-in [`FACTORY_PUBLIC_KEY`].
    pub fn factory_default() -> Result<Self, TrustError> {
        Self::with_factory(FACTORY_PUBLIC_KEY)
    }

    /// Creates a store whose only key is the factory key.
    pub fn with_factory(factory_public_key: &str) -> Result<Self, TrustError> {
        let key = parse_public_key(factory_public_key)?;
        let mut store = Self::default();
        store.keys.push(factory_key(&key));
        Ok(store)
    }

    /// Loads a store from TOML or JSON (detected by extension, or tried both).
    pub fn load(path: impl AsRef<Path>) -> Result<Self, TrustError> {
        let path = path.as_ref();
        let text = fs::read_to_string(path)?;
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        match extension.as_str() {
            "json" => Ok(serde_json::from_str(&text)?),
            "toml" => Ok(toml::from_str(&text)?),
            _ => toml::from_str(&text).or_else(|toml_error| {
                serde_json::from_str(&text).map_err(|json_error| {
                    TrustError::Format(format!(
                        "not valid TOML ({toml_error}) or JSON ({json_error})"
                    ))
                })
            }),
        }
    }

    /// Loads a store and makes sure `factory_public_key` is its factory key.
    pub fn load_with_factory(
        path: impl AsRef<Path>,
        factory_public_key: &str,
    ) -> Result<Self, TrustError> {
        let key = parse_public_key(factory_public_key)?;
        let canonical = public_key_text(&key);
        let id = key_id(&key);
        let mut store = Self::load(path)?;
        if let Some(factory) = store
            .keys
            .iter_mut()
            .find(|trusted| trusted.source == KeySource::Factory)
        {
            factory.id = id;
            factory.name = "factory".into();
            factory.public_key = canonical;
        } else {
            store.keys.insert(0, factory_key(&key));
        }
        Ok(store)
    }

    /// Saves a store as TOML or JSON, chosen by the file extension.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), TrustError> {
        let path = path.as_ref();
        let json = path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("json"));
        let text = if json {
            serde_json::to_string_pretty(self)?
        } else {
            toml::to_string_pretty(self)?
        };
        fs::write(path, text)?;
        Ok(())
    }

    /// Adds or updates a user key. Returns its [`key_id`].
    pub fn trust(&mut self, name: &str, public_key: &str) -> Result<String, TrustError> {
        let key = parse_public_key(public_key)?;
        let canonical = public_key_text(&key);
        let id = key_id(&key);
        if let Some(existing) = self.keys.iter_mut().find(|trusted| trusted.id == id) {
            existing.name = name.to_string();
            existing.public_key = canonical;
        } else {
            self.keys.push(TrustedKey {
                id: id.clone(),
                name: name.to_string(),
                public_key: canonical,
                added: today(),
                source: KeySource::User,
                enabled: true,
            });
        }
        Ok(id)
    }

    /// Removes a user key. The factory key can only be disabled.
    pub fn untrust(&mut self, id: &str) -> Result<(), TrustError> {
        let index = self
            .keys
            .iter()
            .position(|trusted| trusted.id == id)
            .ok_or_else(|| TrustError::NotFound(id.to_string()))?;
        if self.keys[index].source == KeySource::Factory {
            return Err(TrustError::FactoryKey);
        }
        self.keys.remove(index);
        Ok(())
    }

    /// Enables or disables a key. This also works for the factory key.
    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), TrustError> {
        let key = self
            .keys
            .iter_mut()
            .find(|trusted| trusted.id == id)
            .ok_or_else(|| TrustError::NotFound(id.to_string()))?;
        key.enabled = enabled;
        Ok(())
    }

    /// Looks up a key, enabled or not.
    pub fn key(&self, id: &str) -> Option<&TrustedKey> {
        self.keys.iter().find(|trusted| trusted.id == id)
    }

    /// Whether a key is present and enabled.
    pub fn is_trusted(&self, id: &str) -> bool {
        self.key(id).is_some_and(|key| key.enabled)
    }
}

fn enabled_by_default() -> bool {
    true
}

fn factory_key(key: &VerifyingKey) -> TrustedKey {
    TrustedKey {
        id: key_id(key),
        name: "factory".into(),
        public_key: public_key_text(key),
        added: today(),
        source: KeySource::Factory,
        enabled: true,
    }
}

pub(crate) fn today() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let (year, month, day) = civil_from_days((seconds / 86_400) as i64);
    format!("{year:04}-{month:02}-{day:02}")
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = (z - era * 146_097) as u64;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_prime + 2) / 5 + 1) as u32;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    } as u32;
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

/// Any error while reading, writing or changing the trust store.
#[derive(Debug, thiserror::Error)]
pub enum TrustError {
    #[error("trust store I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("trust store TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("trust store TOML: {0}")]
    TomlSerialize(#[from] toml::ser::Error),
    #[error("trust store JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("trust store format: {0}")]
    Format(String),
    #[error(transparent)]
    Key(#[from] SigningError),
    #[error("the factory key cannot be removed; disable it instead")]
    FactoryKey,
    #[error("no trusted key with id `{0}`")]
    NotFound(String),
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicU64, Ordering};

    use ed25519_dalek::SigningKey;

    use crate::package::Package;
    use crate::signing::{sign, verify, Verification, SIGNATURE_FILE};

    use super::*;

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "rx-plugin-trust-{}-{}",
                std::process::id(),
                NEXT_DIR.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn key() -> (SigningKey, String) {
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let text = public_key_text(&key.verifying_key());
        (key, text)
    }

    #[test]
    fn civil_dates_are_correct() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_723), (2024, 1, 1));
    }

    #[test]
    fn factory_key_is_present_and_protected() {
        let (_, text) = key();
        let mut store = TrustStore::with_factory(&text).unwrap();
        assert_eq!(store.keys.len(), 1);
        assert_eq!(store.keys[0].source, KeySource::Factory);
        let id = store.keys[0].id.clone();
        assert!(store.is_trusted(&id));
        assert!(matches!(store.untrust(&id), Err(TrustError::FactoryKey)));

        store.set_enabled(&id, false).unwrap();
        assert!(!store.is_trusted(&id));
        assert_eq!(store.keys.len(), 1);
    }

    #[test]
    fn embedded_factory_key_parses_and_has_its_key_id() {
        let key = parse_public_key(FACTORY_PUBLIC_KEY).unwrap();
        assert_eq!(key_id(&key), "e9c5df4d317d18da");
    }

    #[test]
    fn factory_default_contains_the_embedded_key() {
        let store = TrustStore::factory_default().unwrap();
        assert_eq!(store.keys.len(), 1);
        assert_eq!(store.keys[0].id, "e9c5df4d317d18da");
        assert_eq!(store.keys[0].source, KeySource::Factory);
        assert_eq!(store.keys[0].public_key, FACTORY_PUBLIC_KEY);
        assert!(store.is_trusted("e9c5df4d317d18da"));
    }

    #[test]
    fn factory_entry_verifies_a_package_signed_by_a_test_key() {
        let (signing, text) = key();
        let files = BTreeMap::from([
            (
                "manifest.toml".to_string(),
                br#"
id = "dev.example.factory"
name = "Factory Test"
version = "1.0.0"
author = "Tests"
description = "Signed with a throwaway key"
entry = "main.lua"
api_version = ">=0.1"
"#
                .to_vec(),
            ),
            ("main.lua".to_string(), b"return 1\n".to_vec()),
        ]);
        let package = Package::from_files(files).unwrap();
        let signature = sign(&package, &signing);
        let mut package = package;
        package
            .insert_file(SIGNATURE_FILE, signature.into_bytes())
            .unwrap();

        let store = TrustStore::with_factory(&text).unwrap();
        assert_eq!(
            verify(&package, &store),
            Verification::Trusted {
                key_id: store.keys[0].id.clone(),
                name: "factory".into(),
            }
        );
    }

    #[test]
    fn trusts_and_untrusts_user_keys() {
        let (_, text) = key();
        let mut store = TrustStore::default();
        let id = store.trust("Alice", &text).unwrap();
        assert!(store.is_trusted(&id));
        assert_eq!(store.keys[0].source, KeySource::User);
        store.untrust(&id).unwrap();
        assert!(!store.is_trusted(&id));
    }

    #[test]
    fn saves_and_loads_toml_and_json() {
        let dir = TempDir::new();
        let (_, text) = key();
        let mut store = TrustStore::with_factory(&text).unwrap();
        store.trust("Alice", &text).unwrap();

        for name in ["trust.toml", "trust.json"] {
            let path = dir.0.join(name);
            store.save(&path).unwrap();
            let loaded = TrustStore::load(&path).unwrap();
            assert_eq!(loaded, store);
        }
    }

    #[test]
    fn load_with_factory_adds_a_missing_factory_key() {
        let dir = TempDir::new();
        let (_, text) = key();
        let path = dir.0.join("trust.toml");
        TrustStore::default().save(&path).unwrap();
        let store = TrustStore::load_with_factory(&path, &text).unwrap();
        assert_eq!(store.keys.len(), 1);
        assert_eq!(store.keys[0].source, KeySource::Factory);
    }

    #[test]
    fn dates_are_rfc3339_dates() {
        let date = today();
        assert_eq!(date.len(), 10);
        assert_eq!(&date[4..5], "-");
        assert_eq!(&date[7..8], "-");
    }
}
