#!/usr/bin/env sh
set -eu

REPO="yjrhgvbn/skillscene"
VERSION="${SKILLSCENE_VERSION:-}"
INSTALL_META_SKILL=1
MODIFY_PATH=1
USER_MIRROR="${SKILLSCENE_GITHUB_MIRROR:-}"
DISABLE_MIRROR=0
DEFAULT_FALLBACK_MIRRORS="https://gh-proxy.com/,https://ghfast.top/,https://ghproxy.net/"

case "${SKILLSCENE_NO_MODIFY_PATH:-}" in
    1|true|TRUE|yes|YES) MODIFY_PATH=0 ;;
esac

usage() {
    cat <<'EOF'
SkillScene zero-compile installer (macOS / Linux)

Usage:
  curl -fsSL https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.sh | sh
  curl -fsSL https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.sh | sh -s -- [OPTIONS]

Options:
  --version <ver>     Install a specific release tag (e.g. v0.4.0); overrides SKILLSCENE_VERSION
  --mirror <url>      GitHub download acceleration mirror prefix(es), comma-separated (e.g. https://gh-proxy.com/)
  --no-mirror         Disable automatic mirror fallback (strictly connect to GitHub directly)
  --no-skill          Install only the CLI binary without deploying the bundled skillscene skill
  --no-meta-skill     Alias for --no-skill
  --no-modify-path    Do not automatically add ~/.skillscene/bin to your shell profile (RC file)
  -h, --help          Show this help message

Environment variables:
  SKILLSCENE_VERSION         Release version/tag to install (default: latest GitHub Release)
  SKILLSCENE_HOME            Override SkillScene home directory (default: ~/.skillscene)
  SKILLSCENE_GITHUB_MIRROR   Comma-separated GitHub mirror prefix(es), or 'off' to force direct GitHub
  SKILLSCENE_NO_MODIFY_PATH  Set to 1 to skip automatic shell profile PATH configuration
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --no-skill|--no-meta-skill)
            INSTALL_META_SKILL=0
            shift
            ;;
        --no-modify-path)
            MODIFY_PATH=0
            shift
            ;;
        --no-mirror)
            DISABLE_MIRROR=1
            USER_MIRROR=""
            shift
            ;;
        --mirror)
            if [ "$#" -lt 2 ]; then
                echo "Error: --mirror requires a URL prefix (e.g. https://gh-proxy.com/)" >&2
                exit 1
            fi
            USER_MIRROR="$2"
            DISABLE_MIRROR=0
            shift 2
            ;;
        --version)
            if [ "$#" -lt 2 ]; then
                echo "Error: --version requires a value (e.g. v0.4.0)" >&2
                exit 1
            fi
            VERSION="$2"
            shift 2
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "Error: unknown option '$1'" >&2
            usage >&2
            exit 1
            ;;
    esac
done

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
            *)
                echo "Warning: ignoring invalid mirror prefix '$trimmed' (must start with http:// or https://)" >&2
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
        echo "Error: neither 'curl' nor 'wget' is installed. Please install one and retry." >&2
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
            else
                echo "Error: neither 'curl' nor 'wget' is installed." >&2
                exit 1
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

    echo "Error: failed to determine the latest release from https://github.com/${REPO}/releases" >&2
    echo "Hint: retry with a mirror (e.g. SKILLSCENE_GITHUB_MIRROR=https://gh-proxy.com/) or pin --version v0.4.0" >&2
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
                *)
                    echo "Error: unsupported macOS architecture '$arch'" >&2
                    exit 1
                    ;;
            esac
            ;;
        Linux)
            case "$arch" in
                x86_64|amd64)  printf 'x86_64-unknown-linux-gnu' ;;
                aarch64|arm64) printf 'aarch64-unknown-linux-gnu' ;;
                *)
                    echo "Error: unsupported Linux architecture '$arch'" >&2
                    exit 1
                    ;;
            esac
            ;;
        *)
            echo "Error: unsupported OS '$os'. On Windows, use install.ps1 instead." >&2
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

TARGET="$(detect_target)"
if [ -n "$VERSION" ]; then
    case "$VERSION" in
        v*) TAG="$VERSION" ;;
        *)  TAG="v$VERSION" ;;
    esac
else
    TAG="$(resolve_latest_tag)"
fi

ARCHIVE="skillscene-${TAG}-${TARGET}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"

TMPDIR_WORK="$(mktemp -d)"
cleanup() {
    rm -rf "$TMPDIR_WORK"
}
trap cleanup EXIT INT TERM

echo "Installing SkillScene ${TAG} (${TARGET})..."

# Prefer fetching tiny checksums.txt directly from GitHub when direct is enabled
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
USED_CANDIDATE=""
ACTUAL_SHA=""

for cand in $MIRROR_CANDIDATES; do
    archive_url="$(apply_prefix "$cand" "${BASE_URL}/${ARCHIVE}")"
    checksums_url="$(apply_prefix "$cand" "${BASE_URL}/checksums.txt")"
    if [ "$cand" = "DIRECT" ]; then
        echo "  Downloading ${ARCHIVE}..."
    else
        echo "  Downloading ${ARCHIVE} via mirror ${cand}..."
    fi

    rm -f "${TMPDIR_WORK}/${ARCHIVE}" "${TMPDIR_WORK}/checksums.txt"
    if ! download_file "$archive_url" "${TMPDIR_WORK}/${ARCHIVE}" 90; then
        echo "  Download failed from ${cand}, trying next source..." >&2
        continue
    fi

    EXPECTED_SHA="$DIRECT_EXPECTED_SHA"
    if [ -z "$EXPECTED_SHA" ]; then
        if ! download_file "$checksums_url" "${TMPDIR_WORK}/checksums.txt" 20; then
            echo "  Failed to fetch checksums.txt from ${cand}, trying next source..." >&2
            continue
        fi
        EXPECTED_SHA="$(parse_expected_sha "${TMPDIR_WORK}/checksums.txt" "$ARCHIVE")"
        if ! is_valid_sha256 "$EXPECTED_SHA"; then
            echo "  Invalid checksums.txt response from ${cand}, trying next source..." >&2
            continue
        fi
    fi

    ACTUAL_SHA="$(compute_sha256 "${TMPDIR_WORK}/${ARCHIVE}")"
    if [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
        echo "  SHA-256 verification failed from ${cand} (expected ${EXPECTED_SHA}, got ${ACTUAL_SHA}), trying next source..." >&2
        continue
    fi

    DOWNLOAD_OK=1
    USED_CANDIDATE="$cand"
    break
done

if [ "$DOWNLOAD_OK" -ne 1 ]; then
    echo "Error: failed to download and verify ${ARCHIVE} from all candidate sources." >&2
    echo "Hint: specify a custom mirror via '--mirror https://gh-proxy.com/' or download manually from:" >&2
    echo "  https://github.com/${REPO}/releases/tag/${TAG}" >&2
    exit 1
fi

echo "  SHA-256 verified (${ACTUAL_SHA})."

mkdir -p "${TMPDIR_WORK}/extract"
tar -xzf "${TMPDIR_WORK}/${ARCHIVE}" -C "${TMPDIR_WORK}/extract"

BIN_PATH="${TMPDIR_WORK}/extract/skillscene"
if [ ! -f "$BIN_PATH" ]; then
    echo "Error: archive did not contain expected 'skillscene' binary." >&2
    exit 1
fi
chmod +x "$BIN_PATH"

if [ "$INSTALL_META_SKILL" -eq 1 ]; then
    echo "  Initializing SkillScene (auto-detecting AI tools & deploying skillscene skill)..."
    "$BIN_PATH" init
else
    echo "  Installing SkillScene CLI binary (--no-skill)..."
    "$BIN_PATH" init --no-skill --no-sync
fi

# Persist explicitly requested mirror into SkillScene settings so future installs/upgrades benefit too
if [ -n "$USER_MIRROR_LIST" ]; then
    PERSIST_MIRROR="$(printf '%s' "$USER_MIRROR_LIST" | tr ' ' ',')"
    if "$BIN_PATH" settings --github-mirror "$PERSIST_MIRROR" >/dev/null 2>&1; then
        echo "  Saved GitHub mirror to SkillScene settings (${PERSIST_MIRROR})."
    fi
fi

INSTALL_HOME="${SKILLSCENE_HOME:-$HOME/.skillscene}"
BIN_DIR="${INSTALL_HOME}/bin"

display_path() {
    case "$1" in
        "$HOME"/*) printf '~/%s' "${1#"$HOME"/}" ;;
        *) printf '%s' "$1" ;;
    esac
}

resolve_rc_file() {
    shell_name="$(basename "${SHELL:-sh}")"
    case "$shell_name" in
        zsh)
            printf '%s' "${ZDOTDIR:-$HOME}/.zshrc"
            ;;
        bash)
            if [ "$(uname -s)" = "Darwin" ] && { [ -f "$HOME/.bash_profile" ] || [ ! -f "$HOME/.bashrc" ]; }; then
                printf '%s' "$HOME/.bash_profile"
            else
                printf '%s' "$HOME/.bashrc"
            fi
            ;;
        fish)
            printf '%s' "${XDG_CONFIG_HOME:-$HOME/.config}/fish/config.fish"
            ;;
        *)
            printf '%s' "$HOME/.profile"
            ;;
    esac
}

echo ""
echo "SkillScene ${TAG} installed successfully!"
echo "  Binary: ${BIN_DIR}/skillscene"
if [ -z "$USER_MIRROR_LIST" ] && [ -n "$USED_CANDIDATE" ] && [ "$USED_CANDIDATE" != "DIRECT" ]; then
    echo "  Tip: Direct GitHub was unavailable; downloaded via fallback mirror ${USED_CANDIDATE}."
    echo "       To also accelerate future skill downloads & upgrades, run:"
    echo "       ${BIN_DIR}/skillscene settings --github-mirror ${USED_CANDIDATE}"
fi

case ":${PATH}:" in
    *":${BIN_DIR}:"*)
        echo ""
        echo "Next steps:"
        echo "  skillscene ui          # Launch the local Web UI (http://127.0.0.1:17320)"
        echo "  skillscene status      # Inspect current skills and tool budgets"
        ;;
    *)
        SHELL_NAME="$(basename "${SHELL:-sh}")"
        RC_FILE="$(resolve_rc_file)"
        RC_DISPLAY="$(display_path "$RC_FILE")"
        if [ "$INSTALL_HOME" = "$HOME/.skillscene" ]; then
            PATH_EXPR="\$HOME/.skillscene/bin"
        else
            PATH_EXPR="${BIN_DIR}"
        fi
        if [ "$SHELL_NAME" = "fish" ]; then
            PATH_LINE="fish_add_path \"${PATH_EXPR}\""
        else
            PATH_LINE="export PATH=\"${PATH_EXPR}:\$PATH\""
        fi

        PATH_CONFIGURED=0
        PATH_ALREADY_IN_RC=0
        if [ -f "$RC_FILE" ] && { grep -Fq "$BIN_DIR" "$RC_FILE" 2>/dev/null || grep -Fq "$PATH_EXPR" "$RC_FILE" 2>/dev/null; }; then
            PATH_CONFIGURED=1
            PATH_ALREADY_IN_RC=1
        elif [ "$MODIFY_PATH" -eq 1 ]; then
            RC_DIR="$(dirname "$RC_FILE")"
            if mkdir -p "$RC_DIR" 2>/dev/null && printf '\n# SkillScene\n%s\n' "$PATH_LINE" >> "$RC_FILE" 2>/dev/null; then
                PATH_CONFIGURED=1
            fi
        fi

        if [ "$PATH_CONFIGURED" -eq 1 ]; then
            echo ""
            if [ "$PATH_ALREADY_IN_RC" -eq 1 ]; then
                echo "PATH entry already exists in ${RC_DISPLAY}."
            else
                echo "Added '${BIN_DIR}' to PATH in ${RC_DISPLAY}."
            fi
            echo "Restart your terminal or run the following command to use 'skillscene' immediately:"
            echo ""
            echo "  source ${RC_DISPLAY}"
            echo ""
            echo "Or launch the local Web UI right now:"
            echo "  ${BIN_DIR}/skillscene ui"
        else
            echo ""
            echo "Note: '${BIN_DIR}' is not yet in your PATH."
            echo "Add it to ${RC_DISPLAY} so you can run 'skillscene' directly:"
            echo ""
            echo "  echo '${PATH_LINE}' >> ${RC_DISPLAY}"
            echo "  source ${RC_DISPLAY}"
            echo ""
            echo "Or launch the local Web UI right now without waiting:"
            echo "  ${BIN_DIR}/skillscene ui"
        fi
        ;;
esac
