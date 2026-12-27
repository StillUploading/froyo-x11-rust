#!/bin/bash
# start.sh — Launch froyo-x11-rust (Android 2.2 on KVM/X11)
#
# Usage:
#   ./start.sh               boot with X11 window (default mode)
#   ./start.sh --boot        console-only boot (logs on stdout)
#   ./start.sh --selftest    check that /dev/kvm works
#
# Environment variables:
#   FROYO_INITRD             custom initrd (ex: /tmp/opencode/froyo/initrd_dbg2.img)
#   FROYO_CMDLINE            override kernel command line
#   FROYO_DEBUG, FROYO_IO_TRACE, FROYO_WATCHDOG_SECS  debug flags

set -euo pipefail

cd "$(dirname "$0")"

ISO="android-x86-2.2-generic.iso"
BIN="./target/release/froyo"

if [ ! -x "$BIN" ]; then
    echo "[start] binary missing, building..."
    cargo build --offline --release
fi

if [ ! -f "$ISO" ]; then
    echo "[start] ERROR: $ISO not found in $(pwd)"
    echo "       Place android-x86-2.2-generic.iso here."
    exit 1
fi

# The ISO's stock initrd streams system.sfs from the emulated CD-ROM, which is
# very slow under PIO emulation. Build/use a local initrd that embeds the
# extracted system.img (generated from the user's own ISO; not in git).
if [ -z "${FROYO_INITRD:-}" ]; then
    if [ ! -f initrd.img ]; then
        echo "[start] building initrd.img from $ISO ..."
        scripts/make-initrd.sh initrd.img
    fi
    export FROYO_INITRD="$PWD/initrd.img"
fi

case "${1:-}" in
    --boot)
        echo "[start] console mode (--boot)"
        exec "$BIN" --boot "$ISO"
        ;;
    --selftest)
        echo "[start] KVM selftest"
        exec "$BIN" --selftest
        ;;
    "")
        echo "[start] X11 window mode"
        exec "$BIN" "$ISO"
        ;;
    *)
        echo "usage: $0 [--boot|--selftest]"
        exit 2
        ;;
esac
