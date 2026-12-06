# Factory signing key and rotating it

racs-explorer verifies plugins with Ed25519 signatures. The factory key is the key pair the project
uses to sign the example plugins that ship with release builds. Its public half is compiled into the
application, so local builds and releases trust factory-signed plugins by default.

| | |
| --- | --- |
| Public key file | `keys/factory.pub` (committed) |
| Key id | `e9c5df4d317d18da` |
| Signer name in the trust store | `factory` |
| Private key location | offline / the masked CI variable `RX_FACTORY_SIGNING_KEY` |

The compiled-in constant is `rx_plugin::FACTORY_PUBLIC_KEY` in `crates/rx-plugin/src/trust.rs`;
`TrustStore::factory_default()` starts with exactly this key. The private key is **never** committed,
printed or logged. The maintainer keeps a backup offline.

## How CI uses it

The `build:linux` and `build:windows` jobs pack every folder below `plugins/` into
`dist/plugins/<id>-<version>.zip` with `scripts/package-plugins.sh auto`. On tags and on the
protected `master`/`dev` branches, when `RX_FACTORY_SIGNING_KEY` is set, the script signs each
package and verifies it against `keys/factory.pub`; elsewhere the packages are unsigned. Release
builds ship the resulting `dist/plugins/` folder next to the application.

`RX_FACTORY_SIGNING_KEY` must be a **masked** and **protected** CI/CD variable. GitLab masks only
one-line values, so store just the **second line** of `factory.key` (the base64 text, without the
`rx-plugin secret key` header); the script adds the header. A file variable, or the full two-line
key text, is accepted too, but cannot be masked. For local runs:

```sh
# File-type CI variable (path to the key file)
./target/release/rx-plugin sign plugins/snapshot-stats \
    --key "$RX_FACTORY_SIGNING_KEY" --out /tmp/snapshot-stats.zip

# The CLI can also read the key contents from the environment
RX_PLUGIN_SIGNING_KEY="$(cat author.key)" \
    ./target/release/rx-plugin sign plugins/snapshot-stats --out /tmp/snapshot-stats.zip
```

## Rotating the factory key

Generate a new pair with the same tool, keeping the private key offline:

```sh
cargo run -p rx-plugin --bin rx-plugin -- keygen keys/factory
```

This writes `keys/factory.pub` and `keys/factory.key`. Commit **only** `keys/factory.pub`; delete
`keys/factory.key` after storing it in the offline backup and uploading it as the CI variable.

1. Replace the committed `keys/factory.pub` with the new public key.
2. Update the protected CI/CD variable `RX_FACTORY_SIGNING_KEY` with the new private key file.
   Keep it masked and protected; never paste it into an issue, MR, commit or log.
3. Rebuild the application so `include_str!` embeds the new key, and re-run the build jobs on the
   protected branch or tag so released plugins are signed with the new key.
4. Optional: note the new key id in this file and in the release notes. `rx-plugin keygen` prints
   it, and `rx-plugin verify <zip> --pub keys/factory.pub` shows it for an existing package.

Old releases keep trusting the old factory key; a key change therefore requires a new release.
Users can still trust additional author keys in their own trust store, and can disable the factory
key without removing it.
