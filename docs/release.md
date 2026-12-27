# Release pipeline

Everything needed to cut, sign, publish and verify a release lives in this
repository. There is no sibling checkout to maintain — the only local file
outside git is the gitignored `release.env`.

```bash
./scripts/bump-version.sh 0.2.0 --changes "What changed" [--changes "…"]
```

## What the command does

1. **Bump** the version in `Cargo.toml` (source of truth), `Cargo.lock`,
   `packaging/PKGBUILD`, and prepends the release entry to
   `player-ui/data/aelum.videoplayer.Player.metainfo.xml`.
2. **Gate** on `cargo test --workspace` and zero-warning
   `cargo clippy --workspace --all-targets`.
3. **Commit + tag**: creates a GPG-signed release commit and a signed annotated
   tag `v<version>`, verifies the tag locally, and pushes both.
4. **Build + sign** the Arch package with `scripts/build-pkg.sh`: package,
   `.sha256`, detached `.asc` for both the package and the checksum.
5. **Publish to `[aelum]`** with `scripts/publish-repo.sh`: merges into the
   signed pacman database on R2 and verifies the uploaded DB.
6. **GitHub release** titled `aelum-video-player <version>`, with the release
   notes and all signed artifacts attached.
7. **Prune** the superseded package from R2 only after the new DB entry and
   GitHub release succeeded.

The release is GPG-signed end to end: the commit and tag use your git signing
key (`user.signingkey`), while the package, checksum and repository database
use `AELUM_GPG_KEY` from `release.env`.

## Set up `release.env`

```bash
cp release.env.example release.env   # gitignored; chmod 600
```

Required for a full release:

- `AELUM_GPG_KEY` — the release signing key (fingerprint or UID).
- `GPG_PASSPHRASE` — its passphrase, or leave unset and unlock the keyring.
  Headless/CI machines can instead set `AELUM_GPG_PRIVATE_KEY_B64`.
- `R2_ACCOUNT_ID`, `R2_ACCESS_KEY`, `R2_SECRET_KEY` — a Cloudflare R2 API
  token with Object Read & Write on the `aelum` bucket.

Also needed on the release machine: `gh auth login` (GitHub release) and
`rclone` (R2 upload/prune), plus the usual `base-devel`, `git`, `gpg`.

## Flags

| Flag | Effect |
|---|---|
| `--changes "text"` | One release-note bullet (also AppStream changelog); repeatable. Without any, the GitHub release uses generated notes. |
| `--no-push` | Signed commit + tag locally, build package, stop before pushing/publishing. Undo with `git reset --hard HEAD~1`, `git tag -d v<ver>`. |
| `--no-publish` | Push commit + tag and build package, stop before publish/release/prune. |
| `--keep-old` | Publish, but leave the superseded package on R2. |
| `--no-test` | Skip tests/clippy (rehearsals only). |

## Artifacts

`dist/aelum-video-player-<version>-1-x86_64.pkg.tar.zst` plus:

- `.sha256` — checksum;
- `.sha256.asc` — detached signature of the checksum;
- `.asc` — detached signature of the package.

The same signed assets are uploaded to the GitHub release, and the pacman repo
additionally gets binary `.sig` files (`repo-add`/pacman form) for the
database, `.files` index and package.

To verify a downloaded release:

```bash
sha256sum -c aelum-video-player-<version>-1-x86_64.pkg.tar.zst.sha256
gpg --verify aelum-video-player-<version>-1-x86_64.pkg.tar.zst.sha256.asc \
             aelum-video-player-<version>-1-x86_64.pkg.tar.zst.sha256
gpg --verify aelum-video-player-<version>-1-x86_64.pkg.tar.zst.asc \
             aelum-video-player-<version>-1-x86_64.pkg.tar.zst
```

## The `[aelum]` pacman repository

Published under `https://cdn.aelum.dev/repo/x86_64/`:

- `aelum.db(.sig)` and `aelum.db.tar.gz(.sig)` — same bytes, cleartext +
  compressed names (pacman 7.1 requests the extensionless name);
- `aelum.files(.sig)` — file index (`pacman -F`);
- `<package>-<version>-<rel>-x86_64.pkg.tar.zst(.sig)` — only the newest
  version per package is kept (the release pipeline prunes the old one after
  the new DB entry verifies);
- `../aelum.gpg` — public release key for one-time bootstrap.

Only the newest package version is served, so old direct URLs return 404;
`pacman -Syu` syncs the database first and is always the correct update path.
The DB objects are not edge-cached (`cf-cache-status: DYNAMIC`), so a
published DB is visible to the next sync.

Users on an Aelum install already have the repo and trusted key configured.
On another Arch system:

```ini
[aelum]
SigLevel = Required DatabaseRequired
Server = https://cdn.aelum.dev/repo/$arch
```

```bash
curl -O https://cdn.aelum.dev/repo/aelum.gpg
sudo pacman-key --add aelum.gpg
sudo pacman-key --lsign-key <RELEASE_KEY_FINGERPRINT>
```

## Key rotation

The release key is trusted in two places that must move together: the public
key published at `cdn.aelum.dev/repo/aelum.gpg` (which `publish-repo.sh`
refreshes from `AELUM_GPG_KEY` on every publish) and the keyring baked into
new installs/ISOs (`live-iso`, the installer, and the website WKD copy).

If you rotate keys, update the trust in the installer/live-iso/website first.
Existing installs that only trust the previous key will reject a database
signed by the new one until they trust it:

```bash
curl -O https://cdn.aelum.dev/repo/aelum.gpg
sudo pacman-key --add aelum.gpg
sudo pacman-key --lsign-key <NEW_RELEASE_KEY_FINGERPRINT>
```

## Verification and tests

- `.github/workflows/ci.yml` builds, lints, tests, builds the Arch package, and
  runs the offline repository publisher fixture (`scripts/test-publish-repo.sh`)
  in an Arch container.
- `.github/workflows/release.yml` runs when a release is published and fails
  unless the tag is a valid GPG-signed annotated tag and the attached package
  and checksum signatures verify against the published release key.
- `./scripts/test-publish-repo.sh` can be run locally; it exercises add,
  replace, refuse-downgrade, idempotent re-publish, a shared multi-package DB,
  and all signatures with a throwaway key — no root, network or R2.
