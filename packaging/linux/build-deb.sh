#!/usr/bin/env bash
# Builds rustzip_<version>_<deb-arch>.deb on Debian/Ubuntu systems using dpkg-deb.
#
#   packaging/linux/build-deb.sh [output-dir]
#   RZ_WITH_RAR=1 packaging/linux/build-deb.sh [output-dir]
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
out="${1:-$root/dist}"
version="$(awk -F'"' '/^version *=/ {print $2; exit}' "$root/Cargo.toml")"
arch="$(uname -m)"
case "$arch" in
    x86_64) deb_arch="amd64" ;;
    aarch64|arm64) deb_arch="arm64" ;;
    *) echo "Unsupported Debian architecture: $arch" >&2; exit 2 ;;
esac
build_root="${CARGO_TARGET_DIR:-target}"

cd "$root"
case "${RZ_WITH_RAR:-0}" in
    0|1) ;;
    *) echo "RZ_WITH_RAR must be 0 or 1" >&2; exit 2 ;;
esac
if ! command -v dpkg-deb >/dev/null 2>&1; then
    echo "dpkg-deb is required to build a .deb package." >&2
    exit 1
fi

set --
if [ "${RZ_WITH_RAR:-0}" = "1" ]; then
    set -- --features rustzip-gui/rar,rz/rar
fi
cargo build --release -p rustzip-gui -p rz -p rz-updater -p rz-pdf-renderer -p rz-video-renderer "$@"

stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
pkg="$stage/rustzip_${version}_${deb_arch}"

mkdir -p \
    "$pkg/DEBIAN" \
    "$pkg/usr/bin" \
    "$pkg/usr/share/applications" \
    "$pkg/usr/share/kio/servicemenus" \
    "$pkg/usr/share/nemo/actions" \
    "$pkg/usr/share/doc/rustzip/licenses"

cp "$build_root/release/rustzip" "$pkg/usr/bin/rustzip"
cp "$build_root/release/rz" "$pkg/usr/bin/rz"
cp "$build_root/release/rz-updater" "$pkg/usr/bin/rz-updater"
cp "$build_root/release/rz-pdf-renderer" "$pkg/usr/bin/rz-pdf-renderer"
cp "$build_root/release/rz-video-renderer" "$pkg/usr/bin/rz-video-renderer"
chmod 0755 "$pkg/usr/bin/"*

cp packaging/linux/rustzip.desktop "$pkg/usr/share/applications/rustzip.desktop"
cp packaging/linux/rustzip-servicemenu.desktop "$pkg/usr/share/kio/servicemenus/rustzip-servicemenu.desktop"
cp packaging/linux/*.nemo_action "$pkg/usr/share/nemo/actions/"
chmod 0755 "$pkg/usr/share/kio/servicemenus/rustzip-servicemenu.desktop"

for size in 16 32 48 64 128 256 512; do
    if [ -f "packaging/icons/hicolor/${size}.png" ]; then
        mkdir -p "$pkg/usr/share/icons/hicolor/${size}x${size}/apps"
        cp "packaging/icons/hicolor/${size}.png" "$pkg/usr/share/icons/hicolor/${size}x${size}/apps/rustzip.png"
    fi
done

for lic in \
    libchm.txt updater.txt format-readers.txt pbz2.txt pbz2-notice.txt \
    pdf-renderer.txt audio-playback.txt rodio-mit.txt rodio-apache-2.0.txt \
    cpal-apache-2.0.txt symphonia-mpl-2.0.txt video-preview.txt \
    reflink-copy-mit.txt mp4-mit.txt rust-h264-mit.txt rust-h264-apache-2.0.txt
do
    cp "packaging/licenses/$lic" "$pkg/usr/share/doc/rustzip/licenses/$lic"
done

if [ "${RZ_WITH_RAR:-0}" = "1" ]; then
    sed 's|MimeType=|MimeType=application/vnd.rar;application/x-rar;|' \
        "$pkg/usr/share/applications/rustzip.desktop" > "$pkg/usr/share/applications/rustzip.desktop.tmp"
    mv "$pkg/usr/share/applications/rustzip.desktop.tmp" "$pkg/usr/share/applications/rustzip.desktop"
    sed 's|Mimetypes=|Mimetypes=application/vnd.rar;|' \
        "$pkg/usr/share/nemo/actions/rustzip-extract.nemo_action" > "$pkg/usr/share/nemo/actions/rustzip-extract.nemo_action.tmp"
    mv "$pkg/usr/share/nemo/actions/rustzip-extract.nemo_action.tmp" "$pkg/usr/share/nemo/actions/rustzip-extract.nemo_action"
    cp packaging/licenses/unrar.txt "$pkg/usr/share/doc/rustzip/licenses/unrar.txt"
fi

cat > "$pkg/DEBIAN/control" <<EOF
Package: rustzip
Version: ${version}
Section: utils
Priority: optional
Architecture: ${deb_arch}
Maintainer: RustZIP <https://github.com/yuhuotech/rustzip>
Depends: libc6, libarchive13 | libarchive13t64, libasound2 | libasound2t64, libvulkan1 | libgl1
Description: Fast cross-platform archive manager
 RustZIP is a high-performance archive manager and CLI (rz) supporting ZIP, 7z,
 tar/zstd/xz/gzip/bzip2/lz4 and read-only long-tail archive formats.
EOF

mkdir -p "$out"
deb_file="$out/rustzip_${version}_${deb_arch}.deb"
dpkg-deb --root-owner-group --build "$pkg" "$deb_file"
echo "$deb_file"
