//! Secret storage for provider API keys.
//!
//! Secrets live in the operating system credential store through the
//! [`keyring`] crate. Tests use [`MemoryStore`]. Neither store's `Debug`
//! implementation exposes stored values.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};

use thiserror::Error;

/// Service name used for all entries in the OS credential store.
pub const KEYRING_SERVICE: &str = "racs-explorer";

/// Errors from a [`SecretStore`].
#[derive(Debug, Error)]
pub enum SecretError {
    #[error("keyring error: {0}")]
    Keyring(String),

    #[error("secret store lock poisoned")]
    LockPoisoned,
}

/// Read/write access to provider secrets.
pub trait SecretStore: Send + Sync {
    /// Returns the secret stored under `key`, or `None` when it does not exist.
    fn get(&self, key: &str) -> Result<Option<String>, SecretError>;

    /// Stores `value` under `key`.
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError>;

    /// Removes `key`. Deleting a missing entry is not an error.
    fn delete(&self, key: &str) -> Result<(), SecretError>;
}

/// A [`SecretStore`] backed by the platform credential store.
///
/// Linux uses the Secret Service (pure-Rust zbus), Windows uses the Credential
/// Manager. The service name is [`KEYRING_SERVICE`].
#[derive(Clone)]
pub struct KeyringStore {
    service: String,
}

impl KeyringStore {
    /// Creates a store for the standard `racs-explorer` service.
    pub fn new() -> Self {
        Self::with_service(KEYRING_SERVICE)
    }

    /// Creates a store with a custom service name (useful for testing).
    pub fn with_service(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn entry(&self, key: &str) -> Result<keyring::Entry, SecretError> {
        keyring::Entry::new(&self.service, key)
            .map_err(|error| SecretError::Keyring(error.to_string()))
    }
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for KeyringStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("KeyringStore")
            .field("service", &self.service)
            .finish_non_exhaustive()
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        match self.entry(key)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(SecretError::Keyring(error.to_string())),
        }
    }

    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.entry(key)?
            .set_password(value)
            .map_err(|error| SecretError::Keyring(error.to_string()))
    }

    fn delete(&self, key: &str) -> Result<(), SecretError> {
        match self.entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(SecretError::Keyring(error.to_string())),
        }
    }
}

/// An in-memory [`SecretStore`] for tests.
///
/// Clones share the same map. Its `Debug` output only shows the number of
/// entries, never the entries themselves.
#[derive(Clone, Default)]
pub struct MemoryStore {
    entries: Arc<Mutex<HashMap<String, String>>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn entries(&self) -> Result<std::sync::MutexGuard<'_, HashMap<String, String>>, SecretError> {
        self.entries.lock().map_err(|_| SecretError::LockPoisoned)
    }
}

impl fmt::Debug for MemoryStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let count = self
            .entries
            .lock()
            .map(|entries| entries.len())
            .unwrap_or(0);
        formatter
            .debug_struct("MemoryStore")
            .field("entries", &count)
            .finish_non_exhaustive()
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        Ok(self.entries()?.get(key).cloned())
    }

    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.entries()?.insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.entries()?.remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_store_round_trip() {
        let store = MemoryStore::new();
        assert_eq!(store.get("openrouter").unwrap(), None);

        store.set("openrouter", "secret-value").unwrap();
        assert_eq!(
            store.get("openrouter").unwrap().as_deref(),
            Some("secret-value")
        );

        store.delete("openrouter").unwrap();
        assert_eq!(store.get("openrouter").unwrap(), None);
        store.delete("openrouter").unwrap();
    }

    #[test]
    fn memory_store_clones_share_entries() {
        let store = MemoryStore::new();
        let clone = store.clone();
        store.set("key", "value").unwrap();
        assert_eq!(clone.get("key").unwrap().as_deref(), Some("value"));
    }

    #[test]
    fn debug_output_redacts_secrets() {
        let store = MemoryStore::new();
        store.set("key", "do-not-print-me").unwrap();
        let debug = format!("{store:?}");
        assert!(!debug.contains("do-not-print-me"));
        assert!(!debug.contains("key"));
    }
}
