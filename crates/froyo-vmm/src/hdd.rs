//! Emulated IDE hard disk (ATA, not ATAPI) on the secondary channel (`0x170`).
//!
//! Serves a raw disk image file (e.g. `system.img` ext2, extracted from
//! `system.sfs`). The guest's `libata` + `ext2` drivers mount it directly,
//! bypassing the squashfs+loop corruption that blocks M6.
//!
//! ## Implemented ATA commands
//!
//! `IDENTIFY DEVICE (0xEC)`, `READ SECTORS (0x20)`, `WRITE SECTORS (0x30)`,
//! `SET FEATURES (0xEF)`, `SET MULTIPLE (0xC6)`, `DEVICE RESET (0x08)`,
//! `READ NATIVE MAX ADDRESS (0xF8)`, `EXECUTE DEVICE DIAGNOSTIC (0x90)`.
//! Everything else returns ABORTED.
//!
//! ## Protocol
//!
//! Follows the ATA task-file protocol: after a command is written to the
//! command register, BSY is raised briefly, then cleared and DRQ/IRQ set
//! when data is ready. This lets libata detect the device and probe it.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

const SEC_SIZE: u64 = 512;

const ST_ERR: u8 = 0x01;
const ST_DRQ: u8 = 0x08;
const ST_DSC: u8 = 0x10;
const ST_DRDY: u8 = 0x40;
const ST_BSY: u8 = 0x80;

const ST_READY: u8 = ST_DRDY | ST_DSC;

/// IRQ used by the secondary IDE channel.
pub const HDD_IRQ: u32 = 15;

/// Device control register (0x376) bits.
const DEVCTL_SRST: u8 = 0x04; // software reset
const DEVCTL_NIEN: u8 = 0x02; // disable interrupts

/// Verbose tracing (enabled by `FROYO_HDD_TRACE`).
const TRACE_ENV: &str = "FROYO_HDD_TRACE";

/// Emulated IDE hard disk on the secondary channel.
pub struct Hdd {
    /// Disk image bytes (loaded entirely in memory).
    pub(crate) image: Vec<u8>,
    /// Total sectors.
    pub(crate) sectors: u64,
    /// Task-file registers.
    pub(crate) sector_count: u8,
    pub(crate) lba_low: u8,
    pub(crate) lba_mid: u8,
    pub(crate) lba_high: u8,
    pub(crate) dev_head: u8,
    pub(crate) status: u8,
    /// Device control register (alternate status / device control, 0x376).
    pub(crate) devctl: u8,
    /// Data-in buffer for READ SECTORS / IDENTIFY.
    pub(crate) data: Vec<u8>,
    pub(crate) pos: usize,
    /// Pending IRQ15 edge.
    pub(crate) irq_pending: bool,
    /// Busy phase: after a command, we stay BSY for one status poll.
    pub(crate) busy: bool,
    /// Verbose tracing.
    pub(crate) trace: bool,
}

impl Hdd {
    /// Create a hard disk from a raw image file.
    pub fn new(path: &str) -> std::io::Result<Self> {
        let mut f = File::open(path)?;
        let mut image = Vec::new();
        f.read_to_end(&mut image)?;
        let sectors = image.len() as u64 / SEC_SIZE;
        eprintln!("[hdd] loaded {} sectors ({} bytes)", sectors, image.len());
        Ok(Self::with_sectors(image, sectors))
    }

    fn with_sectors(image: Vec<u8>, sectors: u64) -> Self {
        // ATA device signature after reset (error=0x01, sector_count=0x01,
        // lba_low=0x01, lba_mid=0x00, lba_high=0x00).
        let trace = std::env::var_os(TRACE_ENV).is_some();
        Self {
            image,
            sectors,
            sector_count: 0x01,
            lba_low: 0x01,
            lba_mid: 0x00,
            lba_high: 0x00,
            dev_head: 0xA0, // LBA mode, device 0
            status: ST_READY,
            devctl: 0x00,
            data: Vec::new(),
            pos: 0,
            irq_pending: false,
            busy: false,
            trace,
        }
    }

    fn raise_irq(&mut self) {
        if self.devctl & DEVCTL_NIEN == 0 {
            self.irq_pending = true;
        }
    }

    fn clear_irq(&mut self) {
        self.irq_pending = false;
    }

    /// Enter BSY phase: next status read returns BSY, then clears it.
    fn set_busy(&mut self) {
        self.status = ST_BSY;
        self.busy = true;
    }

    /// Complete a command with no data: clear BSY, set READY, IRQ.
    fn good_no_data(&mut self) {
        self.status = ST_READY;
        self.sector_count = 0x01;
        self.lba_mid = 0x00;
        self.lba_high = 0x00;
        self.busy = false;
        self.raise_irq();
    }

    /// Complete a command with data: clear BSY, set READY+DRQ, IRQ.
    fn good_data(&mut self, data: Vec<u8>) {
        self.data = data;
        self.status = ST_READY | ST_DRQ;
        self.pos = 0;
        self.busy = false;
        self.raise_irq();
    }

    /// Abort current command: set READY+ERR.
    fn abort(&mut self) {
        self.status = ST_READY | ST_ERR;
        self.sector_count = 0x01;
        self.busy = false;
        self.raise_irq();
    }

    /// Read `size` bytes (1/2/4) from the secondary command block register
    /// `reg`.  The data register streams 16-bit words (low byte first), so
    /// honour the access width like a real ATA PIO register.
    pub(crate) fn read_cmd(&mut self, reg: u16, size: u8) -> u32 {
        let val = match reg {
            0 => {
                let n = size.max(1) as usize;
                let mut out = 0u32;
                for i in 0..n {
                    let b = self.data.get(self.pos + i).copied().unwrap_or(0);
                    out |= (b as u32) << (8 * i);
                }
                self.pos += n;
                if self.pos >= self.data.len() {
                    // All data delivered: clear DRQ and raise completion IRQ.
                    self.status = ST_READY;
                    self.data.clear();
                    self.pos = 0;
                    self.raise_irq();
                }
                out
            }
            1 => 0, // error
            2 => self.sector_count as u32,
            3 => self.lba_low as u32,
            4 => self.lba_mid as u32,
            5 => self.lba_high as u32,
            6 => self.dev_head as u32,
            7 => {
                // Status register: reading it clears BSY if we were in busy phase.
                let s = self.status;
                if self.busy {
                    self.busy = false;
                    // After BSY, report DRQ if data is pending, else READY.
                    if self.status & ST_DRQ != 0 {
                        self.status = ST_READY | ST_DRQ;
                    } else {
                        self.status = ST_READY;
                    }
                }
                s as u32
            }
            _ => 0xFF,
        };
        if self.trace && reg != 7 {
            eprintln!(
                "[hdd] in{size} reg={reg} val={val:#x} status={:#x}",
                self.status
            );
        }
        val
    }

    /// Write `size` bytes to the secondary command block register `reg`.
    pub(crate) fn write_cmd(&mut self, reg: u16, size: u8, value: u32) {
        let value = value as u8;
        if self.trace {
            eprintln!("[hdd] out{size} reg={reg} val={value:#x}");
        }
        match reg {
            0 => { /* data-out not implemented (read-only disk) */ }
            1 => { /* features */ }
            2 => self.sector_count = value,
            3 => self.lba_low = value,
            4 => self.lba_mid = value,
            5 => self.lba_high = value,
            6 => {
                self.dev_head = value;
                // Device head bit 4 = LBA mode; bit 0-3 = drive number.
                // We only support drive 0.
            }
            7 => self.write_command(value),
            _ => {}
        }
    }

    /// Write to the device control register (0x376).
    pub(crate) fn write_devctl(&mut self, value: u8) {
        if self.trace {
            eprintln!("[hdd] devctl val={value:#x}");
        }
        let was_reset = self.devctl & DEVCTL_SRST != 0;
        self.devctl = value;
        if value & DEVCTL_SRST != 0 {
            // Software reset asserted: bring device to reset state.
            self.hard_reset();
        } else if was_reset {
            // Soft reset deasserted: present device signature.
            self.status = ST_READY;
            self.sector_count = 0x01;
            self.lba_low = 0x01;
            self.lba_mid = 0x00;
            self.lba_high = 0x00;
            self.raise_irq();
        }
    }

    fn hard_reset(&mut self) {
        self.error_signature();
        self.status = ST_READY;
        self.data.clear();
        self.pos = 0;
        self.busy = false;
        self.irq_pending = false;
    }

    fn error_signature(&mut self) {
        // ATA device signature after reset (error=0x01, sector_count=0x01,
        // lba_low=0x01, lba_mid=0x00, lba_high=0x00).
        self.sector_count = 0x01;
        self.lba_low = 0x01;
        self.lba_mid = 0x00;
        self.lba_high = 0x00;
        self.dev_head = 0xA0;
    }

    fn write_command(&mut self, cmd: u8) {
        match cmd {
             0xEC => {
                // IDENTIFY DEVICE: return 512 bytes of identify data.
                self.set_busy();
                let mut ident = vec![0u8; 512];
                let put = |ident: &mut Vec<u8>, word: usize, v: u16| {
                    ident[word * 2..word * 2 + 2].copy_from_slice(&v.to_le_bytes());
                };
                // Word 0: general configuration (ATA device, not removable)
                put(&mut ident, 0, 0x0040);
                // Words 1-9: serial number (ASCII, byte-swapped words)
                let serial = b"FROYO-HDD-0001  ";
                for (i, w) in serial.chunks(2).enumerate() {
                    ident[2 + i * 2] = w[1];
                    ident[3 + i * 2] = w[0];
                }
                // Words 23-26: firmware revision
                let fw = b"1.0     ";
                for (i, w) in fw.chunks(2).enumerate() {
                    ident[46 + i * 2] = w[1];
                    ident[47 + i * 2] = w[0];
                }
                // Words 27-46: model number
                let model = b"FROYO EMULATED HDD      ";
                for (i, w) in model.chunks(2).enumerate() {
                    ident[54 + i * 2] = w[1];
                    ident[55 + i * 2] = w[0];
                }
                // Word 47: max sectors per READ/WRITE MULTIPLE
                put(&mut ident, 47, 0x8000);
                // Word 49: capabilities (LBA, IORDY)
                put(&mut ident, 49, 0x0300);
                // Word 53: words 54-58, 64-70, 88 are valid
                put(&mut ident, 53, 0x0001);
                // Words 54-58: current CHS geometry
                put(&mut ident, 54, 16383);
                put(&mut ident, 55, 16);
                put(&mut ident, 56, 63);
                let chs = self.sectors.min(16383 * 16 * 63) as u32;
                put(&mut ident, 57, (chs & 0xFFFF) as u16);
                put(&mut ident, 58, (chs >> 16) as u16);
                // Word 59: multiple sector setting
                put(&mut ident, 59, 0x0101);
                // Words 60-61: total user addressable sectors (LBA28)
                let total = self.sectors.min(0x0FFF_FFFF) as u32;
                put(&mut ident, 60, (total & 0xFFFF) as u16);
                put(&mut ident, 61, (total >> 16) as u16);
                // Word 64: PIO modes supported (PIO 3/4)
                put(&mut ident, 64, 0x0003);
                // Word 80: major version (ATA-4)
                put(&mut ident, 80, 0x0020);
                // Word 82: command set supported (NOP? LBA is word 49)
                put(&mut ident, 82, 0x0000);
                // Word 87: command set enabled
                put(&mut ident, 87, 0x0000);
                // Word 88: UDMA modes (none)
                put(&mut ident, 88, 0x0000);
                self.good_data(ident);
            }
            0x20 => {
                // READ SECTORS with LBA.
                let lba = (self.lba_low as u64)
                    | ((self.lba_mid as u64) << 8)
                    | ((self.lba_high as u64) << 16);
                let count = self.sector_count as u64;
                let start = lba * SEC_SIZE;
                let len = (count * SEC_SIZE) as usize;
                if start + len as u64 > self.image.len() as u64 {
                    self.abort();
                    return;
                }
                self.set_busy();
                let data = self.image[start as usize..(start + len as u64) as usize].to_vec();
                self.good_data(data);
            }
            0x30 => {
                // WRITE SECTORS: accept but ignore (read-only disk).
                self.set_busy();
                self.good_no_data();
            }
            0xEF | 0xC6 => {
                // SET FEATURES / SET MULTIPLE: no-op, success.
                self.set_busy();
                self.good_no_data();
            }
            0x08 => {
                // DEVICE RESET.
                self.set_busy();
                self.good_no_data();
            }
            0x90 => {
                // EXECUTE DEVICE DIAGNOSTIC: pass.
                self.set_busy();
                self.good_no_data();
            }
            0xF8 => {
                // READ NATIVE MAX ADDRESS: report total sectors.
                let total = self.sectors as u32;
                self.lba_low = (total & 0xFF) as u8;
                self.lba_mid = ((total >> 8) & 0xFF) as u8;
                self.lba_high = ((total >> 16) & 0xFF) as u8;
                self.set_busy();
                self.good_no_data();
            }
            _ => {
                // Unknown command: abort.
                self.abort();
            }
        }
    }

    /// Take the pending IRQ, if any.
    pub(crate) fn take_irq(&mut self) -> Option<u32> {
        if self.irq_pending {
            self.irq_pending = false;
            Some(HDD_IRQ)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identify_and_read_sectors() {
        let image: Vec<u8> = (0..4096).map(|i| (i & 0xFF) as u8).collect();
        let mut hdd = Hdd::with_sectors(image.clone(), image.len() as u64 / SEC_SIZE);

        // IDENTIFY DEVICE (completes immediately with DRQ)
        hdd.write_command(0xEC);
        assert_eq!(hdd.status & ST_DRQ, ST_DRQ);
        let mut ident = Vec::new();
        while hdd.status & ST_DRQ != 0 {
            let w = hdd.read_cmd(0, 2);
            ident.extend_from_slice(&(w as u16).to_le_bytes());
        }
        assert_eq!(ident.len(), 512);
        assert_eq!(u16::from_le_bytes([ident[0], ident[1]]), 0x0040);

        // READ SECTORS: LBA 0, 1 sector (512 bytes)
        hdd.sector_count = 1;
        hdd.lba_low = 0;
        hdd.lba_mid = 0;
        hdd.lba_high = 0;
        hdd.write_command(0x20);
        assert_eq!(hdd.status & ST_DRQ, ST_DRQ);
        let mut data = Vec::new();
        while hdd.status & ST_DRQ != 0 {
            let w = hdd.read_cmd(0, 2);
            data.extend_from_slice(&(w as u16).to_le_bytes());
        }
        assert_eq!(data.len(), 512);
        assert_eq!(data, image[..512]);
    }

    #[test]
    fn soft_reset_presents_ata_signature() {
        let mut hdd = Hdd::with_sectors(vec![0u8; 1024], 2);
        // Simulate soft reset: assert then deassert
        hdd.write_devctl(DEVCTL_SRST);
        assert_eq!(hdd.status, ST_READY);
        assert_eq!(hdd.lba_mid, 0x00);
        assert_eq!(hdd.lba_high, 0x00);
        hdd.write_devctl(0x00);
        assert_eq!(hdd.lba_low, 0x01);
        assert_eq!(hdd.lba_mid, 0x00);
        assert_eq!(hdd.lba_high, 0x00);
        assert_eq!(hdd.sector_count, 0x01);
    }
}
