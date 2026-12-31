# Shared by the Linux and macOS builders. The desktop reads edition.json from
# the install tree, independent of a user's profile or a restored backup.
set_edition() {
    case "$1" in
        full) OUTPUT_PREFIX=RustyWhisper; PKG_NAME=openwhisper; CONFLICT_PKG=openwhisper-client ;;
        client) OUTPUT_PREFIX=RustyWhisper-Client; PKG_NAME=openwhisper-client; CONFLICT_PKG=openwhisper ;;
        *) echo "Invalid edition '$1' (expected full or client)" >&2; return 1 ;;
    esac
    EDITION="$1"
}

edition_manifest() {
    printf '{"edition":"%s","schema_version":1}\n' "$EDITION"
}

write_edition() {
    edition_manifest >"$1/edition.json"
    chmod 0644 "$1/edition.json"
}

verify_edition() {
    local root="$1" marker="$2" extra
    if ! edition_manifest | cmp -s - "$marker"; then
        echo "Missing or incorrect $EDITION edition marker at $marker" >&2
        return 1
    fi
    if [[ "$EDITION" == client ]]; then
        # Catalog metadata is compiled into ow-core, no model data needed.
        extra="$(find "$root" \( -iname '*.gguf' -o -iname '*.onnx' -o -iname '*.ort' \
            -o -iname '*.safetensors' -o -iname 'bundled_components' -o -iname '*ctranslate2*' \
            -o -iname '*onnxruntime*' -o -iname 'faster_whisper' -o -iname 'libav*.so*' \
            -o -iname 'libav*.dylib' -o -iname 'libtranscribe*' -o -iname 'libnemo-speech*' \) -print)"
        if [[ -n "$extra" ]]; then
            echo "Unexpected client payload: $extra" >&2
            return 1
        fi
    fi
}
