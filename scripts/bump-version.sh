#!/usr/bin/env bash
#
# bump-version.sh — cut a new signed player release in one command: bump the
# version where it lives, gate on tests + clippy, make a GPG-signed release
# commit and annotated signed tag, push both, build + GPG-sign the Arch package
# (with signed checksum), publish to the [aelum] repo, attach the signed
# artifacts to a GitHub release, and delete the superseded package from R2.
#
# The version lives in three places, and Cargo.lock carries the workspace crate
# versions too:
#   Cargo.toml               [workspace.package].version — the source of truth
#   packaging/PKGBUILD       pkgver (build-pkg.sh fails fast when they drift)
#   player-ui/data/*.metainfo.xml   the AppStream release list users see
#   Cargo.lock               refreshed by `cargo check`; the PKGBUILD builds
#                            with `cargo build --release --locked`, so a stale
#                            lock fails the package build — refresh before the
#                            commit, not after.
#
# Signing: the release commit and tag use the git user's GPG key
# (`user.signingkey`/`commit.gpgsign`), while the package, checksum, and repo
# DB are signed with AELUM_GPG_KEY from release.env — every artifact a release
# publishes carries a GPG signature.
#
# The old package is deleted from R2 only AFTER the publish verified the new
# DB entry: there is never a moment where the served DB names a missing file.
# The GitHub release is created only after that publish succeeds, and before
# the old package is deleted, so a failure leaves the old artifact reachable.
# (The DBs are not edge-cached — cf-cache-status: DYNAMIC, measured 2026-11-18,
# see docs/release.md — so the only stale pointer left is a client that has not
# synced since, and both -Syu and the app's Update press sync first.)
#
# Prerequisites for publishing: release.env in this repo (R2 credentials +
# AELUM_GPG_KEY/GPG_PASSPHRASE), `gh` authenticated for the GitHub release,
# and `rclone` for pruning the superseded R2 package.
#
# Usage:
#   ./scripts/bump-version.sh 0.1.2                     # full release
#   ./scripts/bump-version.sh 0.1.2 --changes "Fixed X" [--changes "Y"]
#   ./scripts/bump-version.sh 0.1.2 --no-push          # rehearsal, no publish
#   ./scripts/bump-version.sh 0.1.2 --keep-old        # keep the old pkg on R2
#
# Flags:
#   --changes <text>   one AppStream/GitHub release note bullet (repeatable);
#                      without any, the AppStream entry is written bare and
#                      the GitHub release uses generated notes.
#   --no-push          commit + signed tag locally and build; skip push,
#                      repo publish, GitHub release, and delete.
#   --no-publish       push commit + signed tag and build; skip repo publish,
#                      GitHub release, and delete.
#   --keep-old         publish, but leave the superseded package on R2.
#   --no-test          skip the test + clippy gate (rehearsals).

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
METAINFO="$ROOT_DIR/player-ui/data/aelum.videoplayer.Player.metainfo.xml"

NEW_VER=""
NO_PUSH=false
NO_PUBLISH=false
KEEP_OLD=false
NO_TEST=false
CHANGES=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --changes)  CHANGES+=("$2"); shift 2 ;;
        --no-push)  NO_PUSH=true; shift ;;
        --no-publish) NO_PUBLISH=true; shift ;;
        --keep-old) KEEP_OLD=true; shift ;;
        --no-test)  NO_TEST=true; shift ;;
        *)
            if [[ -n "$NEW_VER" ]]; then echo "Usage: $0 <new-version> [flags]" >&2; exit 2; fi
            NEW_VER="$1"; shift ;;
    esac
done

if [[ ! "$NEW_VER" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "Usage: $0 <new-version: X.Y.Z> [--changes <text>] [--no-push] [--no-publish] [--keep-old] [--no-test]" >&2
    exit 2
fi

cd "$ROOT_DIR"

# Local signing secrets (gitignored), same as build-pkg.sh.
if [[ -f "$ROOT_DIR/release.env" ]]; then
    set -a; . "$ROOT_DIR/release.env"; set +a
fi

# ── Preconditions ─────────────────────────────────────────────────────────────
# build-pkg.sh tars the *tracked tree* (working-tree contents of tracked
# files), and the commit is supposed to be exactly what was built and
# published — so tracked files must be clean before anything is touched.
if [[ -n "$(git status --porcelain --untracked-files=no)" ]]; then
    echo "Error: uncommitted changes in tracked files — commit or stash them first." >&2
    exit 1
fi

TAG="v$NEW_VER"
if git rev-parse -q --verify "refs/tags/$TAG" >/dev/null; then
    echo "Error: tag $TAG already exists." >&2
    exit 1
fi
if [[ -z "${AELUM_GPG_KEY:-}" ]]; then
    echo "Error: AELUM_GPG_KEY is not set — copy release.env.example to release.env (releases are GPG-signed)." >&2
    exit 1
fi
if ! $NO_PUSH && ! $NO_PUBLISH; then
    command -v gh >/dev/null 2>&1 || { echo "Error: gh not found — needed for the GitHub release." >&2; exit 1; }
    gh auth status >/dev/null 2>&1 || { echo "Error: gh is not authenticated — run 'gh auth login'." >&2; exit 1; }
    command -v rclone >/dev/null 2>&1 || { echo "Error: rclone not found — needed for repo publish and R2 cleanup." >&2; exit 1; }
    [[ -x "$SCRIPT_DIR/publish-repo.sh" ]] \
        || { echo "Error: $SCRIPT_DIR/publish-repo.sh is missing." >&2; exit 1; }
    for var in R2_ACCOUNT_ID R2_ACCESS_KEY R2_SECRET_KEY; do
        [[ -n "${!var:-}" ]] || { echo "Error: $var is not set — fill release.env (see docs/release.md)." >&2; exit 1; }
    done
fi

CARGO_TOML="$ROOT_DIR/Cargo.toml"
PKGBUILD="$ROOT_DIR/packaging/PKGBUILD"

CUR_VER="$(awk '
    /^\[workspace\.package\]/ { insec=1; next }
    /^\[/ { insec=0 }
    insec && /^version = / { gsub(/"/, ""); print $3; exit }
' "$CARGO_TOML")"
OLD_PKG_NAME="$(sed -n 's/^pkgname=\(.*\)$/\1/p' "$PKGBUILD" | head -n1)"
OLD_PKGREL="$(sed -n 's/^pkgrel=\(.*\)$/\1/p' "$PKGBUILD" | head -n1)"

if command -v vercmp >/dev/null 2>&1; then
    [[ "$(vercmp "$NEW_VER" "$CUR_VER")" -gt 0 ]] \
        || { echo "Error: $NEW_VER is not newer than $CUR_VER (vercmp)." >&2; exit 1; }
elif [[ "$NEW_VER" == "$CUR_VER" ]]; then
    echo "Error: $NEW_VER is the current version." >&2
    exit 1
fi

echo "==> Bumping $CUR_VER -> $NEW_VER"

# ── Version files ─────────────────────────────────────────────────────────────
# Only the version line INSIDE [workspace.package]: dependency tables have
# their own `version =` lines that must not move.
NEW_VER="$NEW_VER" awk '
    /^\[workspace\.package\]/ { insec=1; print; next }
    /^\[/ { insec=0 }
    insec && /^version = / { sub(/"[^"]*"/, "\"" ENVIRON["NEW_VER"] "\""); insec=0 }
    { print }
' "$CARGO_TOML" > "$CARGO_TOML.new" && mv "$CARGO_TOML.new" "$CARGO_TOML"
grep -q "^version = \"$NEW_VER\"" "$CARGO_TOML" \
    || { echo "Error: Cargo.toml was not updated." >&2; exit 1; }

sed -i "s/^pkgver=.*/pkgver=$NEW_VER/" "$PKGBUILD"
grep -q "^pkgver=$NEW_VER$" "$PKGBUILD" \
    || { echo "Error: PKGBUILD was not updated." >&2; exit 1; }

# ── AppStream release entry (newest first, after the <releases> line) ────────
# XML-escape the bullets; & is the one people write by accident.
ITEMS=""
for c in "${CHANGES[@]+"${CHANGES[@]}"}"; do
    esc="$(printf '%s' "$c" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g')"
    ITEMS+="          <li>${esc}</li>"$'\n'
done
TODAY="$(date +%F)"
NEW_VER="$NEW_VER" TODAY="$TODAY" ITEMS="$ITEMS" awk '
    { print }
    /<releases>/ && !done {
        done = 1
        if (ENVIRON["ITEMS"] != "")
            printf "    <release version=\"%s\" date=\"%s\">\n      <description>\n        <ul>\n%s        </ul>\n      </description>\n    </release>\n",
                ENVIRON["NEW_VER"], ENVIRON["TODAY"], ENVIRON["ITEMS"]
        else
            printf "    <release version=\"%s\" date=\"%s\"/>\n", ENVIRON["NEW_VER"], ENVIRON["TODAY"]
    }
    END { if (!done) exit 1 }
' "$METAINFO" > "$METAINFO.new" && mv "$METAINFO.new" "$METAINFO"
grep -q "<release version=\"$NEW_VER\"" "$METAINFO" \
    || { echo "Error: the metainfo release entry was not added." >&2; exit 1; }

# ── Cargo.lock: makepkg builds with --locked, so the lock must match ─────────
echo "==> Refreshing Cargo.lock..."
cargo check --workspace >/dev/null

# ── Gate: the repo must stay green at a release ──────────────────────────────
if ! $NO_TEST; then
    echo "==> cargo test --workspace..."
    cargo test --workspace >/dev/null
    echo "==> cargo clippy --workspace --all-targets..."
    CLIPPY_LOG="$(mktemp)"
    cargo clippy --workspace --all-targets >"$CLIPPY_LOG" 2>&1 \
        || { echo "Error: clippy failed:" >&2; tail -20 "$CLIPPY_LOG" >&2; rm -f "$CLIPPY_LOG"; exit 1; }
    if grep -q "^warning" "$CLIPPY_LOG"; then
        echo "Error: clippy warnings — fix them before releasing." >&2
        grep "^warning" "$CLIPPY_LOG" | head -5 >&2
        rm -f "$CLIPPY_LOG"
        exit 1
    fi
    rm -f "$CLIPPY_LOG"
fi

# ── Signed commit + tag ──────────────────────────────────────────────────────
git add "$CARGO_TOML" "$ROOT_DIR/Cargo.lock" "$PKGBUILD" "$METAINFO"
git commit -S -m "chore(release): $NEW_VER"
git tag -s -a "$TAG" -m "aelum-video-player $NEW_VER"
git tag -v "$TAG" >/dev/null 2>&1 \
    || { echo "Error: tag $TAG GPG signature does not verify." >&2; exit 1; }
echo "==> Signed commit and tag $TAG created."
if ! $NO_PUSH; then
    git push
    git push origin "refs/tags/$TAG"
    echo "==> Pushed commit and tag $TAG."
fi

# ── Build ─────────────────────────────────────────────────────────────────────
"$SCRIPT_DIR/build-pkg.sh"
shopt -s nullglob
PKGS=("$ROOT_DIR/dist/${OLD_PKG_NAME}-${NEW_VER}-"*.pkg.tar.zst)
shopt -u nullglob
if [[ ${#PKGS[@]} -ne 1 ]]; then
    echo "Error: expected one built package for $NEW_VER in dist/, found ${#PKGS[@]}." >&2
    exit 1
fi
PKG="${PKGS[0]}"
BASE="$(basename "$PKG")"
ASSETS=("$PKG" "$PKG.sha256" "$PKG.sha256.asc" "$PKG.asc")
for asset in "${ASSETS[@]}"; do
    [[ -f "$asset" ]] || { echo "Error: missing release asset $asset." >&2; exit 1; }
done

# A rehearsal must not touch the repo: publishing a package whose release
# commit was never pushed would serve an artifact that no commit describes.
if $NO_PUSH || $NO_PUBLISH; then
    if $NO_PUSH; then
        echo "==> Stopping after the build (--no-push)."
        echo "    Rehearsal: undo with \`git reset --hard HEAD~1\`, \`git tag -d $TAG\`,"
        echo "    and remove dist/*-$NEW_VER-*."
    else
        echo "==> Stopping after the build (--no-publish)."
    fi
    exit 0
fi

# ── Publish to the [aelum] repo ──────────────────────────────────────────────
"$SCRIPT_DIR/publish-repo.sh" "$PKG"

# ── GitHub release with the signed artifacts ─────────────────────────────────
echo "==> Creating GitHub release $TAG..."
NOTES=""
for c in "${CHANGES[@]+"${CHANGES[@]}"}"; do
    NOTES+="- ${c}"$'\n'
done
RELEASE_ARGS=(--title "aelum-video-player $NEW_VER" --verify-tag --latest)
if [[ -n "$NOTES" ]]; then
    RELEASE_ARGS+=(--notes "$NOTES")
else
    RELEASE_ARGS+=(--generate-notes)
fi
if ! gh release create "$TAG" "${ASSETS[@]}" "${RELEASE_ARGS[@]}"; then
    echo "Error: GitHub release $TAG failed — the package is already in [aelum], retry the release step." >&2
    exit 1
fi
RELEASE_URL="$(gh release view "$TAG" --json url -q .url)"
echo "==> GitHub release: $RELEASE_URL"

# ── Delete the superseded package (after the new DB entry is verified) ───────
REPO_ARCH="${REPO_ARCH:-x86_64}"
if $KEEP_OLD; then
    echo "==> --keep-old: leaving ${OLD_PKG_NAME}-${CUR_VER}-${OLD_PKGREL} on R2."
else
    RCLONE_CONF="$(mktemp)"
    cat > "$RCLONE_CONF" <<EOF
[r2]
type = s3
provider = Cloudflare
access_key_id = ${R2_ACCESS_KEY:?}
secret_access_key = ${R2_SECRET_KEY:?}
endpoint = https://${R2_ACCOUNT_ID:?}.r2.cloudflarestorage.com
no_check_bucket = true
acl = public-read
EOF
    trap 'rm -f "$RCLONE_CONF"' EXIT
    OLD_BASE="${OLD_PKG_NAME}-${CUR_VER}-${OLD_PKGREL}-${REPO_ARCH}.pkg.tar.zst"
    REMOTE="r2:${R2_BUCKET:-aelum}/repo/${REPO_ARCH}"
    echo "==> Deleting the superseded package: $OLD_BASE (+ .sig)"
    rclone --config "$RCLONE_CONF" delete "$REMOTE/$OLD_BASE"
    rclone --config "$RCLONE_CONF" delete "$REMOTE/$OLD_BASE.sig"
    if rclone --config "$RCLONE_CONF" ls "$REMOTE/" | grep -q "^.*${OLD_BASE}\$"; then
        echo "Error: $OLD_BASE is still on R2." >&2
        exit 1
    fi
    echo "    deleted OK"
fi

echo
echo "Released $NEW_VER:"
echo "  $RELEASE_URL"
echo "  https://cdn.aelum.dev/repo/${REPO_ARCH}/${BASE}"
echo "Users: sudo pacman -Syu"
echo "Journal: add the release to PROGRESS.md (local, not committed)."
