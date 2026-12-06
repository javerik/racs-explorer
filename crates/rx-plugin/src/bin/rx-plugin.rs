//! `rx-plugin`: key generation, packing, signing and verification for plugin authors and CI.

use std::env;
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};
use rx_plugin::{
    key_id, parse_secret_key, sign, verify, KeyPair, Package, TrustStore, Verification,
    SIGNATURE_FILE,
};

#[derive(Debug, Parser)]
#[command(
    name = "rx-plugin",
    version,
    about = "Create, pack, sign and verify racs-explorer plugin packages"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Generate an Ed25519 key pair (`<prefix>.pub` and `<prefix>.key`).
    Keygen {
        /// Output path without extension.
        out_prefix: PathBuf,
    },
    /// Pack an unpacked plugin directory into a deterministic zip.
    Pack {
        /// Plugin directory containing `manifest.toml`.
        dir: PathBuf,
        /// Output zip file.
        out: PathBuf,
    },
    /// Sign a plugin directory or zip and write a zip with `signature.toml`.
    Sign {
        /// Plugin directory or zip.
        input: PathBuf,
        /// Secret key file. Falls back to the `RX_PLUGIN_SIGNING_KEY` environment variable.
        #[arg(long)]
        key: Option<PathBuf>,
        /// Output zip. Defaults to `<dir>.zip` for a directory, or overwrites the input zip.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Verify a signed plugin zip against one or more public keys.
    Verify {
        /// Signed plugin zip.
        zip: PathBuf,
        /// Public key file. Repeat for multiple keys.
        #[arg(long = "pub", value_name = "FILE")]
        public_keys: Vec<PathBuf>,
    },
}

fn main() {
    if let Err(error) = run(Cli::parse()) {
        eprintln!("rx-plugin: {error}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<(), Box<dyn Error>> {
    match cli.command {
        Command::Keygen { out_prefix } => keygen(&out_prefix),
        Command::Pack { dir, out } => pack(&dir, &out),
        Command::Sign { input, key, out } => sign_package(&input, key.as_deref(), out.as_deref()),
        Command::Verify { zip, public_keys } => verify_package(&zip, &public_keys),
    }
}

fn keygen(prefix: &Path) -> Result<(), Box<dyn Error>> {
    let pair = KeyPair::generate();
    let public_path = with_extension(prefix, "pub");
    let secret_path = with_extension(prefix, "key");
    fs::write(&public_path, pair.public_text())?;
    fs::write(&secret_path, pair.secret_text())?;
    println!("wrote {}", public_path.display());
    println!("wrote {}", secret_path.display());
    println!("key id {}", key_id(pair.public_key()));
    Ok(())
}

fn pack(dir: &Path, out: &Path) -> Result<(), Box<dyn Error>> {
    let bytes = rx_plugin::package::pack(dir)?;
    fs::write(out, bytes)?;
    println!("packed {} -> {}", dir.display(), out.display());
    Ok(())
}

fn sign_package(
    input: &Path,
    key_file: Option<&Path>,
    out: Option<&Path>,
) -> Result<(), Box<dyn Error>> {
    let key = load_secret_key(key_file)?;
    let mut package = Package::load(input)?;
    let signature = sign(&package, &key);
    package.insert_file(SIGNATURE_FILE, signature.into_bytes())?;
    let output = out
        .map(Path::to_path_buf)
        .unwrap_or_else(|| default_signed_path(input));
    fs::write(&output, package.pack()?)?;
    println!(
        "signed {} -> {} (key {})",
        input.display(),
        output.display(),
        key_id(&key.verifying_key())
    );
    Ok(())
}

fn verify_package(zip: &Path, public_keys: &[PathBuf]) -> Result<(), Box<dyn Error>> {
    let package = Package::load(zip)?;
    let mut store = TrustStore::default();
    for path in public_keys {
        let text = fs::read_to_string(path)?;
        let name = path
            .file_stem()
            .and_then(OsStr::to_str)
            .unwrap_or("user key");
        store.trust(name, &text)?;
    }
    match verify(&package, &store) {
        Verification::Trusted { key_id, name } => {
            println!("trusted: {name} ({key_id})");
            Ok(())
        }
        Verification::UnknownKey { key_id } => Err(format!("unknown key {key_id}").into()),
        Verification::Unsigned => Err("package is unsigned".into()),
        Verification::Invalid(reason) => Err(format!("invalid signature: {reason}").into()),
    }
}

fn load_secret_key(path: Option<&Path>) -> Result<ed25519_dalek::SigningKey, Box<dyn Error>> {
    let text = match path {
        Some(path) => fs::read_to_string(path)?,
        None => env::var("RX_PLUGIN_SIGNING_KEY").map_err(|_| {
            "no signing key: pass --key <file> or set RX_PLUGIN_SIGNING_KEY to the key contents"
        })?,
    };
    Ok(parse_secret_key(&text)?)
}

fn default_signed_path(input: &Path) -> PathBuf {
    if !input.is_dir() {
        return input.to_path_buf();
    }
    let mut name = input
        .file_name()
        .unwrap_or_else(|| OsStr::new("plugin"))
        .to_os_string();
    name.push(".zip");
    input.with_file_name(name)
}

fn with_extension(prefix: &Path, extension: &str) -> PathBuf {
    let mut name: OsString = prefix.as_os_str().to_os_string();
    name.push(".");
    name.push(extension);
    PathBuf::from(name)
}
