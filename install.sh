#!/usr/bin/env sh
set -eu

REPO="yjrhgvbn/skillscene"
VERSION="${SKILLSCENE_VERSION:-}"
INSTALL_META_SKILL=1

usage() {
    cat <<'EOF'
SkillScene zero-compile installer (macOS / Linux)

Usage:
  curl -fsSL https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.sh | sh
  curl -fsSL https://raw.githubusercontent.com/yjrhgvbn/skillscene/main/install.sh | sh -s -- [OPTIONS]

Options:
  --version <ver>     Install a specific release tag (e.g. v0.2.1); overrides SKILLSCENE_VERSION
  --no-skill          Install only the CLI binary without deploying the bundled skillscene skill
  --no-meta-skill     Alias for --no-skill
  -h, --help          Show this help message

Environment variables:
  SKILLSCENE_VERSION  Release version/tag to install (default: latest GitHub Release)
  SKILLSCENE_HOME     Override SkillScene home directory (default: ~/.skillscene)
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --no-skill|--no-meta-skill)
            INSTALL_META_SKILL=0
            shift
            ;;
        --version)
            if [ "$#" -lt 2 ]; then
                echo "Error: --version requires a value (e.g. v0.1.0)" >&2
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

download_file() {
    url="$1"
    dest="$2"
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL --retry 3 --retry-delay 1 -o "$dest" "$url"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$dest" "$url"
    else
        echo "Error: neither 'curl' nor 'wget' is installed. Please install one and retry." >&2
        exit 1
    fi
}

resolve_latest_tag() {
    tag=""
    if command -v curl >/dev/null 2>&1; then
        api_json="$(curl -fsSL -H "Accept: application/vnd.github+json" "https://api.github.com/repos/${REPO}/releases/latest" 2>/dev/null || true)"
        tag="$(printf '%s\n' "$api_json" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
        if [ -z "$tag" ]; then
            # Fallback to redirect URL to avoid unauthenticated GitHub API rate limits
            final_url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest" 2>/dev/null || true)"
            case "$final_url" in
                */releases/tag/*)
                    tag="${final_url##*/releases/tag/}"
                    ;;
            esac
        fi
    elif command -v wget >/dev/null 2>&1; then
        api_json="$(wget -qO- "https://api.github.com/repos/${REPO}/releases/latest" 2>/dev/null || true)"
        tag="$(printf '%s\n' "$api_json" | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n 1)"
    else
        echo "Error: neither 'curl' nor 'wget' is installed." >&2
        exit 1
    fi

    if [ -z "$tag" ]; then
        echo "Error: failed to determine the latest release from https://github.com/${REPO}/releases" >&2
        echo "Hint: specify a version explicitly via SKILLSCENE_VERSION=v0.1.0" >&2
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
        shasum -a 256 "$file" | awk '{print $1}'
    elif command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$file" | awk '{print $1}'
    else
        echo "Error: neither 'shasum' nor 'sha256sum' is available for SHA-256 verification." >&2
        exit 1
    fi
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
echo "  Downloading ${ARCHIVE}..."
download_file "${BASE_URL}/${ARCHIVE}" "${TMPDIR_WORK}/${ARCHIVE}"
download_file "${BASE_URL}/checksums.txt" "${TMPDIR_WORK}/checksums.txt"

EXPECTED_SHA="$(awk -v name="$ARCHIVE" '$2 == name || $2 == ("*" name) { print $1; exit }' "${TMPDIR_WORK}/checksums.txt")"
if [ -z "$EXPECTED_SHA" ]; then
    echo "Error: checksum entry for '${ARCHIVE}' not found in checksums.txt" >&2
    exit 1
fi

ACTUAL_SHA="$(compute_sha256 "${TMPDIR_WORK}/${ARCHIVE}")"
if [ "$ACTUAL_SHA" != "$EXPECTED_SHA" ]; then
    echo "Error: SHA-256 verification failed for ${ARCHIVE}!" >&2
    echo "  Expected: ${EXPECTED_SHA}" >&2
    echo "  Actual:   ${ACTUAL_SHA}" >&2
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

INSTALL_HOME="${SKILLSCENE_HOME:-$HOME/.skillscene}"
BIN_DIR="${INSTALL_HOME}/bin"

echo ""
echo "SkillScene ${TAG} installed successfully!"
echo "  Binary: ${BIN_DIR}/skillscene"

case ":${PATH}:" in
    *":${BIN_DIR}:"*)
        echo ""
        echo "Next steps:"
        echo "  skillscene ui          # Launch the local Web UI (http://127.0.0.1:17320)"
        echo "  skillscene status      # Inspect current skills and tool budgets"
        ;;
    *)
        SHELL_NAME="$(basename "${SHELL:-sh}")"
        if [ "$SHELL_NAME" = "zsh" ]; then
            RC_FILE="~/.zshrc"
        elif [ "$SHELL_NAME" = "bash" ]; then
            RC_FILE="~/.bashrc"
        else
            RC_FILE="~/.profile"
        fi
        echo ""
        echo "Note: '${BIN_DIR}' is not yet in your PATH."
        echo "Add it to ${RC_FILE} so you can run 'skillscene' directly:"
        echo ""
        echo "  echo 'export PATH=\"\$HOME/.skillscene/bin:\$PATH\"' >> ${RC_FILE}"
        echo "  source ${RC_FILE}"
        echo ""
        echo "Or launch the local Web UI right now without waiting:"
        echo "  ${BIN_DIR}/skillscene ui"
        ;;
esac
