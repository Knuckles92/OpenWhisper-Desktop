#!/usr/bin/env bash
# Build the OpenWhisper Debian/Ubuntu (.deb) package and optional portable tarball.
#
# Installs the compiled Rust/Tauri binaries under /usr/lib/openwhisper/ with
# /usr/bin/openwhisper, /usr/bin/ow and /usr/bin/openwhisper-cli symlinks, XDG desktop entry,
# hicolor icons, and third-party notices.
set -Eeuo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/../.." && pwd)"

VERSION=""
EDITION=full
TARGET_DIR="$REPO_ROOT/target/release"
OUTPUT_DIR="$REPO_ROOT/out/linux"
NOTICES_PATH=""
ARCH=""
BUILD_TARBALL=0
RENDER_PKGBUILD=0
BUILD_ARCH=0

usage() {
    cat <<'EOF'
Usage: ./packaging/linux/build-deb.sh [options]

  --edition <full|client>  Build the full or paired-client edition (default: full)
  --version <X.Y.Z>        Product version (default: [workspace.package] in Cargo.toml)
  --target-dir <dir>       Directory holding built openwhisper & openwhisper-cli binaries
                           (default: target/release)
  --output-dir <dir>       Output directory for packages (default: out/linux)
  --notices <path>         Path to THIRD-PARTY-NOTICES.txt (optional)
  --arch <dpkg-arch>       Debian architecture override (default: dpkg --print-architecture)
  --tarball                Also emit OpenWhisper-<ver>-linux-<arch>.tar.gz
  --render-pkgbuild        Also render PKGBUILD next to the tarball in --output-dir
  --arch-package           Also emit a pacman .pkg.tar.zst with matching metadata
  -h, --help               Show this help text
EOF
}

fail() {
    echo "error: $*" >&2
    exit 1
}

step() {
    printf '\n==> %s\n' "$*"
}

while (($#)); do
    case "$1" in
        --edition) shift; (($#)) || fail "Missing value for --edition"; EDITION="$1" ;;
        --edition=*) EDITION="${1#*=}" ;;
        --version)
            shift
            (($#)) || fail "Missing value for --version"
            VERSION="$1"
            ;;
        --version=*)
            VERSION="${1#*=}"
            ;;
        --target-dir)
            shift
            (($#)) || fail "Missing value for --target-dir"
            TARGET_DIR="$1"
            ;;
        --target-dir=*)
            TARGET_DIR="${1#*=}"
            ;;
        --output-dir)
            shift
            (($#)) || fail "Missing value for --output-dir"
            OUTPUT_DIR="$1"
            ;;
        --output-dir=*)
            OUTPUT_DIR="${1#*=}"
            ;;
        --notices)
            shift
            (($#)) || fail "Missing value for --notices"
            NOTICES_PATH="$1"
            ;;
        --notices=*)
            NOTICES_PATH="${1#*=}"
            ;;
        --arch)
            shift
            (($#)) || fail "Missing value for --arch"
            ARCH="$1"
            ;;
        --arch=*)
            ARCH="${1#*=}"
            ;;
        --tarball)
            BUILD_TARBALL=1
            ;;
        --render-pkgbuild)
            BUILD_TARBALL=1
            RENDER_PKGBUILD=1
            ;;
        --arch-package)
            BUILD_TARBALL=1
            RENDER_PKGBUILD=1
            BUILD_ARCH=1
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            fail "Unknown argument: $1"
            ;;
    esac
    shift
done

source "$SCRIPT_DIR/../unix-edition.sh"
set_edition "$EDITION"

read_workspace_version() {
    awk '
        /^\[workspace\.package\]/ { in_section=1; next }
        /^\[/ { in_section=0 }
        in_section && /^version[[:space:]]*=[[:space:]]*"/ {
            gsub(/^version[[:space:]]*=[[:space:]]*"/, "")
            gsub(/".*$/, "")
            print
            exit
        }
    ' "$REPO_ROOT/Cargo.toml"
}

if [[ -z "$VERSION" ]]; then
    VERSION="$(read_workspace_version)"
fi
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || \
    fail "Invalid version '$VERSION'"

if [[ -z "$ARCH" ]]; then
    if command -v dpkg >/dev/null 2>&1; then
        ARCH="$(dpkg --print-architecture)"
    else
        case "$(uname -m)" in
            x86_64) ARCH="amd64" ;;
            aarch64|arm64) ARCH="arm64" ;;
            *) fail "Could not determine Debian architecture; pass --arch" ;;
        esac
    fi
fi

[[ "$ARCH" =~ ^[a-z0-9][a-z0-9-]*$ ]] || fail "Invalid architecture"
if (( BUILD_ARCH )); then
    [[ "$ARCH" == amd64 || "$ARCH" == arm64 ]] || fail "Unsupported pacman architecture"
    for cmd in bsdtar gzip zstd; do
        command -v "$cmd" >/dev/null 2>&1 || fail "Required command not found: $cmd"
    done
fi
for cmd in dpkg-deb find install sha256sum tar; do
    command -v "$cmd" >/dev/null 2>&1 || fail "Required command not found: $cmd"
done

APP_BIN="$TARGET_DIR/openwhisper"
CLI_BIN="$TARGET_DIR/openwhisper-cli"
[[ -f "$APP_BIN" ]] || fail "Desktop binary not found: $APP_BIN"
[[ -f "$CLI_BIN" ]] || fail "CLI binary not found: $CLI_BIN"

SOURCE_DATE_EPOCH="${SOURCE_DATE_EPOCH:-$(git -C "$REPO_ROOT" log -1 --format=%ct 2>/dev/null || date +%s)}"
[[ "$SOURCE_DATE_EPOCH" =~ ^[0-9]+$ ]] || fail "SOURCE_DATE_EPOCH must be an integer"
export SOURCE_DATE_EPOCH

WORKDIR="$(mktemp -d "${TMPDIR:-/tmp}/openwhisper-deb.XXXXXX")"
trap 'rm -rf -- "$WORKDIR"' EXIT

DEB_ROOT="$WORKDIR/deb-root"
mkdir -p \
    "$DEB_ROOT/DEBIAN" \
    "$DEB_ROOT/usr/bin" \
    "$DEB_ROOT/usr/lib/openwhisper" \
    "$DEB_ROOT/usr/share/applications" \
    "$DEB_ROOT/usr/share/doc/openwhisper" \
    "$DEB_ROOT/usr/share/icons/hicolor/32x32/apps" \
    "$DEB_ROOT/usr/share/icons/hicolor/128x128/apps" \
    "$DEB_ROOT/usr/share/icons/hicolor/256x256/apps" \
    "$OUTPUT_DIR"

step "Staging OpenWhisper $VERSION for Linux ($ARCH)"
write_edition "$DEB_ROOT/usr/lib/openwhisper"
install -m 0755 "$APP_BIN" "$DEB_ROOT/usr/lib/openwhisper/openwhisper"
install -m 0755 "$CLI_BIN" "$DEB_ROOT/usr/lib/openwhisper/openwhisper-cli"
if [[ -f "$TARGET_DIR/openwhisper-updater" ]]; then
    install -m 0755 "$TARGET_DIR/openwhisper-updater" "$DEB_ROOT/usr/lib/openwhisper/openwhisper-updater"
fi

# Write .openwhisper-update.json matching `ow_platform::updater::UpdateManifest`
# so `openwhisper-cli --self-test --installed` verifies installed Linux layouts.
write_linux_manifest() {
    local lib_dir="$1"
    local manifest_path="$lib_dir/.openwhisper-update.json"
    local entries=()
    local fname fpath fsize fsha
    while IFS= read -r -d '' fpath; do
        fname="$(basename -- "$fpath")"
        [[ "$fname" == ".openwhisper-update.json" ]] && continue
        fsize="$(wc -c < "$fpath" | tr -d '[:space:]')"
        fsha="$(sha256sum "$fpath" | awk '{print $1}')"
        entries+=("    \"${fname}\": { \"size\": ${fsize}, \"sha256\": \"${fsha}\" }")
    done < <(find "$lib_dir" -maxdepth 1 -type f -print0 | LC_ALL=C sort -z)

    {
        printf '{\n'
        printf '  "schema_version": 1,\n'
        printf '  "product": "OpenWhisper",\n'
        printf '  "app_id": "{8F4E2D1A-5B3C-4E7A-9C1D-2E3F4A5B6C7D}",\n'
        printf '  "version": "%s",\n' "$VERSION"
        printf '  "minimum_updater_version": "0.1.0",\n'
        printf '  "architecture": "linux-%s",\n' "$ARCH"
        printf '  "files": {\n'
        local idx last=$(( ${#entries[@]} - 1 ))
        for idx in "${!entries[@]}"; do
            if (( idx < last )); then
                printf '%s,\n' "${entries[$idx]}"
            else
                printf '%s\n' "${entries[$idx]}"
            fi
        done
        printf '  }\n'
        printf '}\n'
    } > "$manifest_path"
    chmod 0644 "$manifest_path"
}
write_linux_manifest "$DEB_ROOT/usr/lib/openwhisper"

# Symlinks in /usr/bin so both desktop launcher and headless CLI are on PATH.
ln -s ../lib/openwhisper/openwhisper "$DEB_ROOT/usr/bin/openwhisper"
ln -s openwhisper "$DEB_ROOT/usr/bin/ow"
ln -s ../lib/openwhisper/openwhisper-cli "$DEB_ROOT/usr/bin/openwhisper-cli"

DESKTOP_FILE="$SCRIPT_DIR/openwhisper.desktop"
grep -Fxq 'Exec=openwhisper %u' "$DESKTOP_FILE" || fail "Launcher cannot open invitation URLs"
grep -Eq '^MimeType=.*x-scheme-handler/openwhisper;' "$DESKTOP_FILE" || fail "Missing openwhisper URL scheme"
if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "$DESKTOP_FILE"
fi
install -m 0644 "$DESKTOP_FILE" "$DEB_ROOT/usr/share/applications/openwhisper.desktop"
install -Dm644 "$SCRIPT_DIR/openwhisper-invite.xml" "$DEB_ROOT/usr/share/mime/packages/openwhisper-invite.xml"

ICONS_DIR="$REPO_ROOT/src-tauri/icons"
[[ -f "$ICONS_DIR/32x32.png" ]] && \
    install -m 0644 "$ICONS_DIR/32x32.png" "$DEB_ROOT/usr/share/icons/hicolor/32x32/apps/openwhisper.png"
[[ -f "$ICONS_DIR/128x128.png" ]] && \
    install -m 0644 "$ICONS_DIR/128x128.png" "$DEB_ROOT/usr/share/icons/hicolor/128x128/apps/openwhisper.png"
if [[ -f "$ICONS_DIR/128x128@2x.png" ]]; then
    install -m 0644 "$ICONS_DIR/128x128@2x.png" "$DEB_ROOT/usr/share/icons/hicolor/256x256/apps/openwhisper.png"
elif [[ -f "$ICONS_DIR/icon.png" ]]; then
    install -m 0644 "$ICONS_DIR/icon.png" "$DEB_ROOT/usr/share/icons/hicolor/256x256/apps/openwhisper.png"
fi

if [[ -f "$REPO_ROOT/README.md" ]]; then
    install -m 0644 "$REPO_ROOT/README.md" "$DEB_ROOT/usr/share/doc/openwhisper/README.md"
fi
if [[ -n "$NOTICES_PATH" ]]; then
    [[ -f "$NOTICES_PATH" ]] || fail "Notices file not found: $NOTICES_PATH"
    install -m 0644 "$NOTICES_PATH" "$DEB_ROOT/usr/share/doc/openwhisper/THIRD-PARTY-NOTICES.txt"
fi

# Verify no broken symlinks exist inside the staged tree.
BROKEN_LINKS="$(find -L "$DEB_ROOT" -type l -print)"
[[ -z "$BROKEN_LINKS" ]] || fail "Staged package contains broken symlinks: $BROKEN_LINKS"

INSTALLED_SIZE="$(du -sk "$DEB_ROOT/usr" | cut -f1)"
DEB_VERSION="${VERSION//-/\~}"
PROVIDES=""
APP_DESCRIPTION="Private, local-first speech-to-text desktop application"
if [[ "$EDITION" == client ]]; then
    PROVIDES=$'Provides: openwhisper\n'
    APP_DESCRIPTION="Speech-to-text desktop client for paired OpenWhisper engines"
    sed -i -e 's/^Name=OpenWhisper$/Name=OpenWhisper Client/' \
        -e "s/^Comment=.*/Comment=$APP_DESCRIPTION/" "$DEB_ROOT/usr/share/applications/openwhisper.desktop"
fi
verify_edition "$DEB_ROOT/usr" "$DEB_ROOT/usr/lib/openwhisper/edition.json"

cat >"$DEB_ROOT/DEBIAN/control" <<EOF
Package: $PKG_NAME
Conflicts: $CONFLICT_PKG
Replaces: $CONFLICT_PKG
${PROVIDES}Version: ${DEB_VERSION}
Section: sound
Priority: optional
Architecture: ${ARCH}
Maintainer: Fiori Labs <support@fiorilabs.tech>
Homepage: https://openwhisper.app
Depends: libc6 (>= 2.31), libgtk-3-0, libwebkit2gtk-4.1-0 | libwebkit2gtk-4.0-37, libayatana-appindicator3-1 | libappindicator3-1, libasound2 | libasound2t64, libssl3 | libssl1.1
Recommends: gnome-keyring, pulseaudio-utils, wl-clipboard, xclip, wtype | xdotool, grim | scrot, libsecret-tools, x11-utils, ffmpeg
Installed-Size: ${INSTALLED_SIZE}
Description: $APP_DESCRIPTION
 OpenWhisper includes audio capture, global hotkeys, auto-paste, Meeting
 Mode, Walkthroughs, history search, and a headless CLI.
EOF
chmod 0755 "$DEB_ROOT/DEBIAN"
chmod 0644 "$DEB_ROOT/DEBIAN/control"

find "$DEB_ROOT" -print0 | xargs -0 touch -h -d "@$SOURCE_DATE_EPOCH"

DEB_ARTIFACT="$OUTPUT_DIR/${OUTPUT_PREFIX}-${VERSION}-linux-${ARCH}.deb"
rm -f -- "$DEB_ARTIFACT"

step "Building Debian package: $DEB_ARTIFACT"
dpkg-deb --root-owner-group -Zxz -z3 --build "$DEB_ROOT" "$DEB_ARTIFACT"

step "Verifying Debian package contents"
dpkg-deb --info "$DEB_ARTIFACT" >/dev/null
CONTENTS="$(dpkg-deb --contents "$DEB_ARTIFACT")"
grep -q '\./usr/lib/openwhisper/openwhisper$' <<<"$CONTENTS" || \
    fail "Debian package is missing /usr/lib/openwhisper/openwhisper"
grep -q '\./usr/lib/openwhisper/openwhisper-cli$' <<<"$CONTENTS" || \
    fail "Debian package is missing /usr/lib/openwhisper/openwhisper-cli"
grep -q '\./usr/bin/openwhisper -> \.\./lib/openwhisper/openwhisper$' <<<"$CONTENTS" || \
    fail "Debian package is missing /usr/bin/openwhisper symlink"
grep -q '\./usr/bin/ow -> openwhisper$' <<<"$CONTENTS" || \
    fail "Debian package is missing the ow launcher alias"
grep -q '\./usr/bin/openwhisper-cli -> \.\./lib/openwhisper/openwhisper-cli$' <<<"$CONTENTS" || \
    fail "Debian package is missing /usr/bin/openwhisper-cli symlink"
grep -q '\./usr/share/applications/openwhisper\.desktop$' <<<"$CONTENTS" || \
    fail "Debian package is missing openwhisper.desktop"
grep -q '\./usr/lib/openwhisper/edition\.json$' <<<"$CONTENTS" || fail "Missing edition.json"
[[ "$(dpkg-deb --field "$DEB_ARTIFACT" Package)" == "$PKG_NAME" ]] || \
    fail "Unexpected Package field"
[[ "$(dpkg-deb --field "$DEB_ARTIFACT" Architecture)" == "$ARCH" ]] || \
    fail "Unexpected Architecture field"

DEB_SHA="$(sha256sum "$DEB_ARTIFACT" | awk '{print $1}')"
echo "    .deb   : $DEB_ARTIFACT"
echo "    sha256 : $DEB_SHA"

if (( BUILD_TARBALL )); then
    TAR_STAGE="$WORKDIR/${OUTPUT_PREFIX}-${VERSION}-linux-${ARCH}"
    mkdir -p "$TAR_STAGE"
    cp -a "$DEB_ROOT/usr/." "$TAR_STAGE/"
    find "$TAR_STAGE" -print0 | xargs -0 touch -h -d "@$SOURCE_DATE_EPOCH"

    TAR_ARTIFACT="$OUTPUT_DIR/${OUTPUT_PREFIX}-${VERSION}-linux-${ARCH}.tar.gz"
    rm -f -- "$TAR_ARTIFACT"
    step "Building portable tarball: $TAR_ARTIFACT"
    tar --sort=name --mtime="@$SOURCE_DATE_EPOCH" --owner=0 --group=0 --numeric-owner \
        -C "$WORKDIR" -czf "$TAR_ARTIFACT" "${OUTPUT_PREFIX}-${VERSION}-linux-${ARCH}"
    TAR_SHA="$(sha256sum "$TAR_ARTIFACT" | awk '{print $1}')"
    echo "    tar.gz : $TAR_ARTIFACT"
    echo "    sha256 : $TAR_SHA"

    if (( RENDER_PKGBUILD )); then
        ARCH_CPU="x86_64"
        if [[ "$ARCH" == "arm64" ]]; then ARCH_CPU="aarch64"; fi
        PKG_VER="${VERSION//-/_}"
        TAR_BASENAME="$(basename -- "$TAR_ARTIFACT")"
        sed \
            -e "s|@PACKAGE@|$PKG_NAME|g" \
            -e "s|@CONFLICT@|$CONFLICT_PKG|g" \
            -e "s|@DESCRIPTION@|$APP_DESCRIPTION|g" \
            -e "s|@VERSION@|${PKG_VER}|g" \
            -e "s|@PKGREL@|1|g" \
            -e "s|@ARCH@|${ARCH_CPU}|g" \
            -e "s|@SOURCE_TARBALL@|${TAR_BASENAME}|g" \
            -e "s|@SHA256SUM@|${TAR_SHA}|g" \
            "$SCRIPT_DIR/PKGBUILD.in" >"$OUTPUT_DIR/PKGBUILD"
        echo "    PKGBUILD: $OUTPUT_DIR/PKGBUILD"
    fi
fi

if (( BUILD_ARCH )); then
    # Both package formats ship the verified tree. Read the dependency and
    # license arrays from the repository template, never an external PKGBUILD.
    ARCH_ARTIFACT="$OUTPUT_DIR/${OUTPUT_PREFIX}-${VERSION}-linux-${ARCH_CPU}.pkg.tar.zst"
    step "Building pacman package: $ARCH_ARTIFACT"
    (
        source "$OUTPUT_DIR/PKGBUILD"
        cd "$DEB_ROOT"
        {
            printf 'pkgname = %s\npkgbase = %s\npkgver = %s-%s\n' "$pkgname" "$pkgname" "$pkgver" "$pkgrel"
            printf 'pkgdesc = %s\nurl = %s\nbuilddate = %s\n' "$pkgdesc" "$url" "$SOURCE_DATE_EPOCH"
            printf 'packager = Fiori Labs <support@fiorilabs.tech>\n'
            printf 'size = %s\narch = %s\n' "$(du -sb usr | cut -f1)" "$ARCH_CPU"
            printf 'license = %s\n' "${license[@]}"
            printf 'conflict = %s\nreplaces = %s\n' "$CONFLICT_PKG" "$CONFLICT_PKG"
            if [[ "$EDITION" == client ]]; then printf 'provides = openwhisper\n'; fi
            printf 'depend = %s\n' "${depends[@]}"
            printf 'optdepend = %s\n' "${optdepends[@]}"
        } >.PKGINFO
        chmod 0644 .PKGINFO
        touch -d "@$SOURCE_DATE_EPOCH" .PKGINFO
        bsdtar --uid 0 --gid 0 --uname root --gname root --format=mtree \
            --options='!all,use-set,type,uid,gid,mode,time,size,md5,sha256,link' \
            -cf - .PKGINFO usr | gzip -n -9 >.MTREE
        chmod 0644 .MTREE
        touch -d "@$SOURCE_DATE_EPOCH" .MTREE
        bsdtar --uid 0 --gid 0 --uname root --gname root --format=ustar \
            -cf - .PKGINFO .MTREE usr
    ) | zstd -T0 -10 -q -f -o "$ARCH_ARTIFACT"
    CONTENTS="$(zstd -dc -- "$ARCH_ARTIFACT" | bsdtar -tf -)"
    [[ "$CONTENTS" == $'.PKGINFO\n.MTREE\n'* ]] || fail "Missing pacman package metadata"
    grep -Fxq 'usr/lib/openwhisper/edition.json' <<<"$CONTENTS" || fail "Missing edition.json"
fi

step "Linux packaging complete"
