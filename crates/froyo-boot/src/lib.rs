//! # froyo-boot
//!
//! Brings the guest kernel up from cold: implements the **Linux x86 boot
//! protocol 2.10** used by `2.6.35.7-android-x86+`.
//!
//! ## Planned responsibilities (milestones M2 / M4)
//!
//! - build the zero page (`struct boot_params`): setup header, screen info,
//!   command line, initrd location per protocol 2.10;
//! - lay out low memory: IVT, BDA/EBDA, the big-real-mode area the kernel's
//!   `video.c` uses, and the **mini VESA BIOS** (`int 10h` stub) that points
//!   vesafb at the shared-memory linear framebuffer;
//! - load the bzImage setup sectors + protected-mode kernel + initrd at the
//!   addresses the decompressor expects, and produce the initial vCPU state
//!   (registers/segment state) to enter the kernel.
//!
//! The exact zero-page / big-real-mode addresses are pinned down by
//! disassembling the kernel's decompressor (see `docs/ARCHITECTURE.md` §9).
//!
//! No public API yet — it lands with milestone M2. Pure `std`, no deps.