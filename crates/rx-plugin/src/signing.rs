//! Ed25519 signing and verification over a package's canonical digest.

use std::path::Path;

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use ed25519_dalek::{Signer as _, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::package::{Package, PackageError};
use crate::trust::TrustStore;

/// The signature file at the root of a signed package.
pub const SIGNATURE_FILE: &str = "signature.toml";
/// The only signature algorithm understood by this crate.
pub const SIGNATURE_ALGORITHM: &str = "ed25519";

const PUBLIC_KEY_HEADER: &str = "rx-plugin public key";
const SECRET_KEY_HEADER: &str = "rx-plugin secret key";

/// An Ed25519 key pair used to sign plugins.
pub struct KeyPair {
    signing: SigningKey,
    verifying: VerifyingKey,
}

impl KeyPair {
    /// Creates a random key pair.
    pub fn generate() -> Self {
        let signing = SigningKey::generate(&mut rand::rngs::OsRng);
        let verifying = signing.verifying_key();
        Self { signing, verifying }
    }

    /// The public key.
    pub fn public_key(&self) -> &VerifyingKey {
        &self.verifying
    }

    /// The secret key. Never print this.
    pub fn signing_key(&self) -> &SigningKey {
        &self.signing
    }

    /// Text form for `<prefix>.pub`.
    pub fn public_text(&self) -> String {
        public_key_text(&self.verifying)
    }

    /// Text form for `<prefix>.key`. Never print this.
    pub fn secret_text(&self) -> String {
        secret_key_text(&self.signing)
    }
}

/// Text form of a public key, with a header line.
pub fn public_key_text(key: &VerifyingKey) -> String {
    format!("{PUBLIC_KEY_HEADER}\n{}\n", BASE64.encode(key.as_bytes()))
}

/// Text form of a secret key, with a header line. Never print this.
pub fn secret_key_text(key: &SigningKey) -> String {
    format!("{SECRET_KEY_HEADER}\n{}\n", BASE64.encode(key.to_bytes()))
}

/// Parses a public key written by [`public_key_text`].
pub fn parse_public_key(text: &str) -> Result<VerifyingKey, SigningError> {
    let bytes = decode_key_text(text, PUBLIC_KEY_HEADER)?;
    let bytes: [u8; 32] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| SigningError::PublicKeyLength(bytes.len()))?;
    VerifyingKey::from_bytes(&bytes).map_err(|error| SigningError::InvalidKey(error.to_string()))
}

/// Parses a secret key written by [`secret_key_text`].
pub fn parse_secret_key(text: &str) -> Result<SigningKey, SigningError> {
    let bytes = decode_key_text(text, SECRET_KEY_HEADER)?;
    let bytes: [u8; 32] = bytes
        .as_slice()
        .try_into()
        .map_err(|_| SigningError::SecretKeyLength(bytes.len()))?;
    Ok(SigningKey::from_bytes(&bytes))
}

/// The trust-store id of a public key: the first 16 hex chars of its SHA-256.
pub fn key_id(key: &VerifyingKey) -> String {
    let digest = Sha256::digest(key.as_bytes());
    hex::encode(digest)[..16].to_string()
}

/// The whole SHA-256 of a public key, for people to compare. Starts with the [`key_id`].
pub fn fingerprint(key: &VerifyingKey) -> String {
    hex::encode(Sha256::digest(key.as_bytes()))
}

/// The contents of `signature.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    pub algorithm: String,
    pub key_id: String,
    pub signature: String,
    /// The signer's key (base64), so that users can decide to trust it. Proves nothing by itself.
    #[serde(default)]
    pub public_key: Option<String>,
}

impl Signature {
    /// Signs a package with `key`.
    pub fn create(package: &Package, key: &SigningKey) -> Self {
        let signature = key.sign(&package_digest(package));
        Self {
            algorithm: SIGNATURE_ALGORITHM.to_string(),
            key_id: key_id(&key.verifying_key()),
            signature: BASE64.encode(signature.to_bytes()),
            public_key: Some(BASE64.encode(key.verifying_key().as_bytes())),
        }
    }

    /// Parses `signature.toml`.
    pub fn from_toml(text: &str) -> Result<Self, SigningError> {
        toml::from_str(text).map_err(|error| SigningError::SignatureToml(error.to_string()))
    }

    /// Serialises deterministic `signature.toml` contents.
    pub fn to_toml(&self) -> String {
        let mut text = format!(
            "algorithm = \"{}\"\nkey_id = \"{}\"\nsignature = \"{}\"\n",
            self.algorithm, self.key_id, self.signature
        );
        if let Some(key) = &self.public_key {
            text += &format!("public_key = \"{key}\"\n");
        }
        text
    }
}

/// Signs a package and returns `signature.toml` contents.
pub fn sign(package: &Package, key: &SigningKey) -> String {
    Signature::create(package, key).to_toml()
}

/// Signs an unpacked package directory and returns `signature.toml` contents.
pub fn sign_dir(dir: impl AsRef<Path>, key: &SigningKey) -> Result<String, PackageError> {
    Ok(sign(&Package::from_dir(dir)?, key))
}

/// The canonical digest: SHA-256 over `path\0sha256(file)\n` for every file except the signature.
pub fn package_digest(package: &Package) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for (path, data) in package.files() {
        if path == SIGNATURE_FILE {
            continue;
        }
        hasher.update(path.as_bytes());
        hasher.update([0]);
        hasher.update(hex::encode(Sha256::digest(data)).as_bytes());
        hasher.update(b"\n");
    }
    hasher.finalize().into()
}

/// The result of checking a package against a trust store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verification {
    /// A trusted, enabled key signed a valid package.
    Trusted { key_id: String, name: String },
    /// The package is signed, but the key is not in the trust store (or is disabled).
    UnknownKey { key_id: String },
    /// The package has no `signature.toml`.
    Unsigned,
    /// The signature or the package contents are invalid.
    Invalid(String),
}

/// Verifies a package against a trust store.
pub fn verify(package: &Package, trust: &TrustStore) -> Verification {
    let signature = match read_signature(package) {
        Ok(signature) => signature,
        Err(SigningError::Unsigned) => return Verification::Unsigned,
        Err(error) => return Verification::Invalid(error.to_string()),
    };
    let Some(trusted) = trust.key(&signature.key_id) else {
        return Verification::UnknownKey {
            key_id: signature.key_id,
        };
    };
    if !trusted.enabled {
        return Verification::UnknownKey {
            key_id: signature.key_id,
        };
    }
    let key = match parse_public_key(&trusted.public_key) {
        Ok(key) => key,
        Err(error) => return Verification::Invalid(error.to_string()),
    };
    match verify_signature(package, &key, &signature) {
        Ok(()) => Verification::Trusted {
            key_id: signature.key_id,
            name: trusted.name.clone(),
        },
        Err(error) => Verification::Invalid(error.to_string()),
    }
}

/// Verifies a package against one public key, without a trust store.
pub fn verify_with(package: &Package, key: &VerifyingKey) -> Result<(), SigningError> {
    let signature = read_signature(package)?;
    verify_signature(package, key, &signature)
}

/// The key a package says it was signed with, if it really was. Whether to trust that key is another
/// question.
pub fn signer_key(package: &Package) -> Result<VerifyingKey, SigningError> {
    let signature = read_signature(package)?;
    let text = signature
        .public_key
        .as_ref()
        .ok_or(SigningError::NoPublicKey)?;
    let key = parse_public_key(&format!("{PUBLIC_KEY_HEADER}\n{text}"))?;
    verify_signature(package, &key, &signature)?;
    Ok(key)
}

fn verify_signature(
    package: &Package,
    key: &VerifyingKey,
    signature: &Signature,
) -> Result<(), SigningError> {
    if signature.algorithm != SIGNATURE_ALGORITHM {
        return Err(SigningError::UnsupportedAlgorithm(
            signature.algorithm.clone(),
        ));
    }
    let expected = key_id(key);
    if signature.key_id != expected {
        return Err(SigningError::KeyIdMismatch {
            signature: signature.key_id.clone(),
            key: expected,
        });
    }
    let bytes = BASE64
        .decode(&signature.signature)
        .map_err(|error| SigningError::SignatureBase64(error.to_string()))?;
    let signature_bytes = ed25519_dalek::Signature::from_slice(&bytes)
        .map_err(|_| SigningError::SignatureLength(bytes.len()))?;
    key.verify_strict(&package_digest(package), &signature_bytes)
        .map_err(|_| SigningError::Verification)
}

fn read_signature(package: &Package) -> Result<Signature, SigningError> {
    let bytes = package.file(SIGNATURE_FILE).ok_or(SigningError::Unsigned)?;
    let text = std::str::from_utf8(bytes)
        .map_err(|_| SigningError::SignatureToml("signature.toml is not UTF-8".into()))?;
    let signature = Signature::from_toml(text)?;
    if signature.algorithm != SIGNATURE_ALGORITHM {
        return Err(SigningError::UnsupportedAlgorithm(signature.algorithm));
    }
    Ok(signature)
}

fn decode_key_text(text: &str, expected: &'static str) -> Result<Vec<u8>, SigningError> {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let header = lines
        .next()
        .ok_or(SigningError::MissingHeader { expected })?;
    if header != expected {
        return Err(SigningError::WrongHeader {
            expected,
            found: header.to_string(),
        });
    }
    let encoded: String = lines.collect::<Vec<_>>().join("");
    BASE64
        .decode(encoded)
        .map_err(|error| SigningError::KeyBase64(error.to_string()))
}

/// Any error while signing, verifying or reading keys.
#[derive(Debug, thiserror::Error)]
pub enum SigningError {
    #[error("package is not signed")]
    Unsigned,
    #[error("key text is missing the `{expected}` header")]
    MissingHeader { expected: &'static str },
    #[error("key text has the header `{found}`, expected `{expected}`")]
    WrongHeader {
        expected: &'static str,
        found: String,
    },
    #[error("key is not valid base64: {0}")]
    KeyBase64(String),
    #[error("public key must be 32 bytes, got {0}")]
    PublicKeyLength(usize),
    #[error("secret key must be 32 bytes, got {0}")]
    SecretKeyLength(usize),
    #[error("invalid public key: {0}")]
    InvalidKey(String),
    #[error("signature.toml is invalid: {0}")]
    SignatureToml(String),
    #[error("unsupported signature algorithm `{0}`")]
    UnsupportedAlgorithm(String),
    #[error("signature is not valid base64: {0}")]
    SignatureBase64(String),
    #[error("signature must be 64 bytes, got {0}")]
    SignatureLength(usize),
    #[error("signature key id `{signature}` does not match key `{key}`")]
    KeyIdMismatch { signature: String, key: String },
    #[error("the package does not contain the public key of its signer")]
    NoPublicKey,
    #[error("signature verification failed")]
    Verification,
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    const MANIFEST: &str = r#"
id = "dev.example.test"
name = "Test"
version = "1.0.0"
author = "Tests"
description = "A test package"
entry = "main.lua"
api_version = ">=0.1"
"#;

    fn package() -> Package {
        let files = BTreeMap::from([
            ("manifest.toml".to_string(), MANIFEST.as_bytes().to_vec()),
            ("main.lua".to_string(), b"return 1".to_vec()),
            ("assets/a.txt".to_string(), b"asset".to_vec()),
        ]);
        Package::from_files(files).unwrap()
    }

    fn signed(package: &Package, key: &SigningKey) -> Package {
        let signature = sign(package, key);
        let mut package = package.clone();
        package
            .insert_file(SIGNATURE_FILE, signature.into_bytes())
            .unwrap();
        package
    }

    fn trust(key: &VerifyingKey) -> TrustStore {
        let mut store = TrustStore::default();
        store
            .trust("test", &public_key_text(key))
            .expect("trust test key");
        store
    }

    #[test]
    fn key_text_round_trips() {
        let pair = KeyPair::generate();
        assert_eq!(
            parse_public_key(&pair.public_text()).unwrap(),
            *pair.public_key()
        );
        assert_eq!(
            parse_secret_key(&pair.secret_text())
                .unwrap()
                .verifying_key(),
            *pair.public_key()
        );
    }

    #[test]
    fn key_ids_are_stable_and_short() {
        let pair = KeyPair::generate();
        let id = key_id(pair.public_key());
        assert_eq!(id.len(), 16);
        assert_eq!(id, key_id(pair.public_key()));
        assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn signs_and_verifies_a_package() {
        let pair = KeyPair::generate();
        let package = signed(&package(), pair.signing_key());
        let store = trust(pair.public_key());
        assert_eq!(
            verify(&package, &store),
            Verification::Trusted {
                key_id: key_id(pair.public_key()),
                name: "test".into()
            }
        );
        verify_with(&package, pair.public_key()).unwrap();
    }

    #[test]
    fn detects_a_tampered_file() {
        let pair = KeyPair::generate();
        let mut package = signed(&package(), pair.signing_key());
        package
            .insert_file("main.lua", b"return 2".to_vec())
            .unwrap();
        assert!(matches!(
            verify(&package, &trust(pair.public_key())),
            Verification::Invalid(_)
        ));
    }

    #[test]
    fn detects_an_extra_file() {
        let pair = KeyPair::generate();
        let mut package = signed(&package(), pair.signing_key());
        package
            .insert_file("extra.lua", b"return 3".to_vec())
            .unwrap();
        assert!(matches!(
            verify(&package, &trust(pair.public_key())),
            Verification::Invalid(_)
        ));
    }

    #[test]
    fn detects_a_removed_file() {
        let pair = KeyPair::generate();
        let full = package();
        let signature = sign(&full, pair.signing_key());
        let mut files: BTreeMap<String, Vec<u8>> = full
            .files()
            .map(|(path, data)| (path.to_string(), data.to_vec()))
            .collect();
        files.remove("assets/a.txt");
        files.insert(SIGNATURE_FILE.to_string(), signature.into_bytes());
        let package = Package::from_files(files).unwrap();
        assert!(matches!(
            verify(&package, &trust(pair.public_key())),
            Verification::Invalid(_)
        ));
    }

    #[test]
    fn reports_a_wrong_key() {
        let signer = KeyPair::generate();
        let other = KeyPair::generate();
        let package = signed(&package(), signer.signing_key());
        assert!(matches!(
            verify_with(&package, other.public_key()),
            Err(SigningError::KeyIdMismatch { .. })
        ));
        assert!(matches!(
            verify(&package, &trust(other.public_key())),
            Verification::UnknownKey { .. }
        ));
    }

    #[test]
    fn reports_unknown_key_and_unsigned() {
        let pair = KeyPair::generate();
        let signed_package = signed(&package(), pair.signing_key());
        assert_eq!(
            verify(&signed_package, &TrustStore::default()),
            Verification::UnknownKey {
                key_id: key_id(pair.public_key())
            }
        );
        assert_eq!(
            verify(&package(), &trust(pair.public_key())),
            Verification::Unsigned
        );
    }

    #[test]
    fn packages_name_the_key_they_were_signed_with() {
        let pair = KeyPair::generate();
        let mut package = signed(&package(), pair.signing_key());
        let key = signer_key(&package).unwrap();
        assert_eq!(&key, pair.public_key());
        assert!(fingerprint(&key).starts_with(&key_id(&key)));

        // Claiming the key of someone else does not work.
        let own = Signature::create(&package, pair.signing_key());
        let other = Signature::create(&package, KeyPair::generate().signing_key());
        let forged = Signature {
            public_key: own.public_key,
            key_id: own.key_id,
            ..other
        };
        package
            .insert_file(SIGNATURE_FILE, forged.to_toml().into_bytes())
            .unwrap();
        assert!(matches!(
            signer_key(&package),
            Err(SigningError::Verification)
        ));
    }

    #[test]
    fn disabled_keys_are_not_trusted() {
        let pair = KeyPair::generate();
        let package = signed(&package(), pair.signing_key());
        let mut store = trust(pair.public_key());
        let id = key_id(pair.public_key());
        store.set_enabled(&id, false).unwrap();
        assert!(matches!(
            verify(&package, &store),
            Verification::UnknownKey { .. }
        ));
    }

    #[test]
    fn rejects_malformed_signatures() {
        let pair = KeyPair::generate();
        let mut malformed = package();
        malformed
            .insert_file(SIGNATURE_FILE, b"not toml".to_vec())
            .unwrap();
        assert!(matches!(
            verify(&malformed, &trust(pair.public_key())),
            Verification::Invalid(_)
        ));

        let mut wrong_algorithm = package();
        let signature = format!(
            "algorithm = \"rsa\"\nkey_id = \"{}\"\nsignature = \"AAAA\"\n",
            key_id(pair.public_key())
        );
        wrong_algorithm
            .insert_file(SIGNATURE_FILE, signature.into_bytes())
            .unwrap();
        assert!(matches!(
            verify(&wrong_algorithm, &trust(pair.public_key())),
            Verification::Invalid(_)
        ));
    }
}
