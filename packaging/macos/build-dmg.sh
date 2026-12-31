#!/usr/bin/env bash
# Build the Apple Silicon (arm64) RustyWhisper.app bundle and compressed .dmg.
#
# Signing and notarization are optional and cleanly skipped when no Developer ID
# signing or notarization environment variables are set:
#   OPENWHISPER_MACOS_CODESIGN_IDENTITY
#       Developer ID Application identity (e.g. "Developer ID Application: ...").
#       When unset, the bundle is ad-hoc signed ("-") and notarization is skipped.
#   OPENWHISPER_MACOS_NOTARY_PROFILE
#       Keychain profile stored with `xcrun notarytool store-credentials`, OR:
#   OPENWHISPER_MACOS_NOTARY_KEY, OPENWHISPER_MACOS_NOTARY_KEY_ID,
#   OPENWHISPER_MACOS_NOTARY_ISSUER
#       App Store Connect API key (.p8), key ID, and issuer ID.
set -Eeuo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd -- "$SCRIPT_DIR/../.." && pwd)"

VERSION=""
EDITION=full
TARGET_DIR="$REPO_ROOT/target/release"
OUTPUT_DIR="$REPO_ROOT/out/macos"
NOTICES_PATH=""
SKIP_DMG=0
MOUNT_POINT=""
WORKDIR=""

usage() {
    cat <<'EOF'
Usage: ./packaging/macos/build-dmg.sh [options]

  --edition <full|client>  Build the full or paired-client edition (default: full)
  --version <X.Y.Z>    Product version (default: [workspace.package] in Cargo.toml)
  --target-dir <dir>   Cargo release target dir holding openwhisper & openwhisper-cli
                       (default: target/release)
  --output-dir <dir>   Output directory for RustyWhisper.app and .dmg (default: out/macos)
  --notices <path>     Path to THIRD-PARTY-NOTICES.txt (optional)
  --skip-dmg           Build and verify RustyWhisper.app without packing a .dmg
  -h, --help           Show this help text
EOF
}

fail() {
    echo "error: $*" >&2
    exit 1
}

step() {
    printf '\n==> %s\n' "$*"
}

cleanup() {
    local status=$?
    if [[ -n "$MOUNT_POINT" ]]; then
        hdiutil detach "$MOUNT_POINT" -force >/dev/null 2>&1 || true
        rm -rf -- "$MOUNT_POINT"
    fi
    if [[ -n "$WORKDIR" && -d "$WORKDIR" ]]; then
        rm -rf -- "$WORKDIR"
    fi
    return "$status"
}
trap cleanup EXIT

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
        --skip-dmg)
            SKIP_DMG=1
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

[[ "$(uname -s)" == "Darwin" ]] || fail "build-dmg.sh must run on macOS"
[[ "$(uname -m)" == "arm64" ]] || fail "build-dmg.sh targets Apple Silicon (arm64)"

for cmd in codesign ditto hdiutil lipo plutil shasum; do
    command -v "$cmd" >/dev/null 2>&1 || fail "Required macOS tool not found: $cmd"
done

if [[ -z "$VERSION" ]]; then
    VERSION="$(read_workspace_version)"
fi
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || \
    fail "Invalid version '$VERSION'"

APP_BIN_SRC="$TARGET_DIR/openwhisper"
CLI_BIN_SRC="$TARGET_DIR/openwhisper-cli"
[[ -f "$APP_BIN_SRC" ]] || fail "Desktop binary not found: $APP_BIN_SRC"
[[ -f "$CLI_BIN_SRC" ]] || fail "CLI binary not found: $CLI_BIN_SRC"

SIGN_IDENTITY="${OPENWHISPER_MACOS_CODESIGN_IDENTITY:-}"
NOTARIZE=0
NOTARY_ARGS=()
if [[ -n "${OPENWHISPER_MACOS_NOTARY_PROFILE:-}" ]]; then
    NOTARY_ARGS=(--keychain-profile "$OPENWHISPER_MACOS_NOTARY_PROFILE")
    NOTARIZE=1
elif [[ -n "${OPENWHISPER_MACOS_NOTARY_KEY:-}" ]]; then
    [[ -f "$OPENWHISPER_MACOS_NOTARY_KEY" ]] || fail "OPENWHISPER_MACOS_NOTARY_KEY is not a file"
    [[ -n "${OPENWHISPER_MACOS_NOTARY_KEY_ID:-}" && -n "${OPENWHISPER_MACOS_NOTARY_ISSUER:-}" ]] || \
        fail "OPENWHISPER_MACOS_NOTARY_KEY requires OPENWHISPER_MACOS_NOTARY_KEY_ID and OPENWHISPER_MACOS_NOTARY_ISSUER"
    NOTARY_ARGS=(
        --key "$OPENWHISPER_MACOS_NOTARY_KEY"
        --key-id "$OPENWHISPER_MACOS_NOTARY_KEY_ID"
        --issuer "$OPENWHISPER_MACOS_NOTARY_ISSUER"
    )
    NOTARIZE=1
fi
if (( NOTARIZE )); then
    [[ -n "$SIGN_IDENTITY" ]] || \
        fail "Notarization requires OPENWHISPER_MACOS_CODESIGN_IDENTITY"
    command -v xcrun >/dev/null 2>&1 || fail "xcrun is required for notarization"
fi

BUNDLE_ID="app.openwhisper.desktop"
APP_NAME="RustyWhisper"
WORKDIR="$(mktemp -d "${TMPDIR:-/tmp}/openwhisper-macos.XXXXXX")"
mkdir -p "$OUTPUT_DIR"

APP_BUNDLE="$OUTPUT_DIR/${APP_NAME}.app"
DMG_ARTIFACT="$OUTPUT_DIR/${OUTPUT_PREFIX}-${VERSION}-macos-arm64.dmg"
ENTITLEMENTS="$SCRIPT_DIR/OpenWhisper.entitlements"

step "Assembling ${APP_NAME}.app ($VERSION, arm64)"
rm -rf -- "$APP_BUNDLE"
mkdir -p \
    "$APP_BUNDLE/Contents/MacOS" \
    "$APP_BUNDLE/Contents/Resources"

install -m 0755 "$APP_BIN_SRC" "$APP_BUNDLE/Contents/MacOS/${APP_NAME}"
write_edition "$APP_BUNDLE/Contents/Resources"
install -m 0755 "$CLI_BIN_SRC" "$APP_BUNDLE/Contents/MacOS/openwhisper-cli"
if [[ -f "$TARGET_DIR/openwhisper-updater" ]]; then
    install -m 0755 "$TARGET_DIR/openwhisper-updater" "$APP_BUNDLE/Contents/MacOS/openwhisper-updater"
fi

# Verify arm64 slice on main binaries.
for bin in "$APP_BUNDLE/Contents/MacOS/${APP_NAME}" "$APP_BUNDLE/Contents/MacOS/openwhisper-cli"; do
    if ! lipo -archs "$bin" 2>/dev/null | tr ' ' '\n' | grep -qx 'arm64'; then
        fail "Binary lacks arm64 architecture slice: $bin"
    fi
done

# Render Info.plist from Info.plist.in
INFO_PLIST="$APP_BUNDLE/Contents/Info.plist"
# macOS accepts numbers only here, so 0.1.0-alpha.2 becomes 0.1.0.
sed -e "s|@VERSION@|${VERSION%%-*}|g" "$SCRIPT_DIR/Info.plist.in" >"$INFO_PLIST"
plutil -lint "$INFO_PLIST" >/dev/null

plist_get() {
    /usr/libexec/PlistBuddy -c "Print :$1" "$INFO_PLIST" 2>/dev/null || \
        fail "Info.plist missing required key: $1"
}

[[ "$(plist_get CFBundleIdentifier)" == "$BUNDLE_ID" ]] || fail "Unexpected CFBundleIdentifier"
[[ "$(plist_get CFBundleURLTypes:0:CFBundleURLName)" == "$BUNDLE_ID" ]] || fail "Wrong URL identity"
[[ "$(plist_get CFBundleURLTypes:0:CFBundleURLSchemes:0)" == openwhisper ]] || fail "Missing openwhisper URL scheme"
[[ "$(plist_get CFBundleShortVersionString)" == "${VERSION%%-*}" ]] || fail "Unexpected CFBundleShortVersionString"
[[ -n "$(plist_get NSMicrophoneUsageDescription)" ]] || fail "Missing NSMicrophoneUsageDescription"
[[ -n "$(plist_get NSAudioCaptureUsageDescription)" ]] || fail "Missing NSAudioCaptureUsageDescription"
[[ -n "$(plist_get NSAppleEventsUsageDescription)" ]] || fail "Missing NSAppleEventsUsageDescription"
[[ -n "$(plist_get NSScreenCaptureUsageDescription)" ]] || fail "Missing NSScreenCaptureUsageDescription"

# Generate or copy RustyWhisper.icns into Contents/Resources.
ICONS_DIR="$REPO_ROOT/src-tauri/icons"
if [[ -f "$ICONS_DIR/icon.icns" ]]; then
    cp "$ICONS_DIR/icon.icns" "$APP_BUNDLE/Contents/Resources/RustyWhisper.icns"
elif [[ -f "$ICONS_DIR/icon.png" ]] && command -v sips >/dev/null 2>&1 && command -v iconutil >/dev/null 2>&1; then
    ICONSET="$WORKDIR/RustyWhisper.iconset"
    mkdir -p "$ICONSET"
    for sz in 16 32 128 256 512; do
        sips -z "$sz" "$sz" "$ICONS_DIR/icon.png" --out "$ICONSET/icon_${sz}x${sz}.png" >/dev/null
        dbl=$((sz * 2))
        sips -z "$dbl" "$dbl" "$ICONS_DIR/icon.png" --out "$ICONSET/icon_${sz}x${sz}@2x.png" >/dev/null
    done
    iconutil -c icns "$ICONSET" -o "$APP_BUNDLE/Contents/Resources/RustyWhisper.icns"
elif [[ -f "$ICONS_DIR/icon.png" ]]; then
    cp "$ICONS_DIR/icon.png" "$APP_BUNDLE/Contents/Resources/RustyWhisper.png"
fi

if [[ -n "$NOTICES_PATH" ]]; then
    [[ -f "$NOTICES_PATH" ]] || fail "Notices file not found: $NOTICES_PATH"
    cp "$NOTICES_PATH" "$APP_BUNDLE/Contents/Resources/THIRD-PARTY-NOTICES.txt"
fi
verify_edition "$APP_BUNDLE" "$APP_BUNDLE/Contents/Resources/edition.json"

step "Code signing ${APP_NAME}.app"
if [[ -n "$SIGN_IDENTITY" ]]; then
    echo "    Developer ID signing with: $SIGN_IDENTITY"
    for bin in "$APP_BUNDLE/Contents/MacOS/"*; do
        codesign --force --options runtime --timestamp \
            --entitlements "$ENTITLEMENTS" \
            --sign "$SIGN_IDENTITY" "$bin"
    done
    codesign --force --options runtime --timestamp \
        --entitlements "$ENTITLEMENTS" \
        --sign "$SIGN_IDENTITY" "$APP_BUNDLE"
else
    echo "    Skipping Developer ID signing: OPENWHISPER_MACOS_CODESIGN_IDENTITY is unset (applying ad-hoc signature)."
    codesign --force --deep --sign - "$APP_BUNDLE"
fi
codesign --verify --deep --strict --verbose=2 "$APP_BUNDLE"

notarize_artifact() {
    local artifact="$1" label="$2"
    local result="$WORKDIR/notary-${label}.json"
    xcrun notarytool submit "$artifact" "${NOTARY_ARGS[@]}" \
        --wait --timeout 2h --output-format json >"$result"
    local status
    status="$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1])).get("status", ""))' "$result")"
    if [[ "$status" != "Accepted" ]]; then
        cat "$result" >&2 || true
        fail "Notarization failed for $label (status: ${status:-unknown})"
    fi
    echo "    notarized $label"
}

if (( NOTARIZE )); then
    step "Notarizing and stapling ${APP_NAME}.app"
    APP_ZIP="$WORKDIR/${APP_NAME}.zip"
    ditto -c -k --keepParent "$APP_BUNDLE" "$APP_ZIP"
    notarize_artifact "$APP_ZIP" "app"
    xcrun stapler staple "$APP_BUNDLE"
    xcrun stapler validate "$APP_BUNDLE"
else
    echo "    Skipping notarization: OPENWHISPER_MACOS_NOTARY_* is unset."
fi

if (( SKIP_DMG )); then
    step "macOS bundle complete (DMG skipped): $APP_BUNDLE"
    exit 0
fi

step "Creating compressed arm64 DMG: $DMG_ARTIFACT"
STAGE_DIR="$WORKDIR/dmg-stage"
mkdir -p "$STAGE_DIR"
ditto -- "$APP_BUNDLE" "$STAGE_DIR/${APP_NAME}.app"
ln -s /Applications "$STAGE_DIR/Applications"
rm -f -- "$DMG_ARTIFACT"

create_dmg() {
    local attempt output
    for attempt in 1 2 3; do
        if output="$(hdiutil create \
            -volname "$APP_NAME" \
            -srcfolder "$STAGE_DIR" \
            -ov \
            -format UDZO \
            -imagekey zlib-level=9 \
            "$DMG_ARTIFACT" 2>&1 >/dev/null)"; then
            return 0
        fi
        echo "$output" >&2
        [[ "$output" == *"Resource busy"* ]] || fail "hdiutil create failed"
        (( attempt < 3 )) || break
        sleep $(( attempt * 10 ))
    done
    fail "hdiutil create stayed busy after 3 attempts"
}
create_dmg

if [[ -n "$SIGN_IDENTITY" ]]; then
    codesign --force --sign "$SIGN_IDENTITY" --timestamp "$DMG_ARTIFACT"
    if (( NOTARIZE )); then
        step "Notarizing and stapling DMG"
        notarize_artifact "$DMG_ARTIFACT" "dmg"
        xcrun stapler staple "$DMG_ARTIFACT"
        xcrun stapler validate "$DMG_ARTIFACT"
    fi
fi

step "Verifying mounted DMG layout"
MOUNT_POINT="$(mktemp -d "${TMPDIR:-/tmp}/openwhisper-dmg-mount.XXXXXX")"
hdiutil attach "$DMG_ARTIFACT" -readonly -nobrowse -mountpoint "$MOUNT_POINT" >/dev/null
[[ -d "$MOUNT_POINT/${APP_NAME}.app" ]] || fail "Mounted DMG missing ${APP_NAME}.app"
[[ -L "$MOUNT_POINT/Applications" ]] || fail "Mounted DMG missing Applications symlink"
codesign --verify --deep --strict "$MOUNT_POINT/${APP_NAME}.app"
verify_edition "$MOUNT_POINT/${APP_NAME}.app" "$MOUNT_POINT/${APP_NAME}.app/Contents/Resources/edition.json"
hdiutil detach "$MOUNT_POINT" >/dev/null
rm -rf -- "$MOUNT_POINT"
MOUNT_POINT=""

DMG_SHA="$(shasum -a 256 "$DMG_ARTIFACT" | awk '{print $1}')"
echo "    DMG    : $DMG_ARTIFACT"
echo "    sha256 : $DMG_SHA"
step "macOS packaging complete"
