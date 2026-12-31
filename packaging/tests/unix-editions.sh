#!/usr/bin/env bash
# Runs without a desktop, a compiler, package signing or any network access.
set -euo pipefail
cd "$(dirname -- "${BASH_SOURCE[0]}")/../.."
source packaging/unix-edition.sh

root="$(mktemp -d)"
cleanup() {
    rm -f -- "$root/edition.json" "$root/example.gguf"
    rmdir -- "$root"
}
trap cleanup EXIT
for edition in full client; do
    set_edition "$edition"
    write_edition "$root"
    verify_edition "$root" "$root/edition.json"
    [[ "$PKG_NAME" != "$CONFLICT_PKG" ]]
    [[ "$(< "$root/edition.json")" == "{\"edition\":\"$edition\",\"schema_version\":1}" ]]
done
[[ "$OUTPUT_PREFIX" == RustyWhisper-Client && "$PKG_NAME" == openwhisper-client ]]
touch "$root/example.gguf"
if verify_edition "$root" "$root/edition.json" 2>/dev/null; then
    echo "Client included local model data" >&2; exit 1
fi
set_edition full
if verify_edition "$root" "$root/edition.json" 2>/dev/null; then
    echo "Client marker was accepted in a full build" >&2; exit 1
fi
[[ "$OUTPUT_PREFIX" == RustyWhisper && "$PKG_NAME" == openwhisper ]]
for script in packaging/linux/build-deb.sh packaging/macos/build-dmg.sh; do
    if error="$(bash "$script" --edition wrong 2>&1)"; then
        echo "Accepted an unknown edition" >&2; exit 1
    fi
    [[ "$error" == *"Invalid edition"* ]]
done
grep -Fxq 'Exec=openwhisper %u' packaging/linux/openwhisper.desktop
grep -Eq '^MimeType=.*x-scheme-handler/openwhisper;' packaging/linux/openwhisper.desktop
grep -Fq 'CFBundleURLTypes:0:CFBundleURLSchemes:0' packaging/macos/build-dmg.sh

if command -v dpkg-deb >/dev/null && [[ "$(uname -s)" == Linux ]]; then
    # Both artifacts use the same release binaries. Inert fixtures cover
    # staging and make this independent of the Rust build.
    mkdir -p "$root/bin"
    touch "$root/bin/openwhisper" "$root/bin/openwhisper-cli"
    for edition in full client; do
        set_edition "$edition"
        output="$root/$edition"
        bash packaging/linux/build-deb.sh --version 1.0.0 --edition "$edition" --arch amd64 \
            --target-dir "$root/bin" --output-dir "$output" --render-pkgbuild
        deb="$output/$OUTPUT_PREFIX-1.0.0-linux-amd64.deb"
        [[ "$(dpkg-deb --field "$deb" Package)" == "$PKG_NAME" ]]
        [[ "$(dpkg-deb --field "$deb" Conflicts)" == "$CONFLICT_PKG" ]]
        if [[ "$edition" == client ]]; then
            [[ "$(dpkg-deb --field "$deb" Provides)" == openwhisper ]]
        fi
        dpkg-deb -x "$deb" "$output/staged"
        verify_edition "$output/staged" "$output/staged/usr/lib/openwhisper/edition.json"
        grep -Fq '"edition.json":' "$output/staged/usr/lib/openwhisper/.openwhisper-update.json"
        grep -Fxq "pkgname=$PKG_NAME" "$output/PKGBUILD"
        bash -n "$output/PKGBUILD"
    done
    rm -rf -- "$root/bin" "$root/full" "$root/client"
fi
echo "Unix edition and invitation checks passed."
