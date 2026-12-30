#!/usr/bin/env sh
# SkillScene zero-install bootstrapper (macOS / Linux)
# Uses an already-installed `skillscene` binary immediately, or downloads the verified
# official release binary on first run (with automatic retry & GitHub mirror fallback)
# so skills.sh installs work out of the box.
set -eu

REPO="yjrhgvbn/skillscene"
INSTALL_HOME="${SKILLSCENE_HOME:-$HOME/.skillscene}"
BIN_PATH="${INSTALL_HOME}/bin/skillscene"
USER_MIRROR="${SKILLSCENE_GITHUB_MIRROR:-}"
DISABLE_MIRROR=0
DEFAULT_FALLBACK_MIRRORS="https://gh-proxy.com/,https://ghfast.top/,https://ghproxy.net/"

# Fast path: use local installed binary if available
if [ -x "$BIN_PATH" ]; then
    exec "$BIN_PATH" "$@"
fi
if command -v skillscene >/dev/null 2>&1; then
    exec skillscene "$@"
fi

case "$USER_MIRROR" in
    off|OFF|none|NONE|direct|DIRECT)
        DISABLE_MIRROR=1
        USER_MIRROR=""
        ;;
esac

normalize_mirror_list() {
    raw="$1"
    out=""
    old_ifs="$IFS"
    IFS=","
    for item in $raw; do
        trimmed="$(printf '%s' "$item" | sed 's/^[[:space:]]*//;s/[[:space:]]*$//')"
        [ -n "$trimmed" ] || continue
        case "$trimmed" in
            https://*|http://*)
                clean="${trimmed%/}/"
                case " $out " in
                    *" $clean "*) ;;
                    *) out="${out:+$out }$clean" ;;
                esac
                ;;
        esac
    done
    IFS="$old_ifs"
    printf '%s' "$out"
}

USER_MIRROR_LIST=""
if [ -n "$USER_MIRROR" ] && [ "$DISABLE_MIRROR" -eq 0 ]; then
    USER_MIRROR_LIST="$(normalize_mirror_list "$USER_MIRROR")"
fi

if [ "$DISABLE_MIRROR" -eq 1 ]; then
    MIRROR_CANDIDATES="DIRECT"
elif [ -n "$USER_MIRROR_LIST" ]; then
    MIRROR_CANDIDATES="${USER_MIRROR_LIST} DIRECT"
else
    FALLBACK_LIST="$(normalize_mirror_list "$DEFAULT_FALLBACK_MIRRORS")"
    MIRROR_CANDIDATES="DIRECT${FALLBACK_LIST:+ $FALLBACK_LIST}"
fi

apply_prefix() {
    if [ "$1" = "DIRECT" ]; then
        printf '%s' "$2"
    else
        printf '%s%s' "$1" "$2"
    fi
}

is_valid_tag() {
    case "$1" in
        v[0-9]*)
            case "$1" in
                */*|*" "*|*"	"*|*"?"*|*"#"*|*"<"*) return 1 ;;
                *) return 0 ;;
            esac
            ;;
        *) return 1 ;;
    esac
}

is_valid_sha256() {
    [ "${#1}" -eq 64 ] || return 1
    case "$1" in
        *[!0-9a-fA-F]*) return 1 ;;
        *) return 0 ;;
    esac
}

download_file() {
    url="$1"
    dest="$2"
    max_time="${3:-90}"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --connect-timeout 8 --max-time "$max_time" --retry 2 --retry-delay 1 -o "$dest" "$url" 2>/dev/null
    elif command -v wget >/dev/null 2>&1; then
        wget -q --tries=2 --timeout="$max_time" -O "$dest" "$url" 2>/dev/null
    else
        echo "Error: neither 'curl' nor 'wget' is available to download SkillScene." >&2
        exit 1
    fi
}

extract_tag_from_redirect() {
    url="$1"
    final_url=""
    if command -v curl >/dev/null 2>&1; then
        final_url="$(curl -fsSL --connect-timeout 8 --max-time 15 --retry 1 -o /dev/null -w '%{url_effective}' "$url" 2>/dev/null || true)"
        if [ -z "$final_url" ]; then
            final_url="$(curl -fsSI --connect-timeout 8 --max-time 15 "$url" 2>/dev/null | awk 'tolower($1)=="location:" { print $2; exit }' | tr -d '\r' || true)"
        fi
    elif command -v wget >/dev/null 2>&1; then
        final_url="$(wget --spider --tries=2 --timeout=15 -S "$url" 2>&1 | awk 'tolower($1)=="location:" { print $2 }' | tail -n 1 | tr -d '\r' || true)"
    fi
    case "$final_url" in
        */releases/tag/*)
            candidate="${final_url##*/releases/tag/}"
            candidate="${candidate%%\?*}"
            candidate="${candidate%%#*}"
            if is_valid_tag "$candidate"; then
                printf '%s' "$candidate"
                return 0
            fi
            ;;
    esac
    return 1
}

resolve_latest_tag() {
    for cand in $MIRROR_CANDIDATES; do
        tag=""
        if [ "$cand" = "DIRECT" ]; then
            if command -v curl >/dev/null 2>&1; then
                api_json="$(curl -fsSL --connect-timeout 8 --max-time 15 --retry 1 -H "Accept: application/vnd.github+json" "https://api.github.com/repos/${REPO}/releases/latest" 2>/dev/null || true)"
                tag="$(printf '%s\n' "$api_json" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
            elif command -v wget >/dev/null 2>&1; then
                api_json="$(wget -qO- --tries=2 --timeout=15 "https://api.github.com/repos/${REPO}/releases/latest" 2>/dev/null || true)"
                tag="$(printf '%s\n' "$api_json" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
            fi
            if is_valid_tag "$tag"; then
                printf '%s' "$tag"
                return 0
            fi
            tag="$(extract_tag_from_redirect "https://github.com/${REPO}/releases/latest" || true)"
            if is_valid_tag "$tag"; then
                printf '%s' "$tag"
                return 0
            fi
        else
            latest_url="$(apply_prefix "$cand" "https://github.com/${REPO}/releases/latest")"
            tag="$(extract_tag_from_redirect "$latest_url" || true)"
            if is_valid_tag "$tag"; then
                printf '%s' "$tag"
                return 0
            fi
        fi
    done

    echo "Error: failed to resolve latest SkillScene release from https://github.com/${REPO}/releases" >&2
    echo "Hint: set SKILLSCENE_GITHUB_MIRROR=https://gh-proxy.com/ and retry." >&2
    exit 1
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
        shasum -a 256 "$file" | awk '{print tolower($1)}'
    elif command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$file" | awk '{print tolower($1)}'
    else
        echo "Error: neither 'shasum' nor 'sha256sum' is available for SHA-256 verification." >&2
        exit 1
    fi
}

parse_expected_sha() {
    file="$1"
    name="$2"
    awk -v target="$name" '$2 == target || $2 == ("*" target) { print tolower($1); exit }' "$file" 2>/dev/null || true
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

DIRECT_EXPECTED_SHA=""
if [ -z "$USER_MIRROR_LIST" ]; then
    if download_file "${BASE_URL}/checksums.txt" "${TMPDIR_WORK}/checksums-direct.txt" 15; then
        cand_sha="$(parse_expected_sha "${TMPDIR_WORK}/checksums-direct.txt" "$ARCHIVE")"
        if is_valid_sha256 "$cand_sha"; then
            DIRECT_EXPECTED_SHA="$cand_sha"
        fi
    fi
fi

DOWNLOAD_OK=0
for cand in $MIRROR_CANDIDATES; do
    archive_url="$(apply_prefix "$cand" "${BASE_URL}/${ARCHIVE}")"
    checksums_url="$(apply_prefix "$cand" "${BASE_URL}/checksums.txt")"
    if [ "$cand" != "DIRECT" ]; then
        echo "  Trying mirror ${cand}..." >&2
    fi

    rm -f "${TMPDIR_WORK}/${ARCHIVE}" "${TMPDIR_WORK}/checksums.txt"
    if ! download_file "$archive_url" "${TMPDIR_WORK}/${ARCHIVE}" 90; then
        continue
    fi

    EXPECTED_SHA="$DIRECT_EXPECTED_SHA"
    if [ -z "$EXPECTED_SHA" ]; then
        if ! download_file "$checksums_url" "${TMPDIR_WORK}/checksums.txt" 20; then
            continue
        fi
        EXPECTED_SHA="$(parse_expected_sha "${TMPDIR_WORK}/checksums.txt" "$ARCHIVE")"
        if ! is_valid_sha256 "$EXPECTED_SHA"; then
            continue
        fi
    fi

    ACTUAL_SHA="$(compute_sha256 "${TMPDIR_WORK}/${ARCHIVE}")"
    if [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
        echo "  SHA-256 verification failed from ${cand}, trying next source..." >&2
        continue
    fi

    DOWNLOAD_OK=1
    break
done

if [ "$DOWNLOAD_OK" -ne 1 ]; then
    echo "Error: failed to download and verify ${ARCHIVE} from all candidate sources." >&2
    echo "Hint: set SKILLSCENE_GITHUB_MIRROR=https://gh-proxy.com/ or install manually from https://github.com/${REPO}/releases/tag/${TAG}" >&2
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
