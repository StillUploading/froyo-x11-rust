//! NE2000 / RTL8029-compatible PCI Ethernet controller.
//!
//! Linux's `ne2k-pci` driver only needs the DP8390 register set, remote DMA
//! port at `base + 0x10` and the 16 KiB packet buffer. Frames are handed to
//! and taken from the `NetBackend` by [`Machine`](crate::Machine).

use std::collections::VecDeque;

/// PCI interrupt line used by the emulated NIC (PIRQ C -> IRQ11).
pub const IRQ_NIC: u32 = 11;

const PAGE0: u8 = 0;
const PAGE1: u8 = 1;
const PAGE2: u8 = 2;

macro_rules! trace {
    ($nic:ident, $($arg:tt)*) => {
        if $nic.trace && $nic.trace_left > 0 {
            $nic.trace_left -= 1;
            eprintln!("[nic] {}", format_args!($($arg)*));
        }
    };
}

pub struct Ne2000 {
    mem: Vec<u8>,
    cr: u8,
    pstart: u8,
    pstop: u8,
    bnry: u8,
    curr: u8,
    tpsr: u8,
    tbcr: u16,
    tsr: u8,
    isr: u8,
    imr: u8,
    rcr: u8,
    tcr: u8,
    dcr: u8,
    par: [u8; 6],
    mar: [u8; 8],
    rsar: u16,
    rbcr: u16,
    dma_addr: u16,
    dma_rem: u16,
    tx: VecDeque<Vec<u8>>,
    irq: Option<u32>,
    trace: bool,
    trace_left: u32,
}

impl Ne2000 {
    pub fn new() -> Self {
        let mut nic = Self {
            mem: vec![0; 16384],
            cr: 0x21, // STOP | NODMA, page 0
            pstart: 0x46,
            pstop: 0x80,
            bnry: 0x46,
            curr: 0x46,
            tpsr: 0x40,
            tbcr: 0,
            tsr: 0,
            isr: 0,
            imr: 0,
            rcr: 0,
            tcr: 0,
            dcr: 0,
            par: [0x52, 0x55, 0x0a, 0x00, 0x02, 0x0f],
            mar: [0; 8],
            rsar: 0,
            rbcr: 0,
            dma_addr: 0,
            dma_rem: 0,
            tx: VecDeque::new(),
            irq: None,
            trace: std::env::var_os("FROYO_NIC_TRACE").is_some(),
            trace_left: 200,
        };
        // NE2000 PROM: the first six bytes are the station address; the
        // ne2k-pci probe reads 32 bytes via remote DMA from address 0.
        nic.mem[..6].copy_from_slice(&nic.par);
        nic
    }

    fn dma_mode(&self) -> u8 {
        self.cr & 0x18
    }

    fn finish_dma(&mut self) {
        self.cr &= !0x18;
        self.isr |= 0x40; // RDC: remote DMA complete
        trace!(self, "dma complete isr={:#x}", self.isr);
    }

    fn raise_irq(&mut self) {
        if (self.isr & self.imr) != 0 {
            self.irq = Some(IRQ_NIC);
        }
    }

    fn start_tx(&mut self) {
        let len = self.tbcr as usize;
        let start = ((self.tpsr as usize) << 8) & 0x3fff;
        self.cr &= !0x04;
        if len < 14 || len > 1514 {
            self.tsr = 0x02; // TX abort
            self.isr |= 0x08; // TXE
            self.raise_irq();
        trace!(self, "tx bad len={len}");
            return;
        }
        let mut frame = Vec::with_capacity(len);
        for i in 0..len {
            frame.push(self.mem[(start + i) & 0x3fff]);
        }
        self.tsr = 0x01; // packet transmitted without error
        self.isr |= 0x02; // PTX
        self.raise_irq();
        trace!(self, "tx len={len} dst={:02x?}", &frame[..6.min(frame.len())]);
        self.tx.push_back(frame);
    }

    fn write_cr(&mut self, value: u8) {
        let old = self.cr;
        self.cr = value;
        if value & 0x04 != 0 && old & 0x04 == 0 {
            self.start_tx();
        }
        if (value & 0x18) != 0 && (old & 0x18) != (value & 0x18) {
            self.dma_addr = self.rsar & 0x3fff;
            self.dma_rem = self.rbcr;
        trace!(self, "dma start mode={:#x} addr={:#x} len={}", value & 0x18, self.dma_addr, self.dma_rem);
        } else if (value & 0x18) != 0 && (old & 0x18) == 0 {
            self.dma_addr = self.rsar & 0x3fff;
            self.dma_rem = self.rbcr;
        }
    }

    fn page(&self) -> u8 {
        (self.cr >> 6) & 3
    }

    pub fn read(&mut self, off: u8, size: u8) -> u32 {
        let off = off & 0x1f;
        if off == 0x1f {
            // NE2000 reset port (read side is a no-op).
            return 0;
        }
        if off >= 0x10 {
            let mut v = 0u32;
            for i in 0..size.min(4) {
                let b = self.dma_read_byte();
                v |= (b as u32) << (8 * i);
            }
        trace!(self, "in data -> {v:#x} mode={:#x} rem={} cr={:#x}", self.dma_mode(), self.dma_rem, self.cr);
            return v;
        }
        let mut v = 0u32;
        for i in 0..size.min(4) {
            let b = self.read_reg(off.wrapping_add(i));
            v |= (b as u32) << (8 * i);
        }
        v
    }

    fn read_reg(&self, off: u8) -> u8 {
        let page = self.page();
        match page {
            PAGE0 => match off {
                0x00 => self.cr,
                0x01 => self.pstart,
                0x02 => self.pstop,
                0x03 => self.bnry,
                0x04 => self.tsr,
                0x05 => 0, // NCR
                0x06 => 0, // FIFO
                0x07 => self.isr,
                0x08 => self.rsar as u8,
                0x09 => (self.rsar >> 8) as u8,
                0x0a => self.rbcr as u8,
                0x0b => (self.rbcr >> 8) as u8,
                0x0c => self.rcr,
                0x0d => self.tcr,
                0x0e => self.dcr,
                0x0f => self.imr,
                _ => 0xff,
            },
            PAGE1 => match off {
                0x00 => self.cr,
                0x01..=0x06 => self.par[(off - 1) as usize],
                0x07 => self.curr,
                0x08..=0x0f => self.mar[(off - 8) as usize],
                _ => 0xff,
            },
            PAGE2 => match off {
                0x00 => self.cr,
                0x01 => self.pstart,
                0x02 => self.pstop,
                0x03 => self.bnry,
                0x04 => self.tsr,
                0x07 => self.curr,
                0x0c => self.rcr,
                0x0d => self.tcr,
                0x0e => self.dcr,
                0x0f => self.imr,
                _ => 0,
            },
            _ => 0,
        }
    }

    fn dma_read_byte(&mut self) -> u8 {
        if self.dma_mode() != 0x08 || self.dma_rem == 0 {
            return 0;
        }
        let b = self.mem[(self.dma_addr as usize) & 0x3fff];
        self.dma_addr = self.dma_addr.wrapping_add(1);
        self.dma_rem -= 1;
        if self.dma_rem == 0 {
            self.finish_dma();
        }
        b
    }

    pub fn write(&mut self, off: u8, size: u8, value: u32) {
        let off = off & 0x1f;
        if off == 0x1f {
            // Hardware reset: ISR.RST stays set until acknowledged.
            self.cr = 0x21;
            self.isr = 0x80;
            self.imr = 0;
            self.dma_rem = 0;
            self.dma_addr = 0;
            self.tx.clear();
            self.irq = None;
            trace!(self, "reset (isr=0x80)");
            return;
        }
        if off >= 0x10 {
            for i in 0..size.min(4) {
                let b = ((value >> (8 * i)) & 0xff) as u8;
                self.dma_write_byte(b);
            }
        trace!(self, "out data {value:#x} mode={:#x} rem={} cr={:#x}", self.dma_mode(), self.dma_rem, self.cr);
            return;
        }
        if size <= 1 {
            self.write_reg(off, value as u8);
        } else {
            for i in 0..size.min(4) {
                let b = ((value >> (8 * i)) & 0xff) as u8;
                self.write_reg(off.wrapping_add(i), b);
            }
        }
    }

    fn dma_write_byte(&mut self, b: u8) {
        if self.dma_mode() != 0x10 || self.dma_rem == 0 {
            return;
        }
        self.mem[(self.dma_addr as usize) & 0x3fff] = b;
        self.dma_addr = self.dma_addr.wrapping_add(1);
        self.dma_rem -= 1;
        if self.dma_rem == 0 {
            self.finish_dma();
        }
    }

    fn write_reg(&mut self, off: u8, value: u8) {
        let page = self.page();
        if off == 0 {
        trace!(self, "CR <- {value:#x} (old {:#x})", self.cr);
            self.write_cr(value);
            return;
        }
        match page {
            PAGE0 | PAGE2 => match off {
                0x01 => self.pstart = value,
                0x02 => self.pstop = value,
                0x03 => self.bnry = value,
                0x04 => self.tpsr = value,
                0x05 => self.tbcr = (self.tbcr & 0xff00) | value as u16,
                0x06 => self.tbcr = (self.tbcr & 0x00ff) | ((value as u16) << 8),
                0x07 => {
                    self.isr &= !value;
        trace!(self, "ISR clear {value:#x} -> {:#x}", self.isr);
                }
                0x08 => self.rsar = (self.rsar & 0xff00) | value as u16,
                0x09 => self.rsar = (self.rsar & 0x00ff) | ((value as u16) << 8),
                0x0a => self.rbcr = (self.rbcr & 0xff00) | value as u16,
                0x0b => self.rbcr = (self.rbcr & 0x00ff) | ((value as u16) << 8),
                0x0c => self.rcr = value,
                0x0d => self.tcr = value,
                0x0e => self.dcr = value,
                0x0f => {
                    self.imr = value;
                    self.raise_irq();
                }
                _ => {}
            },
            PAGE1 => match off {
                0x01..=0x06 => self.par[(off - 1) as usize] = value,
                0x07 => self.curr = value,
                0x08..=0x0f => self.mar[(off - 8) as usize] = value,
                _ => {}
            },
            _ => {}
        }
    }

    /// Write a received Ethernet frame into the NE2000 receive ring and
    /// raise IRQ11 if the driver enabled receive interrupts.
    pub fn receive(&mut self, frame: &[u8]) {
        if frame.len() < 14 || frame.len() > 1514 {
            return;
        }
        // Driver in STOP state: don't deliver yet.
        if self.cr & 0x01 != 0 {
            return;
        }
        let pstart = if (0x40..0x80).contains(&self.pstart) { self.pstart } else { 0x46 };
        let pstop = if self.pstop > pstart && self.pstop <= 0x80 { self.pstop } else { 0x80 };
        let mut curr = self.curr;
        if curr < pstart || curr >= pstop {
            curr = pstart;
        }
        let total = frame.len() + 4;
        let pages = ((total + 255) / 256) as usize;
        let ring_pages = (pstop - pstart) as usize;
        let mut next_page = curr as usize + pages;
        if next_page >= pstop as usize {
            next_page = pstart as usize + (next_page - pstop as usize) % ring_pages;
        }
        let next = next_page as u8;

        let mut packet = Vec::with_capacity(total);
        packet.push(0x01); // status: RXOK
        packet.push(next); // next page pointer
        packet.push(total as u8);
        packet.push((total >> 8) as u8);
        packet.extend_from_slice(frame);

        for (i, &b) in packet.iter().enumerate() {
            let page_off = i / 256;
            let within = i % 256;
            let mut page = curr as usize + page_off;
            if page >= pstop as usize {
                page = pstart as usize + (page - pstop as usize) % ring_pages;
            }
            let addr = ((page as u16) << 8) | within as u16;
            self.mem[(addr & 0x3fff) as usize] = b;
        }
        self.curr = next;
        self.isr |= 0x01; // PRX
        self.raise_irq();
        trace!(self, "rx len={} curr={curr:#x}->{next:#x} isr={:#x}", frame.len(), self.isr);
    }

    pub fn take_tx(&mut self) -> Option<Vec<u8>> {
        self.tx.pop_front()
    }

    pub fn take_irq(&mut self) -> Option<u32> {
        self.irq.take()
    }
}

impl Default for Ne2000 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_dma_write_and_tx() {
        let mut nic = Ne2000::new();
        nic.cr = 0x22; // START | NODMA page0
        // Remote DMA write 20 bytes at 0x4000 (page 0x40).
        nic.rsar = 0x4000;
        nic.rbcr = 20;
        nic.write_reg(0x08, 0x00);
        nic.write_reg(0x09, 0x40);
        nic.write_reg(0x0a, 20);
        nic.write_reg(0x0b, 0);
        nic.write_cr(0x22 | 0x10);
        let frame = [0xaa; 20];
        for chunk in frame.chunks(2) {
            let v = chunk[0] as u32 | ((chunk.get(1).copied().unwrap_or(0) as u32) << 8);
            nic.write(0x10, 2, v);
        }
        assert_eq!(nic.cr & 0x18, 0);
        nic.tpsr = 0x40;
        nic.tbcr = 20;
        nic.imr = 0x02;
        nic.write_cr(0x22 | 0x04);
        assert_eq!(nic.take_tx().unwrap(), frame);
        assert_eq!(nic.take_irq(), Some(IRQ_NIC));
    }

    #[test]
    fn receive_ring_and_remote_dma_read() {
        let mut nic = Ne2000::new();
        nic.pstart = 0x46;
        nic.pstop = 0x80;
        nic.curr = 0x46;
        nic.cr = 0x22;
        nic.imr = 0x01;
        let frame = [0x55u8; 60];
        nic.receive(&frame);
        assert_eq!(nic.take_irq(), Some(IRQ_NIC));
        let mut out = [0u8; 64];
        for (i, b) in out.iter_mut().enumerate() {
            *b = nic.mem[(0x4600 + i) & 0x3fff];
        }
        assert_eq!(out[0], 0x01); // RXOK status
        assert_eq!(out[1], 0x47); // next page
        assert_eq!(u16::from_le_bytes([out[2], out[3]]), 64);
        assert_eq!(&out[4..], &frame);
    }
}
