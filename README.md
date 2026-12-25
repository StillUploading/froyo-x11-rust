# froyo-x11-rust

Boot **Android 2.2 “Froyo” x86** on native **Linux/KVM** hardware virtualization and
display it in an **X11 window** — written in **Rust**.

No QEMU. No CPU emulation (TCG). No Wine. No compatibility shims. Just a small,
modular Virtual Machine Monitor (VMM) that talks to `/dev/kvm` directly and renders
the guest framebuffer into an X11 window.

> **Status:** early development. See the [roadmap](#roadmap) and
> [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the full technical design.

---

## What is this?

`android-x86-2.2-generic.iso` is a legacy 32-bit x86 build of Android 2.2 (Froyo)
from 2011. This project runs it **unmodified** as a KVM guest on a modern Linux
host and shows the Android UI in a desktop window, with mouse interaction.

The guest is a real 32-bit Linux kernel (`2.6.35.7-android-x86+`) running under
KVM with **zero software CPU emulation**. Everything the guest “sees” is either
real hardware semantics we provide at the device level (IDE controller, PS/2
controller, serial port) or a minimal paravirtual surface (a shared-memory
framebuffer).

## How it works (overview)

```
        ┌────────────────────────────── host (Linux x86_64) ───────────────────────────────┐
        │                                                                                   │
        │   ┌────────────┐   KVM ioctl   ┌──────────────────────────────────────────────┐   │
        │   │  froyo CLI │──────────────▶│                 VMM (Rust)                   │   │
        │   └────────────┘               │                                              │   │
        │        │                       │  ┌─────────┐  ┌──────────┐  ┌─────────────┐  │   │
        │        │ ISO9660               │  │ direct  │  │ PIIX IDE │  │  i8042      │  │   │
        │        ▼                       │  │ kernel  │  │ + ATAPI  │  │  PS/2 mouse │  │   │
        │   android-x86-2.2-generic.iso  │  │ boot    │  │ CD-ROM   │  │  + kbd      │  │   │
        │   (kernel, initrd, system.sfs) │  └─────────┘  └──────────┘  └─────────────┘  │   │
        │                               │  ┌──────────────────────────────────────────┐ │   │
        │                               │  │ shared-memory framebuffer  ◀── vesafb    │ │   │
        │                               │  │ (guest /dev/fb0)        mini VESA BIOS   │ │   │
        │                               │  └───────────────────┬──────────────────────┘ │   │
        │                               └──────────────────────┼───────────────────────┘   │
        │                                                      │ pixels (shared RAM)       │
        │                                              ┌───────▼────────┐                  │
        │                                              │  X11 window    │  ◀── mouse X11   │
        │                                              │  (froyo-x11)   │                  │
        │                                              └────────────────┘                  │
        └───────────────────────────────────────────────────────────────────────────────────┘
```

1. **Boot** — the ISO is *not* El Torito/hybrid bootable in a way we want to
   emulate, so we bypass the bootloader entirely: we parse the ISO, load the
   kernel + initrd directly, and enter the kernel via the **Linux x86 boot
   protocol 2.10** (the same protocol a bootloader uses).
2. **Display** — the guest kernel has `CONFIG_FB_VESA=y` (vesafb built-in). We
   provide a tiny **VESA BIOS stub** (an `int 10h` handler) plus a **framebuffer
   that lives in shared memory** owned by the host. vesafb binds to it, Android's
   `gralloc.default.so` opens `/dev/fb0`, and the host mirrors those pixels into
   an X11 window. No VGA emulation, no GPU model.
3. **Storage** — we emulate a minimal **Intel PIIX IDE controller** with an
   **ATAPI CD-ROM** that serves the ISO contents, so the guest's init script
   finds `/dev/sr0` and boots the live system **without modification**.
4. **Input** — we emulate the **Intel 8042** (PS/2) controller and feed X11 mouse
   events into it; the guest's `i8042`/`evdev` stack turns them into
   `/dev/input/event*`, which Android 2.2's `EventHub` consumes.

## Key facts about the guest (verified from the ISO)

| Property | Value |
|---|---|
| Kernel | `2.6.35.7-android-x86+`, **32-bit (i386)**, bzImage |
| Boot protocol | **2.10** (direct kernel boot supported) |
| Framebuffer | `CONFIG_FB_VESA=y` (vesafb, built-in), `CONFIG_FB_VIRTUAL` (`vfb.ko`) |
| Android display HAL | `gralloc.default.so` → opens `/dev/fb%u` |
| Storage | `CONFIG_ATA_PIIX=y`, `CONFIG_BLK_DEV_SR=y`, `CONFIG_SCSI=y`, `CONFIG_BLK_DEV_SD=y` |
| Input | `CONFIG_INPUT_EVDEV=y`, `CONFIG_INPUT_MOUSE=y`, `CONFIG_SERIO_I8042=y` |
| Console/serial | `CONFIG_VT=y`, `CONFIG_SERIAL_8250=y` (+ console) |
| Init flow | initrd scans `/dev/sr*` & `/dev/sd*`, mounts `system.sfs`, `switch_root`s to Android `/init` |

These were extracted by parsing the ISO and decompressing the embedded
`IKCONFIG` — see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Requirements

- **Linux x86_64** host with **KVM** available (`/dev/kvm`, user in the `kvm` group).
- **X11** (`DISPLAY` set) for the window.
- **Rust** (stable, tested with 1.100).
- The reference image `android-x86-2.2-generic.iso` in the repository root
  (not committed — it's 86 MB; obtain it from the Internet Archive item
  `sjarb_android_2.2`, SHA-1 `22ecdb3582397e3ea9f251aff2a6e0cc97a78e98`).

### No network downloads

This project deliberately has **no build-time network fetches**. All crate
dependencies (`libc`, `bitflags`, `thiserror`) are resolved from the local Cargo
cache, and the KVM bindings are **hand-written** against the local UAPI headers
(`/usr/include/linux/kvm.h`, `asm/kvm.h`) instead of pulling a crate. Build with:

```sh
cargo build --offline        # or: cargo build (works once deps are cached)
```

## Build & run

```sh
# Build everything
cargo build --release

# Self-test: opens /dev/kvm, creates a VM + vCPU, enables in-kernel irqchip/PIT
cargo run --release --bin froyo -- --selftest
```

Once the boot/display milestones land, the same binary will boot the ISO:

```sh
cargo run --release --bin froyo -- --iso android-x86-2.2-generic.iso
```

## Project layout

```
crates/
  froyo/        # binary: CLI + orchestration (the "launcher")
  froyo-kvm/    # hand-written Rust bindings to the KVM ABI (/dev/kvm)
  froyo-iso/    # ISO 9660 / El Torito reader (extracts kernel, initrd, system.sfs)
  froyo-boot/   # Linux x86 boot protocol 2.10, zero page, low-memory + mini VESA BIOS
  froyo-vmm/    # the machine: guest memory map + device emulation (IDE, 8042, FB, serial)
  froyo-x11/    # X11 window + input handling (libX11 FFI)
docs/
  ARCHITECTURE.md   # detailed technical design & findings
```

## Roadmap

- [x] **M0 — Environment recon & design** (kernel config, boot protocol, display strategy)
- [x] **M1 — Workspace + KVM bindings** (this commit): open `/dev/kvm`, create VM/vCPU, irqchip/PIT
- [ ] **M2 — ISO reader + direct kernel boot** (parse ISO, load kernel/initrd, boot protocol 2.10)
- [ ] **M3 — Storage** (PIIX IDE + ATAPI CD-ROM so `/dev/sr0` appears)
- [ ] **M4 — Framebuffer + X11** (mini VESA BIOS, shared-memory LFB, vesafb, X11 window)
- [ ] **M5 — Input** (i8042 PS/2 mouse → evdev → EventHub)
- [ ] **M6 — End-to-end integration** (Android UI in a window, mouse interaction)

Each milestone is a separate commit.

## Credits & license

- Android-x86 project (Chih-Wei Huang et al.) for the guest image and kernel.
- Reference ISO from the Internet Archive item `sjarb_android_2.2`.
- This project: **MIT** — see [LICENSE](LICENSE).

Android is a trademark of Google LLC. This project is not affiliated with or
endorsed by Google or the Android Open Source Project.