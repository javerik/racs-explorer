//! The key that signs plugins made in the application, from AI or editor code. Its private half
//! stays in the OS keyring; the plugin registry trusts its public half as [`NAME`]. Other computers
//! trust it when the user exports the public key from the plugin manager.

use rx_llm::SecretStore;
use rx_plugin::{parse_secret_key, public_key_text, secret_key_text, KeyPair, Package, SigningKey};

/// The name of the key in the list of trusted keys.
pub const NAME: &str = "Local plugins";
/// Its keyring entry.
const SECRET: &str = "plugin-signing-key";

/// Signs with the key of this computer, which is made on first use. Returns the signed package and
/// the public key. Blocks while the keyring answers (it may ask to be unlocked), so never call it on
/// the GUI thread.
pub fn sign(store: &dyn SecretStore, package: Package) -> Result<(Package, String), String> {
    let key = key(store)?;
    let package = package.signed(&key).map_err(|e| e.to_string())?;
    Ok((package, public_key_text(&key.verifying_key())))
}

fn key(store: &dyn SecretStore) -> Result<SigningKey, String> {
    let keyring = |e| format!("the plugin key cannot be kept in the keyring: {e}");
    if let Some(text) = store.get(SECRET).map_err(keyring)? {
        // Never replaced silently: plugins signed with it would no longer update cleanly.
        return parse_secret_key(&text).map_err(|e| {
            format!("the plugin key “{SECRET}” in the keyring is damaged ({e}); delete it to get a new one")
        });
    }
    let pair = KeyPair::generate();
    store
        .set(SECRET, &secret_key_text(pair.signing_key()))
        .map_err(keyring)?;
    log::info!("made a key for plugins of this computer");
    Ok(pair.signing_key().clone())
}

#[cfg(test)]
mod tests {
    use rx_llm::MemoryStore;
    use rx_plugin::{parse_public_key, verify_with, Manifest};

    use super::*;

    fn package() -> Package {
        let text = "id = \"local.test\"\nname = \"T\"\nversion = \"0.1.0\"\nauthor = \"me\"\n\
                    description = \"d\"\nentry = \"main.lua\"\napi_version = \"*\"\n";
        let manifest = Manifest::from_toml(text).unwrap();
        Package::from_script(&manifest, "print(1)").unwrap()
    }

    #[test]
    fn the_key_is_made_once_and_kept() {
        let store = MemoryStore::new();
        let (first, public) = sign(&store, package()).unwrap();
        verify_with(&first, &parse_public_key(&public).unwrap()).unwrap();
        let (_, again) = sign(&store, package()).unwrap();
        assert_eq!(again, public);
    }

    #[test]
    fn a_damaged_key_is_not_replaced() {
        let store = MemoryStore::new();
        store.set(SECRET, "garbage").unwrap();
        let error = sign(&store, package()).unwrap_err();
        assert!(error.contains("damaged"), "{error}");
        assert_eq!(store.get(SECRET).unwrap().as_deref(), Some("garbage"));
    }
}
