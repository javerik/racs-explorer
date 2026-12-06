# Example plugins

Two small Lua plugins that use the planned `rx` scripting API. They are packed by CI and shipped
with release builds:

| Folder | Plugin id | What it does | Capabilities |
| --- | --- | --- | --- |
| `snapshot-stats/` | `dev.javerik.racs.snapshot-stats` | Takes a snapshot and shows min/max/mean/std of its first part in a window. | `camera-write` |
| `profile-logger/` | `dev.javerik.racs.profile-logger` | Subscribes to `frame_shown`, samples the middle row and appends a CSV line to `<data_dir>/profile.csv`. | none |

Each folder is a plugin package source: `manifest.toml` plus the Lua entry file. `rx-plugin pack`
turns a folder into a deterministic `.zip`; `rx-plugin sign` adds the Ed25519 signature.

```sh
cargo build --release -p rx-plugin
./target/release/rx-plugin pack plugins/snapshot-stats /tmp/snapshot-stats.zip
./target/release/rx-plugin sign plugins/snapshot-stats --key author.key --out /tmp/snapshot-stats.zip
./target/release/rx-plugin verify /tmp/snapshot-stats.zip --pub keys/factory.pub
```

The CI build jobs pack every folder (unsigned on normal branches) and sign and verify them on tags
and on the protected `master`/`dev` branches (using the `RX_FACTORY_SIGNING_KEY` CI variable). See [`docs/scripting/factory-key.md`](../docs/scripting/factory-key.md).

On start, the application installs the zips it finds in a `plugins/` folder next to its executable if
they are signed with the factory key and not installed yet (or only in an older version).
