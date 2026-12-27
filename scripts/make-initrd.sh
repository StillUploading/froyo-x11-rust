#!/bin/bash
# Build the minimal Android-x86 2.2 initrd used by froyo-x11-rust.
#
# Takes the stock initrd from the ISO, adds an extracted system.img (from the
# ISO's system.sfs) and replaces /init with scripts/initrd-init. The resulting
# image contains no host-specific paths and boots Android directly from the
# emulated CD-ROM's ramdisk.img without reading system files through squashfs
# on the CD-ROM during Android startup.
#
# Requires: isoinfo (genisoimage), cpio, gzip, unsquashfs (squashfs-tools).
#
# Usage: scripts/make-initrd.sh [output.img]

set -euo pipefail

cd "$(dirname "$0")/.."
ISO="${FROYO_ISO:-android-x86-2.2-generic.iso}"
OUT="${1:-initrd.img}"

for tool in isoinfo cpio gzip unsquashfs; do
    command -v "$tool" >/dev/null || { echo "missing required tool: $tool" >&2; exit 1; }
done
[ -f "$ISO" ] || { echo "ISO not found: $ISO" >&2; exit 1; }

TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/root" "$TMP/sfs"

echo "[initrd] extracting stock initrd from $ISO"
isoinfo -i "$ISO" -x /initrd.img > "$TMP/initrd.cpio.gz"
(cd "$TMP/root" && gzip -dc "$TMP/initrd.cpio.gz" | cpio -idm --quiet)

echo "[initrd] extracting system.sfs"
isoinfo -i "$ISO" -x /system.sfs > "$TMP/system.sfs"
unsquashfs -no-progress -no-xattrs -d "$TMP/sfs" "$TMP/system.sfs" >/dev/null
cp "$TMP/sfs/system.img" "$TMP/root/system.img"

cp scripts/initrd-init "$TMP/root/init"
chmod 755 "$TMP/root/init"

echo "[initrd] packing $OUT"
(cd "$TMP/root" && find . | cpio -o -H newc --quiet | gzip -6) > "$OUT"
ls -lh "$OUT"
