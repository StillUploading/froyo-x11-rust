//! # froyo-iso
//!
//! ISO 9660 (+ Rock Ridge) reader specialized for the Android-x86 reference
//! image (`android-x86-2.2-generic.iso`).
//!
//! ## Planned responsibilities (milestone M2)
//!
//! - parse the Primary Volume Descriptor and the Rock Ridge suffix records;
//! - walk the directory tree and extract, by path:
//!   - `/kernel`      (bzImage, boot protocol 2.10, 32-bit)
//!   - `/initrd.img`  (gzip'd cpio: busybox init + media detection)
//!   - `/ramdisk.img` (gzip'd cpio: Android `/init`, `init.rc`, …)
//!   - `/system.sfs`  (squashfs → `system.img`, the `/system` tree)
//! - read the El Torito boot catalog (documentation value, and a fallback
//!   boot path via `isolinux.bin` if direct kernel boot proves fiddly);
//! - serve ISO sectors for the emulated ATAPI CD-ROM (milestone M3).
//!
//! No public API yet — it lands with milestone M2. Pure `std`, no deps.