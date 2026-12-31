#!/bin/sh
# Ride CLI installer for macOS and Linux.
#
# Usage:
#   curl -fsSL https://raw.githubusercontent.com/sheason2019/Ride/main/scripts/install.sh | sh
#
# Environment variables (or flags via `sh -s --`):
#   RIDE_VERSION      Pin a release tag or semver (e.g. v0.1.2 or 0.1.2-rc.2)
#   RIDE_CHANNEL      Release channel: stable (default) or beta
#   RIDE_INSTALL_DIR  Destination directory (default: $XDG_BIN_HOME or $HOME/.local/bin)
#   RIDE_REPO         GitHub repository (default: sheason2019/Ride)
#   RIDE_NO_VERIFY    Set to 1 to skip SHA-256 verification against SHA256SUMS.txt
#   GITHUB_TOKEN      Optional GitHub API token to avoid anonymous rate limits

set -eu

RIDE_REPO="${RIDE_REPO:-sheason2019/Ride}"
RIDE_CHANNEL="${RIDE_CHANNEL:-stable}"
RIDE_VERSION="${RIDE_VERSION:-}"
RIDE_INSTALL_DIR="${RIDE_INSTALL_DIR:-${XDG_BIN_HOME:-$HOME/.local/bin}}"
RIDE_NO_VERIFY="${RIDE_NO_VERIFY:-0}"

WORK_DIR=""
STAGE=""

say() {
    printf '%s\n' "$*"
}

err() {
    printf 'error: %s\n' "$*" >&2
    exit 1
}

cleanup() {
    if [ -n "$STAGE" ]; then
        rm -f "$STAGE"
    fi
    if [ -n "$WORK_DIR" ]; then
        rm -rf "$WORK_DIR"
    fi
}

trap 'cleanup' EXIT
trap 'cleanup; exit 130' INT
trap 'cleanup; exit 143' TERM

need_cmd() {
    if ! command -v "$1" >/dev/null 2>&1; then
        err "required command '$1' was not found on PATH"
    fi
}

usage() {
    cat <<'EOF'
Install the prebuilt Ride CLI binary for macOS or Linux.

Usage:
  install.sh [options]

Options:
  --version <ver>   Install a specific tag or version (e.g. v0.1.2, 0.1.2-rc.2)
  --beta            Install the newest release including pre-releases
  --dir <path>      Install directory (default: $XDG_BIN_HOME or $HOME/.local/bin)
  --no-verify       Skip SHA-256 verification against SHA256SUMS.txt
  -h, --help        Show this help message
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --version)
            [ "$#" -ge 2 ] || err "--version requires a value"
            [ -n "$2" ] || err "--version requires a non-empty value"
            RIDE_VERSION="$2"
            shift 2
            ;;
        --version=*)
            RIDE_VERSION="${1#--version=}"
            [ -n "$RIDE_VERSION" ] || err "--version requires a non-empty value"
            shift
            ;;
        --beta)
            RIDE_CHANNEL="beta"
            shift
            ;;
        --dir)
            [ "$#" -ge 2 ] || err "--dir requires a path"
            [ -n "$2" ] || err "--dir requires a non-empty path"
            RIDE_INSTALL_DIR="$2"
            shift 2
            ;;
        --dir=*)
            RIDE_INSTALL_DIR="${1#--dir=}"
            [ -n "$RIDE_INSTALL_DIR" ] || err "--dir requires a non-empty path"
            shift
            ;;
        --no-verify)
            RIDE_NO_VERIFY="1"
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            err "unknown option: $1 (pass --help for usage)"
            ;;
    esac
done

[ -n "$RIDE_INSTALL_DIR" ] || err "RIDE_INSTALL_DIR must not be empty"

case "$RIDE_CHANNEL" in
    stable|beta) ;;
    *) err "invalid RIDE_CHANNEL '$RIDE_CHANNEL' (expected 'stable' or 'beta')" ;;
esac

need_cmd curl
need_cmd tar
need_cmd mktemp
need_cmd awk

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
    Darwin)
        case "$ARCH" in
            arm64|aarch64) TARGET="aarch64-apple-darwin" ;;
            *) err "no prebuilt macOS binary for '$ARCH' (only Apple Silicon arm64 is published; build with 'cargo install --locked ride-cli')" ;;
        esac
        ;;
    Linux)
        case "$ARCH" in
            x86_64|amd64) TARGET="x86_64-unknown-linux-gnu" ;;
            aarch64|arm64) TARGET="aarch64-unknown-linux-gnu" ;;
            *) err "no prebuilt Linux binary for '$ARCH' (supported: x86_64, aarch64; build with 'cargo install --locked ride-cli')" ;;
        esac
        ;;
    *)
        err "unsupported OS '$OS' (use scripts/install.ps1 on Windows PowerShell)"
        ;;
esac

gh_api_get() {
    if [ -n "${GITHUB_TOKEN:-}" ]; then
        curl -fsSL \
            -H "Accept: application/vnd.github+json" \
            -H "User-Agent: ride-installer" \
            -H "Authorization: Bearer ${GITHUB_TOKEN}" \
            "$1"
    else
        curl -fsSL \
            -H "Accept: application/vnd.github+json" \
            -H "User-Agent: ride-installer" \
            "$1"
    fi
}

sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{ print tolower($1) }'
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | awk '{ print tolower($1) }'
    elif command -v openssl >/dev/null 2>&1; then
        openssl dgst -sha256 "$1" | awk '{ print tolower($NF) }'
    else
        return 1
    fi
}

if [ -n "$RIDE_VERSION" ]; then
    NORMALIZED_VER="${RIDE_VERSION#[vV]}"
    [ -n "$NORMALIZED_VER" ] || err "invalid RIDE_VERSION '$RIDE_VERSION'"
    TAG="v${NORMALIZED_VER}"
else
    RELEASES_URL="https://api.github.com/repos/${RIDE_REPO}/releases?per_page=30"
    RELEASES_JSON="$(gh_api_get "$RELEASES_URL")" || err "failed to query GitHub releases from ${RELEASES_URL}"
    RESOLVED="$(printf '%s\n' "$RELEASES_JSON" | awk -v channel="$RIDE_CHANNEL" '
        { buf = buf " " $0 }
        END {
            gsub(/\\\\/, "", buf)
            gsub(/\\"/, "", buf)
            while (match(buf, /"tag_name"[ \t\r\n]*:[ \t\r\n]*"[^"]+"/)) {
                chunk = substr(buf, RSTART, RLENGTH)
                buf = substr(buf, RSTART + RLENGTH)
                tag = chunk
                sub(/^"tag_name"[ \t\r\n]*:[ \t\r\n]*"/, "", tag)
                sub(/"$/, "", tag)

                next_pos = index(buf, "\"tag_name\"")
                seg = (next_pos > 0) ? substr(buf, 1, next_pos - 1) : buf

                draft = "true"
                if (match(seg, /"draft"[ \t\r\n]*:[ \t\r\n]*(true|false)/)) {
                    d = substr(seg, RSTART, RLENGTH)
                    draft = (d ~ /true/) ? "true" : "false"
                }
                pre = "true"
                if (match(seg, /"prerelease"[ \t\r\n]*:[ \t\r\n]*(true|false)/)) {
                    p = substr(seg, RSTART, RLENGTH)
                    pre = (p ~ /true/) ? "true" : "false"
                }

                if (tag ~ /^v[0-9]/ && draft == "false") {
                    if (first_any == "") first_any = tag
                    if (pre == "false" && first_stable == "") first_stable = tag
                }
            }
            if (channel == "beta") {
                if (first_any != "") print "beta:" first_any
            } else {
                if (first_stable != "") print "stable:" first_stable
                else if (first_any != "") print "fallback:" first_any
            }
        }
    ')"
    [ -n "$RESOLVED" ] || err "no published Ride CLI release found in ${RIDE_REPO}"
    KIND="${RESOLVED%%:*}"
    TAG="${RESOLVED#*:}"
    if [ "$KIND" = "fallback" ]; then
        say "No stable release published yet; installing latest pre-release ${TAG}."
    fi
fi

ARCHIVE="ride-${TAG}-${TARGET}.tar.gz"
BASE_URL="https://github.com/${RIDE_REPO}/releases/download/${TAG}"
ARCHIVE_URL="${BASE_URL}/${ARCHIVE}"
SUMS_URL="${BASE_URL}/SHA256SUMS.txt"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/ride-install.XXXXXX")"

say "Downloading Ride CLI ${TAG} (${TARGET})..."
curl -fsSL "$ARCHIVE_URL" -o "${WORK_DIR}/${ARCHIVE}" \
    || err "failed to download ${ARCHIVE_URL}"

if [ "$RIDE_NO_VERIFY" != "1" ]; then
    curl -fsSL "$SUMS_URL" -o "${WORK_DIR}/SHA256SUMS.txt" \
        || err "failed to download ${SUMS_URL} (set RIDE_NO_VERIFY=1 to bypass)"
    EXPECTED="$(awk -v file="$ARCHIVE" '$2 == file || $2 == "*" file { print tolower($1); exit }' "${WORK_DIR}/SHA256SUMS.txt")"
    [ -n "$EXPECTED" ] || err "checksum for ${ARCHIVE} not found in SHA256SUMS.txt"
    ACTUAL="$(sha256_file "${WORK_DIR}/${ARCHIVE}")" \
        || err "no SHA-256 tool (sha256sum, shasum, openssl) found (set RIDE_NO_VERIFY=1 to bypass)"
    if [ "$ACTUAL" != "$EXPECTED" ]; then
        err "SHA-256 mismatch for ${ARCHIVE}: expected ${EXPECTED}, got ${ACTUAL}"
    fi
    say "Verified SHA-256 checksum."
fi

tar -xzf "${WORK_DIR}/${ARCHIVE}" -C "$WORK_DIR"
[ -f "${WORK_DIR}/ride" ] || err "expected 'ride' binary inside ${ARCHIVE}"

mkdir -p "$RIDE_INSTALL_DIR"
STAGE="${RIDE_INSTALL_DIR}/.ride.tmp.$$"
cp "${WORK_DIR}/ride" "$STAGE"
chmod 755 "$STAGE"
mv -f "$STAGE" "${RIDE_INSTALL_DIR}/ride"
STAGE=""

say "Installed: ${RIDE_INSTALL_DIR}/ride"
"${RIDE_INSTALL_DIR}/ride" --version \
    || err "installed binary '${RIDE_INSTALL_DIR}/ride' failed to execute (check OS/libc compatibility or build with 'cargo install --locked ride-cli')"

case ":${PATH}:" in
    *":${RIDE_INSTALL_DIR}:"*) ;;
    *)
        say ""
        say "Add ${RIDE_INSTALL_DIR} to your PATH to run 'ride' directly:"
        say "  export PATH=\"${RIDE_INSTALL_DIR}:\$PATH\""
        ;;
esac

case "$TAG" in
    *-*) MODULE_REF="ghcr.io/sheason2019/ride-std-chat:nightly" ;;
    *) MODULE_REF="ghcr.io/sheason2019/ride-std-chat" ;;
esac

say ""
say "Next steps:"
say "  ride central                              # start local Central"
say "  ride module install ${MODULE_REF}"
say "  ride                                      # open Terminal TUI"
