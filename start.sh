#!/bin/bash
# start.sh — Lance froyo-x11-rust (Android 2.2 sur KVM/X11)
#
# Usage:
#   ./start.sh               boot avec fenêtre X11 (mode par défaut)
#   ./start.sh --boot        boot console seulement (logs sur stdout)
#   ./start.sh --selftest    vérifie que /dev/kvm fonctionne
#
# Variables d'environnement :
#   FROYO_INITRD             initrd custom (ex: /tmp/opencode/froyo/initrd_dbg2.img)
#   FROYO_CMDLINE            override du kernel command line
#   FROYO_DEBUG, FROYO_IO_TRACE, FROYO_WATCHDOG_SECS  debug

set -euo pipefail

cd "$(dirname "$0")"

ISO="android-x86-2.2-generic.iso"
BIN="./target/release/froyo"

if [ ! -x "$BIN" ]; then
    echo "[start] binaire introuvable, build en cours..."
    cargo build --offline --release
fi

if [ ! -f "$ISO" ]; then
    echo "[start] ERREUR: $ISO introuvable dans $(pwd)"
    echo "       Place l'ISO android-x86-2.2-generic.iso ici."
    exit 1
fi

case "${1:-}" in
    --boot)
        echo "[start] mode console (--boot)"
        exec "$BIN" --boot "$ISO"
        ;;
    --selftest)
        echo "[start] selftest KVM"
        exec "$BIN" --selftest
        ;;
    "")
        echo "[start] mode fenêtre X11"
        exec "$BIN" "$ISO"
        ;;
    *)
        echo "usage: $0 [--boot|--selftest]"
        exit 2
        ;;
esac
