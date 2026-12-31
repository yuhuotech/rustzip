#!/usr/bin/env bash
# Builds RustZIP-<version>-linux-<arch>.AppImage using appimagetool.
#
#   packaging/linux/build-appimage.sh [output-dir]
#   RZ_WITH_RAR=1 packaging/linux/build-appimage.sh [output-dir]
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
out="${1:-$root/dist}"
version="$(awk -F'"' '/^version *=/ {print $2; exit}' "$root/Cargo.toml")"
arch="$(uname -m)"
build_root="${CARGO_TARGET_DIR:-target}"
appimage_tool="${APPIMAGETOOL:-appimagetool}"

cd "$root"
case "${RZ_WITH_RAR:-0}" in
    0|1) ;;
    *) echo "RZ_WITH_RAR must be 0 or 1" >&2; exit 2 ;;
esac
if ! command -v "$appimage_tool" >/dev/null 2>&1; then
    echo "$appimage_tool is required to build an AppImage (set APPIMAGETOOL to override)." >&2
    exit 1
fi

set --
if [ "${RZ_WITH_RAR:-0}" = "1" ]; then
    set -- --features rustzip-gui/rar,rz/rar
fi
cargo build --release -p rustzip-gui -p rz -p rz-updater -p rz-pdf-renderer -p rz-video-renderer "$@"

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
appdir="$stage/RustZIP.AppDir"
mkdir -p "$appdir/usr/bin" "$appdir/usr/share/doc/rustzip/licenses"

cp "$build_root/release/rustzip" "$appdir/usr/bin/rustzip"
cp "$build_root/release/rz" "$appdir/usr/bin/rz"
cp "$build_root/release/rz-updater" "$appdir/usr/bin/rz-updater"
cp "$build_root/release/rz-pdf-renderer" "$appdir/usr/bin/rz-pdf-renderer"
cp "$build_root/release/rz-video-renderer" "$appdir/usr/bin/rz-video-renderer"
chmod 0755 "$appdir/usr/bin/"*

cp packaging/linux/rustzip.desktop "$appdir/rustzip.desktop"
cp packaging/icons/hicolor/256.png "$appdir/rustzip.png"
ln -s rustzip.png "$appdir/.DirIcon"

for lic in \
    libchm.txt updater.txt format-readers.txt pbz2.txt pbz2-notice.txt \
    pdf-renderer.txt audio-playback.txt rodio-mit.txt rodio-apache-2.0.txt \
    cpal-apache-2.0.txt symphonia-mpl-2.0.txt video-preview.txt \
    reflink-copy-mit.txt mp4-mit.txt rust-h264-mit.txt rust-h264-apache-2.0.txt
do
    cp "packaging/licenses/$lic" "$appdir/usr/share/doc/rustzip/licenses/$lic"
done

if [ "${RZ_WITH_RAR:-0}" = "1" ]; then
    sed 's|MimeType=|MimeType=application/vnd.rar;application/x-rar;|' \
        "$appdir/rustzip.desktop" > "$appdir/rustzip.desktop.tmp"
    mv "$appdir/rustzip.desktop.tmp" "$appdir/rustzip.desktop"
    cp packaging/licenses/unrar.txt "$appdir/usr/share/doc/rustzip/licenses/unrar.txt"
fi

cat > "$appdir/AppRun" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
exec "$HERE/usr/bin/rustzip" "$@"
EOF
chmod 0755 "$appdir/AppRun"

mkdir -p "$out"
target_file="$out/RustZIP-${version}-linux-${arch}.AppImage"
ARCH="$arch" "$appimage_tool" "$appdir" "$target_file"
echo "$target_file"
