//! Emulated IDE hard disk (ATA, not ATAPI) on the secondary channel (`0x170`).
//!
//! Serves a raw disk image file (e.g. `system.img` ext2, extracted from
//! `system.sfs`). The guest's `libata` + `ext2` drivers mount it directly,
//! bypassing the squashfs+loop corruption that blocks M6.
//!
//! ## Implemented ATA commands
//!
//! `IDENTIFY DEVICE (0xEC)`, `READ SECTORS (0x20)`, `WRITE SECTORS (0x30)`,
//! `SET FEATURES (0xEF)`, `SET MULTIPLE (0xC6)`, `DEVICE RESET (0x08)`.
//! Everything else returns ABORTED.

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
    /// Data-in buffer for READ SECTORS.
    pub(crate) data: Vec<u8>,
    pub(crate) pos: usize,
    /// Pending IRQ15 edge.
    pub(crate) irq_pending: bool,
}

impl Hdd {
    /// Create a hard disk from a raw image file.
    pub fn new(path: &str) -> std::io::Result<Self> {
        let mut f = File::open(path)?;
        let mut image = Vec::new();
        f.read_to_end(&mut image)?;
        let sectors = image.len() as u64 / SEC_SIZE;
        eprintln!("[hdd] loaded {} sectors ({} bytes)", sectors, image.len());
        Ok(Hdd {
            image,
            sectors,
            sector_count: 0,
            lba_low: 0,
            lba_mid: 0,
            lba_high: 0,
            dev_head: 0,
            status: ST_READY,
            data: Vec::new(),
            pos: 0,
            irq_pending: false,
        })
    }

    fn raise_irq(&mut self) {
        self.irq_pending = true;
    }

    fn good_no_data(&mut self) {
        self.status = ST_READY;
        self.sector_count = 0x01;
        self.raise_irq();
    }

    fn good_data(&mut self, data: Vec<u8>) {
        let n = data.len().min(0xFFFE);
        self.data = data[..n].to_vec();
        self.status = ST_READY | ST_DRQ;
        self.sector_count = 0x02;
        self.lba_low = (n & 0xFF) as u8;
        self.lba_mid = ((n >> 8) & 0xFF) as u8;
        self.pos = 0;
        self.raise_irq();
    }

    /// Read a byte from the secondary command block register `reg`.
    pub(crate) fn read_cmd(&mut self, reg: u16) -> u8 {
        match reg {
            0 => {
                // Data register (16-bit usually, but byte reads work).
                let mut out = 0u32;
                for i in 0..2 {
                    let b = self.data.get(self.pos + i).copied().unwrap_or(0);
                    out |= (b as u32) << (8 * i);
                }
                self.pos += 2;
                if self.pos >= self.data.len() {
                    self.status = ST_READY;
                    self.sector_count = 0x01;
                    self.data.clear();
                    self.pos = 0;
                    self.raise_irq();
                }
                out as u8
            }
            1 => 0, // error
            2 => self.sector_count,
            3 => self.lba_low,
            4 => self.lba_mid,
            5 => self.lba_high,
            6 => self.dev_head,
            7 => self.status,
            _ => 0xFF,
        }
    }

    /// Write to the secondary command block register `reg`.
    pub(crate) fn write_cmd(&mut self, reg: u16, value: u8) {
        match reg {
            1 => { /* features */ }
            2 => self.sector_count = value,
            3 => self.lba_low = value,
            4 => self.lba_mid = value,
            5 => self.lba_high = value,
            6 => self.dev_head = value,
            7 => self.write_command(value),
            _ => {}
        }
    }

    fn write_command(&mut self, cmd: u8) {
        match cmd {
            0xEC => {
                // IDENTIFY DEVICE: return 512 bytes of identify data.
                let mut ident = vec![0u8; 512];
                // Word 0: general configuration (ATA device, not ATAPI)
                ident[0..2].copy_from_slice(&0x0040u16.to_le_bytes());
                // Words 1-9: serial number (ASCII)
                // Word 49: capabilities
                ident[98..100].copy_from_slice(&0x0300u16.to_le_bytes()); // LBA + IORDY
                // Words 54-58: current geometry
                ident[108..110].copy_from_slice(&16384u16.to_le_bytes()); // cylinders
                ident[110..112].copy_from_slice(&16u16.to_le_bytes());   // heads
                ident[112..114].copy_from_slice(&63u16.to_le_bytes());   // sectors/track
                // Words 60-61: total user addressable sectors (LBA)
                let total = self.sectors as u32;
                ident[120..124].copy_from_slice(&total.to_le_bytes());
                // Word 83: multiple sector setting
                ident[166..168].copy_from_slice(&0x0400u16.to_le_bytes());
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
                    self.status = ST_READY | ST_ERR;
                    self.raise_irq();
                    return;
                }
                let data = self.image[start as usize..(start + len as u64) as usize].to_vec();
                self.good_data(data);
            }
            0x30 => {
                // WRITE SECTORS: accept but ignore (read-only disk).
                self.good_no_data();
            }
            0xEF | 0xC6 => {
                // SET FEATURES / SET MULTIPLE: no-op, success.
                self.good_no_data();
            }
            0x08 => {
                // DEVICE RESET.
                self.status = ST_READY;
                self.raise_irq();
            }
            _ => {
                // Unknown command: abort.
                self.status = ST_READY | ST_ERR;
                self.raise_irq();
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
        let mut hdd = Hdd {
            image: image.clone(),
            sectors: image.len() as u64 / SEC_SIZE,
            sector_count: 0,
            lba_low: 0,
            lba_mid: 0,
            lba_high: 0,
            dev_head: 0,
            status: ST_READY,
            data: Vec::new(),
            pos: 0,
            irq_pending: false,
        };

        // IDENTIFY DEVICE
        hdd.write_command(0xEC);
        assert_eq!(hdd.status & ST_DRQ, ST_DRQ);
        let mut ident = Vec::new();
        while hdd.status & ST_DRQ != 0 {
            ident.push(hdd.read_cmd(0));
        }
        assert_eq!(ident.len(), 512);
        assert_eq!(u16::from_le_bytes([ident[0], ident[1]]), 0x0040);

        // READ SECTORS: LBA 0, 1 sector (512 bytes)
        hdd.sector_count = 1;
        hdd.lba_low = 0;
        hdd.lba_mid = 0;
        hdd.lba_high = 0;
        hdd.dev_head = 0;
        hdd.write_command(0x20);
        assert_eq!(hdd.status & ST_DRQ, ST_DRQ);
        let mut data = Vec::new();
        while hdd.status & ST_DRQ != 0 {
            data.push(hdd.read_cmd(0));
        }
        assert_eq!(data.len(), 512);
        assert_eq!(data, image[..512]);
    }
}
