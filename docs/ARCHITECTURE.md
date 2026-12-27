# Architecture & technical findings

This document records the design decisions and the reverse-engineering findings
that drive the implementation. It is the single source of truth for *why* the VMM
looks the way it does.

---

## 1. The guest image

Reference media: `android-x86-2.2-generic.iso`
(Internet Archive item `sjarb_android_2.2`, SHA-1 `22ecdb3582397e3ea9f251aff2a6e0cc97a78e98`).

ISO 9660 layout (Rock Ridge present):

```
/kernel          2,330,464 B   bzImage, 2.6.35.7-android-x86+, 32-bit
/initrd.img      1,305,420 B   gzip'd cpio (busybox init, media detection)
/ramdisk.img       158,591 B   gzip'd cpio (Android /init, init.rc, sbin, …)
/system.sfs      81,461,248 B  squashfs -> system.img (ext2, the /system tree)
/install.img        613,210 B   installer payload (unused for live boot)
/isolinux/                …    El Torito boot catalog + isolinux.bin + config
```

The ISO is **not** an `isohybrid` image (no `0x55AA` MBR signature at LBA 0), so a
plain "load sector 0 and jump" boot is impossible. We boot the kernel directly.

### 1.1 Kernel identity

`file` on `/kernel`:

```
Linux kernel x86 boot executable, bzImage, version 2.6.35.7-android-x86+
(cwhuang@f42jv.asus.com) #3 SMP PREEMPT Thu Jan 13 18:03:15 CST 2011,
RO-rootFS, root_dev 0X802, Normal VGA, setup size 512*23, syssize 0x235f6,
protocol 2.10, ... gzip compressed, max cmdline size 2047, init_size 0x599000
```

Key consequences:

- **32-bit (i386)** guest. KVM on an x86_64 host runs 32-bit guests natively
  (the vCPU stays in protected/compatibility mode; no long mode).
- **Boot protocol 2.10** → the kernel supports being entered directly by a
  boot loader using the `struct boot_params` zero page. This is exactly what
  `froyo-boot` implements.
- `setup size 512*23` → the setup area is 23 sectors; the gzip-compressed
  protected-mode kernel follows.

### 1.2 Boot command line (from `isolinux.cfg`)

```
initrd=/initrd.img root=/dev/ram0 androidboot_hardware=generic_x86
acpi_sleep=s3_bios,s3_mode video=-16 quiet SRC= DATA= DPI=240
```

`DPI=240` selects the HDPI UI density; `root=/dev/ram0` is the initramfs root.
`video=-16` is an Android-x86-specific video hint (see §4).

### 1.3 Embedded kernel config (IKCONFIG)

The kernel embeds its `.config` (`CONFIG_IKCONFIG=y`). We located the gzip stream
inside the decompressed `vmlinux` and recovered 3606 lines of config. Relevant
selections:

| Config | Value | Why it matters |
|---|---|---|
| `CONFIG_FB_VESA` | **y** | vesafb is built-in → our shared-memory LFB will be picked up as `/dev/fb0` |
| `CONFIG_FB_VIRTUAL` / `vfb.ko` | m | fallback virtual framebuffer module |
| `CONFIG_ATA_PIIX` | **y** | Intel PIIX IDE controller is built-in → we emulate PIIX |
| `CONFIG_BLK_DEV_SR` | **y** | SCSI/ATAPI CD-ROM (`/dev/sr0`) built-in |
| `CONFIG_BLK_DEV_SD` | y | SCSI disk |
| `CONFIG_SCSI` | y | SCSI mid-layer |
| `CONFIG_INPUT_EVDEV` | **y** | `/dev/input/event*` for Android EventHub |
| `CONFIG_INPUT_MOUSE` | y | mouse input |
| `CONFIG_SERIO_I8042` | **y** | PS/2 8042 controller (mouse/keyboard) built-in |
| `CONFIG_VT` / `CONFIG_VT_CONSOLE` | y | virtual terminal / console |
| `CONFIG_SERIAL_8250` (+`_CONSOLE`) | **y** | 16550 UART → our debug console |
| `CONFIG_BLK_DEV_INITRD` | y | initrd support |
| `CONFIG_SQUASHFS` | y | mounts `system.sfs` |
| `CONFIG_TMPFS` | y | `/data`, `/cache` tmpfs |
| `CONFIG_KALLSYMS` | y | symbols present (useful for debugging) |
| `CONFIG_MODVERSIONS` | y | modules carry CRCs (we don't build modules) |

### 1.4 Init flow (from `/initrd.img`)

The initramfs `init` script:

1. mounts `/proc`, `/sys`, runs `mdev -s`, re-execs under a controlling tty;
2. loops scanning `/dev/sr*` and `/dev/sd[a-z]*`, trying to mount each and look
   for `ramdisk.img` + (`system.sfs` | `system.img` | `system/`);
3. on success: unpacks `ramdisk.img` into `/android`, loop-mounts `system.sfs`
   and its inner `system.img`, sets up `/android/system`;
4. sources `/scripts/*`, calls `detect_hardware`/`load_modules` (modprobes the
   framebuffer/net/wifi/sound modules from `/system/lib/modules`), then
   `exec switch_root /android /init`.

**Implication:** the guest must present a mountable block device containing the
ISO tree. An emulated **ATAPI CD-ROM behind a PIIX IDE controller** satisfies this
with the guest completely unmodified. This is milestone **M3**.

---

## 2. Why hand-written KVM bindings

The build constraint is **zero external downloads**. The convenient Rust crates
(`kvm-ioctls`, `vm-memory`, `vhost`) are *not* in the local Cargo cache, so
`froyo-kvm` implements the subset of the KVM ABI we need directly:

- ioctl numbers recomputed from the `_IO/_IOR/_IOW/_IOWR` macros (magic `KVMIO = 0xAE`);
- `struct kvm_run`, `kvm_userspace_memory_region`, `kvm_regs`, `kvm_sregs`,
  `kvm_segment`, `kvm_dtable`, `kvm_fpu`, `kvm_cpuid2`, `kvm_msr*`,
  `kvm_clock_data`, `kvm_pit_state2`, `kvm_enable_cap`, `kvm_irq_level`,
  `kvm_lapic_state` — transcribed 1:1 from `/usr/include/linux/kvm.h` and
  `/usr/include/x86_64-linux-gnu/asm/kvm.h`.

The KVM ABI is stable, so these definitions are forward-compatible. Only the
fields we actually touch are declared; `struct kvm_run` is read through a tagged
discipline (we only read the union member matching `exit_reason`).

`libc` (for `open`/`ioctl`/`mmap`/`close`) and `thiserror` (for errors) *are* in
the local cache and are used.

### 2.1 Exit reasons (authoritative values)

Taken from the local header (note: these differ from folklore values — `IO` is
**2**, not 3):

```
UNKNOWN=0 EXCEPTION=1 IO=2 HYPERCALL=3 DEBUG=4 HLT=5 MMIO=6 IRQ_WINDOW_OPEN=7
SHUTDOWN=8 FAIL_ENTRY=9 INTR=10 SET_TPR=11 TPR_ACCESS=12 ... NMI=16
INTERNAL_ERROR=17 ... SYSTEM_EVENT=24 IOAPIC_EOI=26 HYPERV=27
```

I/O direction inside `kvm_run.io`: `IN=0`, `OUT=1`.

---

## 3. Memory map (guest, 32-bit)

Planned layout (to be finalized in `froyo-boot` / `froyo-vmm`):

| Guest phys | Size | Contents |
|---|---|---|
| `0x0000_0000` | 640 KiB | low memory: IVT, BDA, EBDA, big-real-mode area, **mini VESA BIOS (int10 stub)** |
| `0x0009_FC00`? | — | big-real-mode trampoline (per kernel `video.c`) |
| `0x000A_0000` | 384 KiB | video/BIOS ROM area |
| `0x0010_0000` | — | protected-mode kernel (decompressor + payload per protocol 2.10) |
| (loaded) | — | initrd, placed per boot protocol |
| `0x0C00_0000`? | — | **shared-memory framebuffer (LFB)** — host-owned, mapped as a guest RAM slot |
| top of RAM | — | guest RAM end |

Exact low-memory addresses for the zero page / big-real-mode area will be pinned
down by disassembling the kernel's decompressor + `arch/x86/kernel/video.c`
behavior in milestone **M2/M4** (documented here once confirmed).

The framebuffer is a **KVM memory slot backed by host `mmap`'d shared memory**.
The guest's vesafb writes pixels there; the host reads the same pages and blits
them to X11. Because it is ordinary guest RAM from KVM's point of view, no MMIO
emulation or VGA device is required.

---

## 4. Display strategy (the crux)

Android 2.2 x86 renders through `gralloc.default.so`, which opens `/dev/fb%u`.
The guest kernel has **vesafb built-in** (`CONFIG_FB_VESA=y`). vesafb needs:

1. a video mode that was "set" before/at boot, and
2. a linear framebuffer (LFB) base address it can map.

On real hardware a BIOS does this via `int 10h` VESA calls. Under bare KVM there
is no BIOS, so **`froyo-boot` provides a minimal VESA BIOS stub**: a small
real-mode `int 10h` handler placed in low memory that implements just enough of
the VBE interface (notably `AX=4F02` *set VESA video mode* and the mode-info
queries) to point vesafb at our shared-memory LFB at a fixed guest physical
address, with a fixed resolution/bpp (e.g. 800×480 or 1024×768 @ 16/32 bpp).

This is the "adaptation spécifique côté affichage" required to boot Froyo under
KVM+X11, and it is deliberately the *most native* option:

- ❌ no full VGA/BIOS emulation (SeaBIOS/bochs) — that is software emulation we
  are explicitly avoiding;
- ❌ no VMware SVGA / cirrus / virtio-gpu device model — the 2.6.35 guest has no
  virtio-gpu driver, and modelling a real 2D card is unnecessary work;
- ✅ a few hundred bytes of `int 10h` stub + a shared-memory framebuffer that the
  guest's own built-in vesafb driver binds to unmodified.

The `video=-16` kernel parameter and `CONFIG_FB_BOOT_VESA_SUPPORT=y` suggest the
Android-x86 kernel may already have hooks to simplify mode setup; milestone M4
will confirm whether vesafb can be driven purely via the stub or needs the
`video=` option massaged.

**Final implementation:** the bootloader writes `vid_mode = 0x0318` into
`boot_params.hdr` at `0x90000 + 0x1FA`; Linux setup selects VESA mode `0x118`
(1024×768×32) and fills `screen_info` with `VIDEO_TYPE_VLFB`. Built-in
`vesafb` attaches to the shared-memory LFB at `0x30000000` and provides
`/dev/fb0`. The generated initrd (`scripts/make-initrd.sh`) combines the stock
initrd with a fresh `system.img` and `scripts/initrd-init`, avoiding slow
emulated-CD squashfs reads.

**Host side (`froyo-x11`):** open an X11 window, poll the shared framebuffer
and blit it with `XPutImage` at ~30 fps. A 33 ms `SIGALRM` interrupts blocking
`KVM_RUN`; each `VcpuExit::Interrupted` returns to the render/input loop.
`froyo-x11` reads X11 key and mouse state, injects keys/relative mouse
packets into the i8042, and focuses the window on click (§5).

---

## 5. Input strategy

The guest has `SERIO_I8042=y`, `INPUT_MOUSE=y`, `INPUT_EVDEV=y`. Android 2.2's
`EventHub` reads `/dev/input/event*`. The implemented stack:

- emulate the **Intel 8042** (ports `0x60`/`0x64`), including the `0xD3` AUX
  loopback path, AUX/IRQ12 gating and per-byte IRQ re-arming. The kernel
  `psmouse` driver probes successfully, binds `serio1`, and creates
  `/dev/input/event0`.
- X11 mouse motion/buttons become PS/2 3-byte relative packets (button bits
  and signed 8-bit deltas with splitting/overflow). X11 keys become PS/2
  scancode-set-1 make/break sequences (the guest i8042 runs translated);
  **Menu** (`E0 5D`) unlocks Froyo's lock screen.
- the guest's `serio` → `input` → `evdev` path produces the events Android
  expects. **No guest modification.**

Android-x86 2.2 renders a guest pointer; on this image dragging the green lock
upward unlocks to the Launcher, and the **Menu** key does as well. Because
mouse motion arrives over the relative PS/2 protocol, the host tracks the
guest pointer from its initial position (framebuffer centre, 512×384) and maps
the host pointer's window-local position back into guest framebuffer coordinates
before computing the delta to inject. Injection only begins after Android has
drawn its UI; early packets would otherwise be consumed by the kernel before
`EventHub` opens `event0`, leaving a constant pointer offset. Large deltas are
split into multiple 127-unit PS/2 packets without clamping so fast pointer
movement stays synchronised.

### 5.1 Network

The guest kernel has all common Ethernet drivers as modules (`e1000`,
`pcnet32`, `8139too`, `ne2k-pci`). The network is **opt-in**: `./start.sh
--network` sets `FROYO_NET=1`, which appends `froyo_net=1` to the kernel
command line; the VMM only spawns `slirp4netns` and the initrd only loads
`ne2k-pci`/starts `dhcpcd` when that flag is present. By default the VMM
exposes the NIC PCI function but no backend is started and the guest does not
load the driver.

When enabled, the VMM exposes a **Realtek RTL8029 /
NE2000-compatible PCI function** at `00:03.0` (`10ec:8029`, 32-byte PIO BAR0
initially at `0xC100`, PIRQ C → IRQ11). `froyo-vmm/src/nic.rs` emulates the
DP8390 register set (page 0/1/2, remote DMA read/write port at `+0x10`, reset
port at `+0x1f` with ISR.RST, 16 KiB packet ring at pages `0x40..0x7f`, TX/RX
and RDC/PTX/PRX interrupt bits). `ne2k-pci.ko` + `8390.ko` load at boot and
bind `eth0`.

The host side (`froyo-vmm/src/net.rs`) creates a `SOCK_DGRAM` Unix socketpair
and spawns `slirp4netns --netns-type=tapfd 3` with one end inherited as fd 3.
No root, TAP or bridge configuration is needed. Ethernet frames move between
the NE2000 ring and `slirp4netns`, which provides the usual user-mode network
`10.0.2.0/24`: DHCP `10.0.2.15`, gateway `10.0.2.2`, DNS `10.0.2.3`, NAT to
host TCP/UDP/ICMP. `scripts/initrd-init` loads `ne2k-pci` and appends an init.rc
service to start Android's disabled `dhcpcd` plus a small script that copies
`dhcp.eth0.dns1/2` into `net.dns1/2` (Froyo's resolver reads those properties).
Verified from the guest: DHCP, ICMP to `1.1.1.1`, DNS resolution and HTTP/TCP
via netcat.

With `./start.sh --adb` (`froyo_adb=1` on the kernel command line), the initrd
appends `setprop service.adb.tcp.port 5555` + `start adbd` to init.rc, and the
VMM starts `slirp4netns` with `--api-socket` and sends an `add_hostfwd` request
for `tcp 127.0.0.1:5555 → 10.0.2.15:5555`. Host `adb connect 127.0.0.1:5555`
then yields a root shell (Android 2.2 `adbd` predates RSA authentication; the
forward is bound to localhost only).

---

## 6. Storage strategy

Emulate an **Intel PIIX (82371SB/PIIX4) IDE controller** (primary/secondary PCI
IDE, ports `0x1F0–0x3F7`, `0x376` control) exposing one **ATAPI CD-ROM** drive.
The CD-ROM serves the ISO's filesystem via simple PIO packet commands
(`TEST UNIT READY`, `READ CAPACITY`, `READ(10)`, `INQUIRY`, `GET CONFIGURATION`,
`MODE SENSE`, `READ TOC`, `PLAY`-no-op, etc. — just enough for the Linux
`sr_mod`/ATAPI driver). The ISO bytes are read by `froyo-iso` and served
sector-by-sector.

Because `ATA_PIIX`, `BLK_DEV_SR`, `SCSI`, `BLK_DEV_SD` are all built into the
guest kernel, `/dev/sr0` appears with **no module loading** and the init script's
device scan succeeds. This keeps the guest image byte-for-byte unmodified.

---

## 7. Debug console

`SERIAL_8250=y` + `SERIAL_8250_CONSOLE=y`: we expose a 16500 UART at the legacy
ISA address (`0x3F8`) via `KVM_EXIT_IO`, wired to the host (initially a log file
/ stdout, later optionally an X11 terminal). Kernel `console=ttyS0` can be added
to the command line to get early boot logs out of the guest — invaluable for
bringing up the boot protocol and vesafb.

---

## 8. Crate responsibilities

| Crate | Role | Dependencies |
|---|---|---|
| `froyo-kvm` | safe-ish wrapper over the raw KVM ABI: `Kvm`, `Vm`, `Vcpu`, `VcpuExit` | `libc`, `thiserror` |
| `froyo-iso` | ISO 9660 + Rock Ridge reader; extract `/kernel`, `/initrd.img`, `/ramdisk.img`, `/system.sfs`; El Torito catalog | (std only, for now) |
| `froyo-boot` | Linux x86 boot protocol 2.10: build the zero page / `boot_params`, load setup+kernel+initrd, lay out low memory, embed the mini VESA BIOS stub | `froyo-kvm` |
| `froyo-vmm` | the machine: guest RAM map, device emulation (PIIX IDE+ATAPI, i8042, NE2000, shared FB, 8250), network backend, the `KVM_RUN` dispatch loop | `froyo-kvm`, `froyo-iso`, `froyo-boot`, `libc` |
| `froyo-x11` | maximized X11 window, scaled framebuffer blit, absolute pointer/mouse/keyboard capture (libX11 FFI) | `libc` |
| `froyo` | binary: CLI, wiring, X11 loop, key mapping, `--selftest`, `--boot`, optional `--network` / `--adb` via environment | all of the above |

---

## 9. Known limitations & notes

- **No persistent storage.** `/data`, `/cache` and `/sdcard` are tmpfs (RAM);
  `/system` is the read-only `system.img` embedded in `initrd.img`. Everything
  is wiped when the VM exits.
- **Performance.** A single vCPU runs Android's software renderer; the X11 blit
  and scaling share the VMM thread at ~30 fps. The optimisations identified are
  MIT-SHM (`XShmPutImage`), dirty-rectangle blits, and decoupling input polling
  from rendering.
- **Network/ADB are opt-in.** They require `slirp4netns` on the host and are
  enabled by `./start.sh --network` / `--adb`. `adbd` from Android 2.2 has no
  RSA authentication, so the host forward is bound to `127.0.0.1` only.
- **Old guest.** Android 2.2 / kernel 2.6.35 is unmaintained and has known
  vulnerabilities; use the VM offline-by-default for experiments only.
- **IDE hard disk path unused.** Secondary-channel IDE is emulated, but
  `sd_mod` is not loaded/built-in and `/dev/sda` is not used (Android boots from
  the CD-ROM/initrd).
- **32-bit guest on 64-bit KVM.** Supported via the 32-bit-compatible
  protected-mode subset of `sregs`; verified in M1 selftest and by the full boot.

---

## 10. Milestones → commits

| Milestone | Commit theme | Deliverable |
|---|---|---|
| M1 | structure/KVM | workspace + `froyo-kvm` bindings + selftest binary |
| M2 | boot | `froyo-iso` reader + `froyo-boot` protocol 2.10 + kernel reaches userspace |
| M3 | boot/disque | PIIX IDE + ATAPI CD-ROM, `/dev/sr0`, live system mounts |
| M4 | framebuffer/X11 | mini VESA BIOS + shared FB + vesafb + X11 window shows Android |
| M5 | entrée souris/clavier | i8042 PS/2 mouse + clavier, X11 input, déverrouillage Menu → Launcher |
| M6 | intégration | end-to-end launcher, maximized X11 UI, optional NE2000/slirp4netns network + root ADB, screenshots & docs |