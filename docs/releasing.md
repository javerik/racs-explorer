# Releasing racs-explorer

A tag `vX.Y.Z` on a commit in `master` makes the GitLab pipeline build the Linux and Windows packages, upload them
to the generic package registry and create the GitLab release `vX.Y.Z` with the CHANGELOG section as release notes.
Tags `vX.Y.Z-rc.N` do the same as a pre-release (release candidate).

## One-time GitLab settings

- **Protected tags `v*`** (Settings > Repository > Protected tags, "Allowed to create": Maintainers). Protected
  CI/CD variables are only given to pipelines of protected branches and protected tags. Without this setting the
  release pipeline has no `RX_FACTORY_SIGNING_KEY`, the example plugins would be unsigned, and `release:check`
  fails with "protect the tags v*".
- `RX_FACTORY_SIGNING_KEY` (Settings > CI/CD > Variables) stays protected and masked, as for the plugin signing
  (#19).
- The job token needs no extra rights: `CI_JOB_TOKEN` may upload generic packages and create releases in its own
  project. The package registry must be enabled (Settings > General > Visibility, "Packages").

## Making a release

1. On `dev`, bump the version in `Cargo.toml` (`[workspace.package] version = "X.Y.Z"`; all crates inherit it) and
   run `cargo build` so `Cargo.lock` follows.
2. In `CHANGELOG.md`, rename `## [Unreleased]` to `## [X.Y.Z] - YYYY-MM-DD` and add a new empty
   `## [Unreleased]` above it. The text of the `[X.Y.Z]` section (up to the next `## ` heading) becomes the release
   notes; link definitions such as `[X.Y.Z]: https://...` are left out.
3. Commit (`chore(release): X.Y.Z`), push, and let the `dev` pipeline pass.
4. Merge `dev` into `master` (merge request), and wait for the `master` pipeline.
5. Tag the merge commit on `master` and push the tag:

   ```sh
   git fetch origin
   git tag -a vX.Y.Z -m "racs-explorer X.Y.Z" origin/master
   git push origin vX.Y.Z
   ```

6. Follow the tag pipeline. When it is green, the release is under Deploy > Releases and the files under
   Deploy > Package registry > `racs-explorer` `X.Y.Z`.

Check a tag locally before pushing it (no network access unless `CI` is set):

```sh
RX_RELEASE_MASTER_REF=origin/master scripts/release-check.sh vX.Y.Z /tmp/rel   # writes release-notes.md, release.env
```

## Release candidates

Tag `vX.Y.Z-rc.N` (any `vX.Y.Z-PRE` with a dot-separated alphanumeric suffix works). The pipeline is the same, with
these differences:

- The workspace version may be `X.Y.Z` (usual: bump once, tag rc.1, rc.2, ..., then `vX.Y.Z` on the same version)
  or exactly `X.Y.Z-rc.N`.
- The notes come from `## [X.Y.Z-rc.N]`, `## [X.Y.Z]` or `## [Unreleased]`, the first one that exists. So a release
  candidate can be tagged before the CHANGELOG section is renamed.
- The GitLab Releases API has no pre-release flag, so the release is named `racs-explorer X.Y.Z-rc.N (Pre-release)`
  and its notes begin with "**Pre-release** of racs-explorer X.Y.Z for testing".
- Packages go to `racs-explorer/X.Y.Z-rc.N` and are named `racs-explorer-X.Y.Z-rc.N-...`.

The tag commit must still be on `master`. To try the pipeline on a test commit that is not on `master`, push the
tag with a pipeline variable that skips this one check:

```sh
git tag v1.0.0-rc.1 && git push -o ci.variable="RX_RELEASE_SKIP_MASTER_CHECK=1" origin v1.0.0-rc.1
```

## What the pipeline does

All release jobs run only for tags matching `^v\d` (stage `release`, see `.gitlab-ci.yml`). The logic is in scripts
that also run locally.

| Job | Needs | Does |
|---|---|---|
| `release:check` | nothing (starts at once) | `scripts/release-check.sh`: tag format, tag commit contained in `origin/master` (`git merge-base --is-ancestor`; tag pipelines have no branch), tag = workspace version, CHANGELOG section present and not empty, signing key available. Writes `release-notes.md` and `release.env` (dotenv: `RELEASE_TAG`, `RELEASE_VERSION`, `RELEASE_BASE_VERSION`, `RELEASE_PRERELEASE`, `RELEASE_NAME`). |
| `release:package` | `release:check`, `build:linux`, `build:windows` (artifacts), `lint:fmt`, `lint:clippy`, `test:workspace` (must pass) | `scripts/release-package.sh`: the two packages and `SHA256SUMS` in `release/`; `scripts/release-upload.sh`: uploads them with `CI_JOB_TOKEN` to `packages/generic/racs-explorer/<version>/`. |
| `release:publish` | `release:check`, `release:package` | `scripts/release-publish.sh`: `POST /projects/:id/releases` with `CI_JOB_TOKEN`: tag, name, notes and asset links (`link_type: package`) to the three registry files. |

Package contents (folder `racs-explorer-<version>-<platform>/` inside the archive):

| File | Linux `.tar.gz` | Windows `.zip` |
|---|---|---|
| program | `racs-explorer` | `racs-explorer.exe` + MinGW runtime DLLs |
| `plugins/` | signed example plugins (`release-package.sh` refuses unsigned ones) | same |
| `README.md`, `LICENSE-MIT`, `LICENSE-APACHE`, `THIRD-PARTY-NOTICES.md` | yes | yes |
| `examples/kiosk.lua` | yes | yes |

`THIRD-PARTY-NOTICES.md` is taken from the build artifacts or generated with `scripts/third-party.sh`; the LICENSE
files are copied when present.

Test the packaging locally with a release build (the Windows zip can be a CI artifact of `build:windows`):

```sh
cargo build --release -p racs-explorer -p rx-plugin
scripts/package-plugins.sh pack                     # unsigned locally, hence RX_RELEASE_ALLOW_UNSIGNED=1
RX_RELEASE_ALLOW_UNSIGNED=1 RX_WINDOWS_ZIP=/path/to/racs-explorer-windows-x86_64.zip \
  scripts/release-package.sh 1.0.0-rc.1 /tmp/rel
scripts/release-upload.sh 1.0.0-rc.1 /tmp/rel --dry-run
RX_RELEASE_SKIP_MASTER_CHECK=1 scripts/release-check.sh v1.0.0-rc.1 /tmp/rel   # release.env, release-notes.md
(cd /tmp/rel && "$OLDPWD/scripts/release-publish.sh" --dry-run)
```

## When something fails

- Fix the cause, then either retry the failed job (same tag) or delete the tag and tag again.
- A retried `release:package` uploads the files again; the registry then holds duplicates (the release links point
  to the newest). Delete the old ones if that matters (below).
- `release:publish` fails with "exists already" if the release is there; delete the release first.

## Deleting a test release

Deleting a release does not delete its tag or its packages; remove all three:

1. **Release**: Deploy > Releases > the release > Edit > Delete (or
   `curl --request DELETE --header "PRIVATE-TOKEN: <token>" "$API/projects/<id>/releases/v1.0.0-rc.1"`).
2. **Package**: Deploy > Package registry > `racs-explorer` version `1.0.0-rc.1` > Delete (or
   `DELETE $API/projects/<id>/packages/<package_id>`, the id from `GET $API/projects/<id>/packages?package_name=racs-explorer`).
3. **Tag**: `git push origin --delete v1.0.0-rc.1 && git tag -d v1.0.0-rc.1` (a protected tag can be deleted by
   Maintainers in Code > Tags).

## GitHub releases

The public repository `github.com/javerik/racs-explorer` gets its commits and tags from the GitLab job
`sync:upstream` (#51), as squash commits on `main`. GitHub Actions then do the same as the GitLab pipeline, without
the GitLab-only parts (package registry, Releases API, report widgets):

- `.github/workflows/ci.yml` runs on pushes to `main` and on pull requests. It has the same jobs as GitLab (fmt,
  clean-room, clippy, tests with the 80 % line minimum, Linux build, Windows cross-build), in the same
  `rust:1.99-bookworm` image. The test reports and builds are workflow artifacts.
- `.github/workflows/release.yml` runs when a tag `v*` arrives:
  1. `check`: `scripts/release-check.sh` with `RX_RELEASE_MASTER_REF=origin/main`, because on GitHub the tag points
     at a squash commit on `main`.
  2. `ci`: the whole `ci.yml` (`secrets: inherit`), with the build jobs in the environment `release`, so the example
     plugins are signed. There the build jobs run `package-plugins.sh sign`, which fails at once when the key is
     missing.
  3. `package`: `scripts/release-package.sh`.
  4. `publish`: `gh release create`, with the CHANGELOG notes and the two packages plus `SHA256SUMS` attached. A tag
     `vX.Y.Z-PRE` becomes a GitHub pre-release. The name has no "(Pre-release)" suffix, because GitHub marks
     pre-releases itself.

### One-time GitHub settings

- **Environment `release`** (Settings > Environments > New environment):
  - Deployment branches and tags: "Selected branches and tags", add the tag rule `v*`.
  - Environment secret `RX_FACTORY_SIGNING_KEY`: the same value as the GitLab variable (the base64 line of the
    factory secret key). A repository secret of that name works too, because `release.yml` passes its secrets on
    to `ci.yml`; the environment secret is safer, because only tag runs can read it.
  - Only release runs on tags use this environment. Branch and pull-request builds never see the key and pack
    unsigned plugins.
- Actions may create releases: the `publish` job asks for `contents: write` itself. If the repository restricts the
  default token (Settings > Actions > General > Workflow permissions), that request is still granted.

### Order for a release

1. Release on GitLab as described above. Wait until the tag pipeline is green.
2. Run the manual job `sync:upstream` in that tag pipeline. It pushes the squash commit to `main` and the tag.
3. The tag starts `release.yml` on GitHub. The release is under Releases when it is green.

### Dry run

Actions > Release > Run workflow, with `dry_run` ticked (the default), builds and packages without publishing. The
packages are the run's artifact `release-packages`.

- Started from a **tag** ("Use workflow from: Tags > vX.Y.Z"), the run uses the environment and signs like a real
  release.
- Started from **`main`** with the input `tag` set to the version's tag name, it checks that tag name against the
  workspace version and the CHANGELOG, but packs unsigned plugins (`RX_RELEASE_ALLOW_UNSIGNED=1`), because the
  environment admits only tags.

## Publishing to GitHub

The public repository `github.com/javerik/racs-explorer` is fed by the manual GitLab job `sync:upstream`
(`scripts/sync-upstream.sh`, the same as in opensource/rust-lua). The job takes the commit, minus the paths in
`.upstream-exclude`, and makes it one squash commit on top of GitHub `main` (fast-forward, never a force-push). On a
tag pipeline it also pushes the tag at that commit, which starts the GitHub release (section "GitHub releases"). The
GitLab history, the branches other than `master` and the excluded paths stay on GitLab.

Not published (`.upstream-exclude`): `CLAUDE.md`, `.claude`, `.opencode`, `.gitlab-ci.yml`, `.idea`,
`.upstream-exclude` itself, `docs/roadmap.md`, `scripts/release-upload.sh`, `scripts/release-publish.sh` and
`tools/progress-site` (its own Cargo workspace, so the published workspace builds without it). The script warns about
published files that still mention the GitLab host (pattern `SYNC_LEAK_PATTERN`; `SYNC_STRICT=1` makes it fail). Expected:
the link definitions at the end of `CHANGELOG.md`.

### One-time setup

1. Create the empty repository `javerik/racs-explorer` on GitHub (no README, no licence: the first sync creates
   `main`).
2. Create a fine-grained personal access token for that repository only, with **Contents: read and write** and
   **Workflows: read and write** (the commits contain `.github/workflows/`).
3. In GitLab, Settings > CI/CD > Variables:
   - `GITHUB_SYNC_TOKEN`: the token, **masked** and **protected** (the job runs only on `master` and on the
     protected tags `v*`; `master` must be a protected branch).
   - Optional: `GITHUB_USER` (default `x-access-token`), `UPSTREAM_AUTHOR_NAME` / `UPSTREAM_AUTHOR_EMAIL` (author of
     the squash commits; default the GitLab user who runs the job).
   - Settings > CI/CD > Variables > "Minimum role to use pipeline variables": at least Developer, so `SYNC_MESSAGE`
     can be set in the job's form.
4. Set up the GitHub side for releases (environment `release`, section "GitHub releases").

### Running it

- **On `master`** (after a merge from `dev`): open the pipeline, start `sync:upstream` from its job page and enter
  `SYNC_MESSAGE` (the commit message on GitHub, e.g. `Sync with GitLab master: rust-lua 2.0.2, GitHub CI`). Without it
  the job fails at once.
- **On a tag `vX.Y.Z`**: the job becomes available after `release:publish` has passed. `SYNC_MESSAGE` defaults to
  `Release vX.Y.Z`. The squash commit and the tag are pushed together (`git push --atomic`).
- `DRY_RUN=1` (job variable, or locally) builds the tree and the commit and prints what would be pushed, without
  pushing. Locally: `SYNC_MESSAGE=test DRY_RUN=1 scripts/sync-upstream.sh`.
- Two runs never race: the job uses `resource_group: upstream-sync`.
