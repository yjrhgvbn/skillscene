#!/usr/bin/env sh
# SkillScene zero-install bootstrapper (macOS / Linux)
# Uses an already-installed `skillscene` binary immediately, or downloads the verified
# official release binary on first run so skills.sh installs work out of the box.
set -eu

REPO="yjrhgvbn/skillscene"
INSTALL_HOME="${SKILLSCENE_HOME:-$HOME/.skillscene}"
BIN_PATH="${INSTALL_HOME}/bin/skillscene"

# Fast path: use local installed binary if available
if [ -x "$BIN_PATH" ]; then
    exec "$BIN_PATH" "$@"
fi
if command -v skillscene >/dev/null 2>&1; then
    exec skillscene "$@"
fi

download_file() {
    url="$1"
    dest="$2"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --retry 3 --retry-delay 1 -o "$dest" "$url"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$dest" "$url"
    else
        echo "Error: neither 'curl' nor 'wget' is available to download SkillScene." >&2
        exit 1
    fi
}

resolve_latest_tag() {
    tag=""
    if command -v curl >/dev/null 2>&1; then
        api_json="$(curl -fsSL -H "Accept: application/vnd.github+json" "https://api.github.com/repos/${REPO}/releases/latest" 2>/dev/null || true)"
        tag="$(printf '%s\n' "$api_json" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
        if [ -z "$tag" ]; then
            final_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest" 2>/dev/null || true)"
            case "$final_url" in
                */releases/tag/*) tag="${final_url##*/releases/tag/}" ;;
            esac
        fi
    elif command -v wget >/dev/null 2>&1; then
        api_json="$(wget -qO- "https://api.github.com/repos/${REPO}/releases/latest" 2>/dev/null || true)"
        tag="$(printf '%s\n' "$api_json" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
    fi

    if [ -z "$tag" ]; then
        echo "Error: failed to resolve latest SkillScene release from https://github.com/${REPO}/releases" >&2
        exit 1
    fi
    printf '%s' "$tag"
}

detect_target() {
    os="$(uname -s)"
    arch="$(uname -m)"
    case "$os" in
        Darwin)
            case "$arch" in
                arm64|aarch64) printf 'aarch64-apple-darwin' ;;
                x86_64|amd64)  printf 'x86_64-apple-darwin' ;;
                *) echo "Error: unsupported macOS architecture '$arch'" >&2; exit 1 ;;
            esac
            ;;
        Linux)
            case "$arch" in
                x86_64|amd64)  printf 'x86_64-unknown-linux-gnu' ;;
                aarch64|arm64) printf 'aarch64-unknown-linux-gnu' ;;
                *) echo "Error: unsupported Linux architecture '$arch'" >&2; exit 1 ;;
            esac
            ;;
        *)
            echo "Error: unsupported OS '$os'. On Windows, use scripts/run.ps1." >&2
            exit 1
            ;;
    esac
}

compute_sha256() {
    file="$1"
    if command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$file" | awk '{print $1}'
    elif command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$file" | awk '{print $1}'
    else
        echo "Error: neither 'shasum' nor 'sha256sum' is available for SHA-256 verification." >&2
        exit 1
    fi
}

VERSION="${SKILLSCENE_VERSION:-}"
if [ -n "$VERSION" ]; then
    case "$VERSION" in
        v*) TAG="$VERSION" ;;
        *)  TAG="v$VERSION" ;;
    esac
else
    TAG="$(resolve_latest_tag)"
fi

TARGET="$(detect_target)"
ARCHIVE="skillscene-${TAG}-${TARGET}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"

TMPDIR_WORK="$(mktemp -d)"
cleanup() {
    rm -rf "$TMPDIR_WORK"
}
trap cleanup EXIT INT TERM

echo "First run: bootstrapping SkillScene ${TAG} (${TARGET}) to ${BIN_PATH}..." >&2
download_file "${BASE_URL}/${ARCHIVE}" "${TMPDIR_WORK}/${ARCHIVE}"
download_file "${BASE_URL}/checksums.txt" "${TMPDIR_WORK}/checksums.txt"

EXPECTED_SHA="$(awk -v name="$ARCHIVE" '$2 == name || $2 == ("*" name) { print $1; exit }' "${TMPDIR_WORK}/checksums.txt")"
if [ -z "$EXPECTED_SHA" ]; then
    echo "Error: checksum entry for '${ARCHIVE}' not found in checksums.txt." >&2
    exit 1
fi

ACTUAL_SHA="$(compute_sha256 "${TMPDIR_WORK}/${ARCHIVE}")"
if [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
    echo "Error: SHA-256 verification failed for ${ARCHIVE}!" >&2
    exit 1
fi

mkdir -p "${TMPDIR_WORK}/extract"
tar -xzf "${TMPDIR_WORK}/${ARCHIVE}" -C "${TMPDIR_WORK}/extract"

EXTRACTED_BIN="${TMPDIR_WORK}/extract/skillscene"
if [ ! -f "$EXTRACTED_BIN" ]; then
    echo "Error: archive did not contain 'skillscene' binary." >&2
    exit 1
fi
chmod +x "$EXTRACTED_BIN"

# Install binary into ~/.skillscene/bin/skillscene (skip re-deploying skill since skills.sh already installed it)
if ! "$EXTRACTED_BIN" init --no-skill --no-sync >/dev/null 2>&1; then
    "$EXTRACTED_BIN" bridge install >/dev/null
fi

exec "$BIN_PATH" "$@"
