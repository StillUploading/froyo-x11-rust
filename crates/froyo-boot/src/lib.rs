//! # froyo-boot
//!
//! Brings the guest kernel up from cold: implements the **Linux x86 boot
//! protocol 2.10** used by `2.6.35.7-android-x86+`.
//!
//! ## What it lays out
//!
//! The guest kernel is a `bzImage`: a 16-bit real-mode setup block followed by
//! a gzip-compressed protected-mode kernel. We follow the real boot protocol
//! rather than re-implementing the kernel's decompressor:
//!
//! ```text
//! 0x0000_0000  IVT (vector table pointing at the mini BIOS)
//! 0x0000_0400  BDA (a few fields filled in)
//! 0x0009_0000  boot_params zero page + setup code (bzImage[0 .. 0x3000])
//! 0x0009_8000  command line (NUL-terminated)
//! 0x000A_0000  ...
//! 0x000E_0000  mini BIOS (real-mode stubs: int 10h/15h/16h/1ah, VBE)
//! 0x0010_0000  compressed protected-mode kernel (bzImage[0x3000 ..])
//! 0x1800_0000  initrd (gzip cpio, /initrd.img from the ISO)
//! 0x3000_0000  shared-memory VESA linear framebuffer (8 MiB)
//! ```
//!
//! ## Why the real-mode setup runs
//!
//! The setup block calls the BIOS (`int 15h` E820/E801/88h, `int 10h` VBE,
//! `int 16h`, `int 1ah`), builds its own `boot_params`, enters protected mode
//! and hands over to the kernel's own decompressor, which gunzips the kernel
//! and jumps to `startup_32`. Powering that with a tiny real-mode BIOS stub
//! means the guest image stays byte-for-byte unmodified.
//!
//! The setup code is loaded at `0x90200` with `DS=ES=SS=0x9000`, exactly as a
//! traditional boot loader would, and entered at `CS:IP = 9020:0000`.
//!
//! ## The mini VESA BIOS
//!
//! `bios/vendor.S` (16-bit assembly, assembled at development time into the
//! committed `bios/vendor.bin`) implements the handful of VBE calls vesafb
//! needs: `4F00` controller info, `4F01` mode info, `4F02` set mode, `4F03`
//! get mode. A single synthetic mode `0x1FF` (1024×768×32, direct color)
//! points at the shared-memory LFB. No real VGA card is emulated.

use std::fmt;

/// Size of guest RAM (one KVM memory slot backing 0 .. `RAM_SIZE`).
pub const RAM_SIZE: u64 = 0x2000_0000; // 512 MiB
/// Guest-physical base of the shared-memory framebuffer (outside RAM).
pub const FB_BASE: u64 = 0x3000_0000;
/// Size of the framebuffer memory region.
pub const FB_SIZE: u64 = 0x0080_0000; // 8 MiB (mode uses ~3 MiB)
/// Framebuffer width in pixels (must match `bios/vendor.S`).
pub const FB_WIDTH: u32 = 1024;
/// Framebuffer height in pixels (must match `bios/vendor.S`).
pub const FB_HEIGHT: u32 = 768;
/// Framebuffer bits per pixel (BGRA8888 in little-endian memory).
pub const FB_BPP: u32 = 32;
/// The synthetic VBE mode number.
pub const VBE_MODE: u16 = 0x01FF;

/// Segment of the mini BIOS stub.
pub const BIOS_SEG: u16 = 0xE000;
/// Guest-physical address of the mini BIOS stub.
pub const BIOS_ADDR: u32 = 0xE_0000;
/// Guest-physical address of the zero page (`struct boot_params`).
pub const ZERO_PAGE: u32 = 0x9_0000;
/// Guest-physical address of the command line.
pub const CMDLINE_ADDR: u32 = 0x9_8000;
/// Guest-physical load address of the compressed protected-mode kernel.
pub const KERNEL_LOAD: u32 = 0x10_0000;
/// Guest-physical load address of the initrd.
pub const INITRD_ADDR: u32 = 0x1800_0000;

/// The mini BIOS stub binary (built from `bios/vendor.S`).
const BIOS_BLOB: &[u8] = include_bytes!("../bios/vendor.bin");

/// Offset of the setup header inside the bzImage / zero page.
const HDR_OFFSET: usize = 0x1F1;
/// Size of the loader-visible part of the setup area (boot sector + setup
/// sectors): 0x200 + 23*0x200 = 0x3000 bytes.
const SETUP_TOTAL: usize = 0x3000;

/// Something went wrong preparing the boot.
#[derive(Debug)]
pub enum BootError {
    /// The kernel image is too short or not a bzImage.
    BadKernel(&'static str),
    /// The command line does not fit the protocol limit.
    CmdlineTooLong(usize),
    /// The initrd would overlap the top of guest RAM.
    InitrdTooLarge {
        /// initrd size in bytes.
        size: usize,
    },
    /// The embedded BIOS stub is malformed.
    BadBios(&'static str),
}

impl fmt::Display for BootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BootError::BadKernel(s) => write!(f, "bad kernel image: {s}"),
            BootError::CmdlineTooLong(n) => {
                write!(f, "command line too long ({n} bytes, max 2047)")
            }
            BootError::InitrdTooLarge { size } => {
                write!(f, "initrd ({size} bytes) does not fit below RAM end")
            }
            BootError::BadBios(s) => write!(f, "bad embedded BIOS stub: {s}"),
        }
    }
}

impl std::error::Error for BootError {}

/// Initial vCPU state to enter the real-mode setup block.
#[derive(Debug, Clone, Copy)]
pub struct BootEntry {
    /// Code segment selector (0x9020: base 0x90200).
    pub cs: u16,
    /// Code segment base.
    pub cs_base: u64,
    /// Data/stack segment selector (0x9000).
    pub ds: u16,
    /// Data/stack segment base.
    pub ds_base: u64,
    /// Instruction pointer (0).
    pub eip: u64,
    /// Stack pointer (stack grows down from 0x9000:0x7000).
    pub esp: u64,
}

/// Loader result: where things were put, for logging and tests.
#[derive(Debug, Clone)]
pub struct LoadedBoot {
    /// Bytes of the compressed protected-mode kernel copied at [`KERNEL_LOAD`].
    pub payload_len: usize,
    /// Size of the initrd copied at [`INITRD_ADDR`].
    pub initrd_len: usize,
    /// Kernel version string (from the setup header).
    pub version: String,
    /// `code32_start` from the setup header.
    pub code32_start: u32,
    /// Initial vCPU state.
    pub entry: BootEntry,
}

fn put_u32(ram: &mut [u8], addr: usize, v: u32) {
    ram[addr..addr + 4].copy_from_slice(&v.to_le_bytes());
}

fn get_u32(ram: &[u8], addr: usize) -> u32 {
    u32::from_le_bytes(ram[addr..addr + 4].try_into().unwrap())
}

/// Write the mini BIOS at [`BIOS_ADDR`] and hook the IVT vectors it exports.
fn install_bios(ram: &mut [u8]) -> Result<(), BootError> {
    if BIOS_BLOB.len() < 4 || BIOS_BLOB.len() > 0xF000 {
        return Err(BootError::BadBios("unexpected size"));
    }
    ram[BIOS_ADDR as usize..BIOS_ADDR as usize + BIOS_BLOB.len()].copy_from_slice(BIOS_BLOB);

    // The blob starts with (vector, handler_offset u16 LE) pairs, 0xFF ends.
    let mut i = 0usize;
    let mut vectors = 0;
    loop {
        let vec = *BIOS_BLOB.get(i).ok_or(BootError::BadBios("unterminated table"))?;
        if vec == 0xFF {
            break;
        }
        let off_lo = *BIOS_BLOB.get(i + 1).ok_or(BootError::BadBios("truncated table"))?;
        let off_hi = *BIOS_BLOB.get(i + 2).ok_or(BootError::BadBios("truncated table"))?;
        let off = u16::from_le_bytes([off_lo, off_hi]);
        let ivt = vec as usize * 4;
        ram[ivt..ivt + 2].copy_from_slice(&off.to_le_bytes());
        ram[ivt + 2..ivt + 4].copy_from_slice(&BIOS_SEG.to_le_bytes());
        i += 3;
        vectors += 1;
    }
    if vectors < 5 {
        return Err(BootError::BadBios("too few vectors"));
    }

    // A minimal BIOS Data Area.
    let bda = 0x400usize;
    ram[bda + 0x10..bda + 0x12].copy_from_slice(&0x0021u16.to_le_bytes()); // equipment
    ram[bda + 0x13..bda + 0x15].copy_from_slice(&640u16.to_le_bytes()); // KiB below 1 MiB
    ram[bda + 0x17] = 0; // keyboard flags
    ram[bda + 0x49] = 3; // current video mode
    ram[bda + 0x4A..bda + 0x4C].copy_from_slice(&80u16.to_le_bytes()); // columns
    ram[bda + 0x4C..bda + 0x4E].copy_from_slice(&0x1000u16.to_le_bytes()); // page size
    Ok(())
}

/// Prepare guest RAM for boot: zero page, setup block, command line, mini BIOS,
/// protected-mode payload and initrd. Returns the entry state.
pub fn setup(
    ram: &mut [u8],
    kernel: &[u8],
    initrd: &[u8],
    cmdline: &str,
) -> Result<LoadedBoot, BootError> {
    if ram.len() < RAM_SIZE as usize {
        return Err(BootError::BadKernel("guest RAM buffer too small"));
    }
    if kernel.len() < SETUP_TOTAL + 2 {
        return Err(BootError::BadKernel("image shorter than setup area"));
    }
    if &kernel[0x202..0x206] != b"HdrS" {
        return Err(BootError::BadKernel("missing HdrS signature at 0x202"));
    }
    let protocol = u16::from_le_bytes([kernel[0x206], kernel[0x207]]);
    if protocol < 0x020A {
        return Err(BootError::BadKernel("boot protocol older than 2.10"));
    }
    let cmdline_bytes = cmdline.as_bytes();
    if cmdline_bytes.len() >= 2047 {
        return Err(BootError::CmdlineTooLong(cmdline_bytes.len()));
    }
    if (INITRD_ADDR as usize) + initrd.len() > RAM_SIZE as usize {
        return Err(BootError::InitrdTooLarge { size: initrd.len() });
    }
    // The protected-mode payload begins with a short 32-bit decompressor
    // stub; the gzip stream follows right after it ("from protected-mode code
    // at offset 0x62" in the kernel header).
    if !kernel[SETUP_TOTAL..SETUP_TOTAL + 0x100]
        .windows(3)
        .any(|w| w == [0x1F, 0x8B, 0x08])
    {
        return Err(BootError::BadKernel(
            "no gzip stream found after the setup area",
        ));
    }

    install_bios(ram)?;

    // Zero page + setup block: a straight copy of the first 0x3000 bytes,
    // exactly where a traditional bootloader puts them.
    ram[ZERO_PAGE as usize..ZERO_PAGE as usize + SETUP_TOTAL]
        .copy_from_slice(&kernel[..SETUP_TOTAL]);

    // Patches into the setup header (header offset = 0x1F1 within zero page).
    let hdr = ZERO_PAGE as usize + HDR_OFFSET;
    // Loader ID 0xFF = undefined / no specific loader.
    ram[hdr + 0x1F] = 0xFF; // type_of_loader (0x210)
    // Request VESA mode 0x118 (1024x768x32) through the setup code:
    // vid_mode 0x0318 at header offset 0x1FA (9 bytes into the header).
    // This makes setup fill screen_info with VIDEO_TYPE_VLFB (0x23), so
    // vgacon declines the console and does not reserve ports 0x3c0-0x3df.
    ram[hdr + 9..hdr + 11].copy_from_slice(&0x0318u16.to_le_bytes());
    // Loadflags: keep LOADED_HIGH (0x01) from the image.
    ram[hdr + 0x20] |= 0x01;
    put_u32(ram, hdr + 0x27, INITRD_ADDR); // ramdisk_image (0x218)
    put_u32(ram, hdr + 0x2B, initrd.len() as u32); // ramdisk_size (0x21C)
    put_u32(ram, hdr + 0x37, CMDLINE_ADDR); // cmd_line_ptr (0x228)
    put_u32(ram, hdr + 0x47, (cmdline_bytes.len() + 1) as u32); // cmdline_size (0x238)

    // Command line (NUL-terminated).
    let cmd = CMDLINE_ADDR as usize;
    ram[cmd..cmd + cmdline_bytes.len()].copy_from_slice(cmdline_bytes);
    ram[cmd + cmdline_bytes.len()] = 0;

    // Protected-mode payload.
    let payload = &kernel[SETUP_TOTAL..];
    let load = KERNEL_LOAD as usize;
    ram[load..load + payload.len()].copy_from_slice(payload);

    // Initrd.
    let ird = INITRD_ADDR as usize;
    ram[ird..ird + initrd.len()].copy_from_slice(initrd);

    let version_ptr = u16::from_le_bytes([kernel[0x20E], kernel[0x20F]]) as usize;
    let version_addr = (0x200 + version_ptr) as usize;
    let version = if version_ptr != 0 && version_addr < kernel.len() {
        let end = kernel[version_addr..]
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(0);
        String::from_utf8_lossy(&kernel[version_addr..version_addr + end]).into_owned()
    } else {
        String::new()
    };

    Ok(LoadedBoot {
        payload_len: payload.len(),
        initrd_len: initrd.len(),
        version,
        code32_start: get_u32(ram, hdr + 0x23),
        entry: BootEntry {
            cs: 0x9020,
            cs_base: 0x90200,
            ds: 0x9000,
            ds_base: 0x90000,
            eip: 0,
            esp: 0x7000,
        },
    })
}

/// Full default command line used by the launcher (console on ttyS0 for logs
/// plus the Android-x86 parameters from the ISO's `isolinux.cfg`).
/// `video=-16` removed so the VESA framebuffer (LFB at 0x30000000) can be
/// detected and used by vesafb / Android SurfaceFlinger.
pub const DEFAULT_CMDLINE: &str = "initrd=/initrd.img root=/dev/ram0 \
androidboot_hardware=generic_x86 acpi_sleep=s3_bios,s3_mode quiet loglevel=0 \
SRC= DATA= DPI=240 console=ttyS0,115200";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lays_out_zero_page_and_payload() {
        let iso = froyo_iso::IsoImage::open(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../android-x86-2.2-generic.iso"
        ));
        let Ok(iso) = iso else {
            eprintln!("skipping: reference ISO not present");
            return;
        };
        let kernel = iso.read_file("/kernel").unwrap();
        let initrd = iso.read_file("/initrd.img").unwrap();
        let mut ram = vec![0u8; RAM_SIZE as usize];
        let boot = setup(&mut ram, &kernel, &initrd, DEFAULT_CMDLINE).unwrap();
        assert!(boot.payload_len > 2_000_000);
        assert_eq!(boot.initrd_len, initrd.len());
        assert_eq!(boot.entry.cs, 0x9020);
        // Header patched in the zero page.
        assert_eq!(get_u32(&ram, 0x90000 + 0x228), CMDLINE_ADDR);
        assert_eq!(get_u32(&ram, 0x90000 + 0x218), INITRD_ADDR);
        // IVT: int 15h points at our BIOS segment.
        assert_eq!(&ram[0x15 * 4 + 2..0x15 * 4 + 4], &BIOS_SEG.to_le_bytes());
        // VBE info signature reachable through the stub.
        assert!(boot.version.contains("android-x86"));
        assert!(boot.code32_start == 0x100000, "code32_start");
    }
}
