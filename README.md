# froyo-x11-rust

Boot **Android 2.2 “Froyo” x86** on native **Linux/KVM** hardware virtualization and
display it in an **X11 window** — written in **Rust**.

No QEMU. No CPU emulation (TCG). No Wine. No compatibility shims. Just a small,
modular Virtual Machine Monitor (VMM) that talks to `/dev/kvm` directly and renders
the guest framebuffer into an X11 window.

> Version française : [README-fr.md](README-fr.md)

> **Status:** Android 2.2 boots under native KVM to a live, interactive UI in
> the maximized X11 window: the lock screen renders on the shared-memory
> framebuffer, the guest pointer is aligned with the host pointer, and dragging
> the green lock upward (or pressing **Menu**) unlocks to the Launcher. X11
> mouse motion/buttons and keyboard keys are injected through the emulated PS/2
> controller; optional Internet access is available with `./start.sh --network`
> (emulated NE2000 NIC + `slirp4netns`), and `./start.sh --adb` also exposes a
> root `adb shell` on `127.0.0.1:5555`. See the [roadmap](#roadmap) and
> [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Screenshots

![Android 2.2 Froyo home screen in the X11 window](images/screen_shot_main.png)

![Android 2.2 application drawer](images/screenshoot_app_menu.png)

![Android 2.2 About phone screen](images/about.png)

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
4. **Input** — we emulate the **Intel 8042** (PS/2) controller and feed X11
   keyboard and mouse events into it; the guest's `i8042`/`serio`/`evdev` stack
   turns them into `/dev/input/event*`, which Android 2.2's `EventHub` consumes.
   The host tracks the guest pointer from its known start at framebuffer centre
   and sends relative PS/2 deltas to keep it aligned with the host pointer
   (including when the window is resized/scaled). The **Menu** key also unlocks
   the lock screen.
5. **Network (optional, `--network`)** — a PCI **RTL8029/NE2000** NIC is
   exposed at `00:03.0`; the guest loads `ne2k-pci.ko` (`8390.ko`) and gets
   `eth0`. The VMM exchanges Ethernet
   frames over a `SOCK_DGRAM` socketpair with a `slirp4netns` child process
   (`--netns-type=tapfd`), giving the guest DHCP/NAT/DNS/Internet
   (`10.0.2.15`, gateway `10.0.2.2`, DNS `10.0.2.3`) without root or TAP setup.
   The initrd starts Android's disabled `dhcpcd` service and publishes the DNS
   server to `net.dns1`/`net.dns2`.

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
- **`slirp4netns`** (package `slirp4netns`) only for `./start.sh --network`
  or `--adb` (user-mode networking; the default boot has no network and needs nothing).
- **`adb`** (Android platform-tools) on the host only for `./start.sh --adb`.
- The reference image `android-x86-2.2-generic.iso` in the repository root
  (not committed — it's 86 MB; download it from
  <https://archive.org/details/sjarb_android_2.2>, SHA-1
  `22ecdb3582397e3ea9f251aff2a6e0cc97a78e98`).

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
# Build everything (offline; deps come from the local Cargo cache)
cargo build --release --offline

# Self-test: opens /dev/kvm, creates a VM + vCPU, enables in-kernel irqchip/PIT
./target/release/froyo --selftest

# Boot the ISO (expects android-x86-2.2-generic.iso in the working directory)
./target/release/froyo
./target/release/froyo --boot /path/to/android-x86-2.2-generic.iso

# Convenience launcher: builds initrd.img from the ISO on first run, then boots
./start.sh

# Same with Internet access (NE2000 NIC + slirp4netns)
./start.sh --network

# Network + root adb shell forwarded on 127.0.0.1:5555
./start.sh --adb
```

`scripts/make-initrd.sh` builds a local `initrd.img` from the ISO (extracting
the stock initrd, `system.img` from `system.sfs`, and `scripts/initrd-init`).
This avoids streaming squashfs files over the emulated PIO CD-ROM during
Android startup. The generated image is ignored by git; only run it with an
ISO you legally obtained. Requires `isoinfo`, `cpio`, `gzip`, `unsquashfs`.

The guest console is mirrored to the host's **stdout** (the kernel cmdline
selects `console=ttyS0,115200`). A working windowed boot reaches userspace,
switches root into Android, and reports framebuffer activity:

```
=== switch_root /android /init ===
[fb] ACTIVITY detected after ... exits — guest drawing to LFB
```

The window starts maximized and scales the 1024×768 guest framebuffer to the
client area. Click the window to give it keyboard focus. Drag the green lock
icon upward or press **Menu** on the lock screen to unlock to the Launcher.

### ADB shell

Start the VM with ADB enabled (this implies `--network`):

```sh
./start.sh --adb
```

Then from another terminal:

```sh
adb connect 127.0.0.1:5555
adb shell
# or directly: adb -s 127.0.0.1:5555 shell
```

`adbd` runs as root in TCP mode on guest port 5555; `slirp4netns` forwards it
to `127.0.0.1:5555` on the host (localhost only). Disconnect with
`adb disconnect 127.0.0.1:5555`.

### Keyboard & mouse controls

| Input | Action |
|---|---|
| **Échap / Esc** | Back — closes the current application |
| **Début / Home** | Return to the Home screen (Launcher) |
| **Menu** | Unlock the lock screen; on other screens, opens the menu |
| **Arrow keys** | Move focus / navigate |
| **Enter** | Validate / click the focused item |
| Left click + drag | Touch / drag (e.g. slide the lock icon upward) |
| **Alt+F4** | Close the emulator window |

### Environment variables (debugging)

| Variable | Effect |
|---|---|
| `FROYO_INITRD=<path>` | Replace the ISO's initrd with a custom one (e.g. a debug init) |
| `FROYO_CMDLINE=<str>` | Override the kernel command line |
| `FROYO_WATCHDOG_SECS=<n>` | After *n* seconds, dump the guest VGA text buffer to stderr (useful while there is no display yet) |
| `FROYO_PCI_TRACE=1` | Trace PCI config accesses (port, register, value, guest RIP) |
| `FROYO_IDE_TRACE=1` | Trace IDE register accesses |
| `FROYO_I8042_TRACE=1` | Trace PS/2 controller commands, AUX loopback, IRQ and mouse packets |
| `FROYO_NIC_TRACE=1` | Trace NE2000 register/DMA/TX/RX activity |
| `FROYO_NET=1` | Enable network (same as `./start.sh --network`) |
| `FROYO_ADB=1` | Enable network + adbd TCP 5555 (same as `./start.sh --adb`) |
| `FROYO_NO_NET=1` | Force-disable network even if requested |
| `FROYO_SERIAL_TRACE=1` | Trace UART register writes |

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
- [x] **M1 — Workspace + KVM bindings**: open `/dev/kvm`, create VM/vCPU, irqchip/PIT
- [x] **M2 — ISO reader + direct kernel boot**: ISO 9660 reader, Linux boot protocol
      2.10, mini real-mode BIOS, boot into the kernel's userspace, serial console,
      CMOS/rtc, i8042 (keyboard), custom debug initrd support
- [x] **M3 — Storage**: PIIX IDE + ATAPI CD-ROM; PCI enumeration and the
      guest's `ata_piix`/`sr0` stack working unmodified
- [x] **M4 — Framebuffer + X11** (mini VESA BIOS `int 10h`, shared-memory LFB,
      vesafb `/dev/fb0`, X11 window blitting guest pixels)
- [x] **M5 — Input** (i8042 AUX/mouse + keyboard → serio → evdev → EventHub:
      AUX loopback/IRQ12 and per-byte IRQ delivery fixed; `psmouse` binds
      `serio1` and creates `/dev/input/event0`; X11 keys and mouse injected;
      pointer aligned to the host cursor; drag-to-unlock and Menu unlock the
      lock screen to the Launcher)
- [x] **M6 — End-to-end integration** (Android `/init` → `switch_root`, UI in
      a window):
      - `switch_root /android /init` works with the generated initrd (stock
        initrd + fresh `system.img` + `scripts/initrd-init`); Android `init`
        starts in userspace and reaches the lock screen (~60 s).
      - The bootloader sets `vid_mode=0x0318` at the boot_params header, so
        setup selects VESA mode `0x118` and fills `screen_info` with
        `VIDEO_TYPE_VLFB`; built-in `vesafb` binds to the shared-memory LFB at
        `0x30000000` and provides `/dev/fb0`. A periodic `SIGALRM` interrupts
        `KVM_RUN` so the X11 render/input loop keeps running (~30 fps).
      - `snd-dummy` supplies a sound card for AudioFlinger/mediaserver.
      - Optional `--network`: `ne2k-pci` provides `eth0`; `slirp4netns` gives
        DHCP/NAT/DNS, and the initrd starts `dhcpcd` + sets `net.dns1/2` (ping
        and HTTP/TCP verified). Network is off by default.
      - Optional `--adb`: starts Android's `adbd` in TCP mode on guest 5555 and
        adds a `slirp4netns` host forward `127.0.0.1:5555`; `adb connect
        127.0.0.1:5555 && adb shell` confirmed (`uid=0(root)`, Android 2.2
        `adbd` has no RSA auth — bound to localhost only).
      - PS/2 mouse and keyboard work (`psmouse` on `serio1`, `event0`).
        Android-x86 draws a guest pointer; the host keeps it aligned with the
        host pointer via relative PS/2 deltas once the Android UI is painted,
        and scales framebuffer output when the window is maximized. Dragging
        the green lock upward or pressing **Menu** unlocks to the Launcher.
      - IDE hard disk emulation (secondary channel `0x170`, IRQ15) works but
        `sd_mod` is not built-in / not in the initrd, so `/dev/sda` cannot be
        mounted (unused path — Android boots from CD-ROM).

Each milestone is a separate commit.

## Credits & license

- Android-x86 project (Chih-Wei Huang et al.) for the guest image and kernel.
- Reference ISO (`android-x86-2.2-generic.iso`) from the Internet Archive
  item [`sjarb_android_2.2`](https://archive.org/details/sjarb_android_2.2).
- This project: **MIT** — see [LICENSE](LICENSE).

Android is a trademark of Google LLC. This project is not affiliated with or
endorsed by Google or the Android Open Source Project.