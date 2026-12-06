//! Plugin packages (issue #15): `manifest.toml`, zip packing, Ed25519 signatures and a trust store.
//! [`grants`] keeps what the user allowed scripts to do (issue #18).
#![forbid(unsafe_code)]

pub mod grants;
pub mod manifest;
pub mod package;
pub mod signing;
pub mod trust;

pub use ed25519_dalek::SigningKey;

pub use grants::{covers, Decision, Grant, GrantError, GrantStore, LOCAL_SCRIPTS};
pub use manifest::{Manifest, ValidationError};
pub use package::{Package, PackageError};
pub use signing::{
    fingerprint, key_id, package_digest, parse_public_key, parse_secret_key, public_key_text,
    secret_key_text, sign, sign_dir, signer_key, verify, verify_with, KeyPair, Signature,
    SigningError, Verification, SIGNATURE_FILE,
};
pub use trust::{KeySource, TrustError, TrustStore, TrustedKey, FACTORY_PUBLIC_KEY};
