//! PCI configuration space (CAM / mechanism #1: ports `0xCF8`/`0xCFC`).
//!
//! Only the handful of functions Linux needs are exposed:
//!
//! | BDF    | Device            | ID          | Notes                              |
//! |--------|-------------------|-------------|------------------------------------|
//! | 00:00.0| i440FX host bridge| 8086:1237   | no BARs                            |
//! | 00:01.0| PIIX3 ISA bridge  | 8086:7000   | multifunction (header type 0x80)   |
//! | 00:01.1| PIIX3 IDE         | 8086:7010   | legacy mode, BMIDE BAR4 = 0xC000   |
//! | 00:02.0| VGA controller    | 1234:1111   | BAR0 = LFB at 0x3000_0000 (8 MiB)  |
//! | 00:03.0| NE2000 NIC        | 10ec:8029   | BAR0 = 32-byte I/O window, IRQ11   |
//!
//! Everything else reads as `0xFFFFFFFF` (no device).

/// One emulated PCI function's 256-byte configuration space.
struct Function {
    dev: u8,
    func: u8,
    cfg: [u8; 256],
}

/// PCI root: config address latch + the emulated functions.
pub struct PciConfig {
    addr: u32,
    functions: Vec<Function>,
    /// Bus-master IDE BAR (we accept writes and ignore them).
    pub bmide_base: u16,
    /// VGA LFB BAR base (memory space), or 0 when not yet programmed by the guest.
    pub vga_base: u32,
    /// NE2000 I/O BAR base (port space).
    pub nic_base: u16,
}

fn put16(buf: &mut [u8; 256], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

fn put32(buf: &mut [u8; 256], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

fn header(
    vendor: u16,
    device: u16,
    class: u8,
    subclass: u8,
    progif: u8,
    rev: u8,
    header_type: u8,
) -> [u8; 256] {
    let mut c = [0u8; 256];
    put16(&mut c, 0x00, vendor);
    put16(&mut c, 0x02, device);
    // Command: I/O + memory space on; status: fast back-to-back capable.
    put16(&mut c, 0x04, 0x0007);
    put16(&mut c, 0x06, 0x0280);
    c[0x08] = rev;
    c[0x09] = progif;
    c[0x0A] = subclass;
    c[0x0B] = class;
    c[0x0E] = header_type;
    // Interrupt line / pin defaults.
    c[0x3C] = 0;
    c[0x3D] = 0;
    c
}

/// Size in bytes of an implemented IDE BAR (I/O space), or `None` when the
/// register is reserved/unimplemented (reads as zero, ignores writes).
fn ide_bar_size(dev: u8, func: u8, reg: usize) -> Option<u32> {
    if dev != 1 || func != 1 {
        return None;
    }
    match reg {
        0x10 | 0x18 => Some(8),  // primary/secondary command block
        0x14 | 0x1C => Some(4),  // primary/secondary control block
        0x20 => Some(16),        // bus-master IDE
        _ => None,
    }
}

/// Size in bytes of the VGA controller's BAR0 (memory space), or `None` when
/// the register is not a VGA BAR.  The LFB is 8 MiB at 0x3000_0000, so the BAR
/// alignment is 8 MiB.
fn vga_bar_size(dev: u8, func: u8, reg: usize) -> Option<u32> {
    if dev != 2 || func != 0 {
        return None;
    }
    if reg == 0x10 {
        Some(0x0080_0000) // 8 MiB
    } else {
        None
    }
}

/// Size in bytes of the NE2000's BAR0 (I/O space).
fn nic_bar_size(dev: u8, func: u8, reg: usize) -> Option<u32> {
    if dev == 3 && func == 0 && reg == 0x10 {
        Some(0x20)
    } else {
        None
    }
}

fn cfg_dword(f: &Function, reg: usize) -> u32 {
    u32::from_le_bytes(f.cfg[reg..reg + 4].try_into().unwrap())
}

fn read_bar_dword(f: &Function, reg: usize) -> u32 {
    // IDE BARs (I/O space) and the VGA BAR0 (memory space) keep their
    // programmed base; everything else reads as zero.
    if ide_bar_size(f.dev, f.func, reg).is_some()
        || vga_bar_size(f.dev, f.func, reg).is_some()
        || nic_bar_size(f.dev, f.func, reg).is_some()
    {
        cfg_dword(f, reg)
    } else {
        0
    }
}

impl PciConfig {
    /// Build the emulated PCI topology.
    pub fn new() -> Self {
        // 00:00.0 — i440FX host bridge (also covers PIIX3 ISA at 00:01.0).
        let host = header(0x8086, 0x1237, 0x06, 0x00, 0x00, 0x02, 0x00);

        // 00:01.0 — PIIX3 ISA bridge, multifunction.
        let mut isa = header(0x8086, 0x7000, 0x06, 0x01, 0x00, 0x02, 0x80);
        isa[0x3D] = 0x00;
        // PIRQ router registers (0x60..0x63): route PIRQ A..D to IRQ 9..12.
        isa[0x60] = 0x09;
        isa[0x61] = 0x0A;
        isa[0x62] = 0x0B;
        isa[0x63] = 0x0C;

        // 00:01.1 — PIIX3 IDE (82371SB), legacy mode.
        let mut ide = header(0x8086, 0x7010, 0x01, 0x01, 0x80, 0x02, 0x00);
        put32(&mut ide, 0x10, 0x0000_01F1); // BAR0: primary command block
        put32(&mut ide, 0x14, 0x0000_03F5); // BAR1: primary control block
        put32(&mut ide, 0x18, 0x0000_0171); // BAR2: secondary command block
        put32(&mut ide, 0x1C, 0x0000_0375); // BAR3: secondary control block
        put32(&mut ide, 0x20, 0x0000_C001); // BAR4: bus-master IDE (I/O)
        put16(&mut ide, 0x2C, 0x8086); // subsystem vendor
        put16(&mut ide, 0x2E, 0x0000); // subsystem id
        ide[0x3C] = 14; // interrupt line (legacy IRQ14)
        ide[0x3D] = 0x01; // interrupt pin INTA#
        // PIIX3 IDE enable bits live at 0x41 bit 7 (primary) and 0x43 bit 7
        // (secondary).  libata's piix_pata_prereset() returns -ENOENT and the
        // EH disables the port when these are clear.
        ide[0x41] = 0x80;
        ide[0x43] = 0x80;

        // 00:02.0 — VGA compatible controller (Cirrus Logic compatible).
        // BAR0 points at the shared-memory LFB (0x3000_0000, 8 MiB).
        let mut vga = header(0x1234, 0x1111, 0x03, 0x00, 0x00, 0x02, 0x00);
        put32(&mut vga, 0x10, 0x3000_0000); // BAR0: LFB (memory space, bit 0 = 0)
        put16(&mut vga, 0x2C, 0x1234); // subsystem vendor
        put16(&mut vga, 0x2E, 0x1111); // subsystem id
        vga[0x3C] = 9;  // interrupt line (IRQ9)
        vga[0x3D] = 0x01; // interrupt pin INTA#

        // 00:03.0 — Realtek RTL8029 / NE2000-compatible NIC (I/O PIO only).
        let mut nic = header(0x10ec, 0x8029, 0x02, 0x00, 0x00, 0x00, 0x00);
        put32(&mut nic, 0x10, 0x0000_C101); // BAR0: 32-byte I/O window at 0xC100
        put16(&mut nic, 0x2C, 0x10ec); // subsystem vendor
        put16(&mut nic, 0x2E, 0x8029); // subsystem id
        nic[0x3C] = 11; // interrupt line (IRQ11)
        nic[0x3D] = 0x02; // interrupt pin INTC# (PIRQ C routed to IRQ11 above)

        PciConfig {
            addr: 0,
            functions: vec![
                Function { dev: 0, func: 0, cfg: host },
                Function { dev: 1, func: 0, cfg: isa },
                Function { dev: 1, func: 1, cfg: ide },
                Function { dev: 2, func: 0, cfg: vga },
                Function { dev: 3, func: 0, cfg: nic },
            ],
            bmide_base: 0xC000,
            vga_base: 0x3000_0000,
            nic_base: 0xC100,
        }
    }

    fn find(&self, bus: u8, dev: u8, func: u8) -> Option<&Function> {
        if bus != 0 {
            return None;
        }
        self.functions
            .iter()
            .find(|f| f.dev == dev && f.func == func)
    }

    /// Handle an `OUT` to `0xCF8..=0xCFB` (address latch).
    pub fn write_addr(&mut self, value: u32) {
        self.addr = value;
    }

    /// Handle an `OUT` / `IN` to `0xCFC..=0xCFF` (config data).
    ///
    /// Returns the read value for `IN`; writes update the config space.
    pub fn access_data(&mut self, write: bool, size: u8, lane: u8, value: u32) -> u32 {
        let enable = self.addr & 0x8000_0000 != 0;
        let bus = ((self.addr >> 16) & 0xFF) as u8;
        let dev = ((self.addr >> 11) & 0x1F) as u8;
        let func = ((self.addr >> 8) & 0x07) as u8;
        // Mechanism #1 selects the register with `CF8[7:2]`; the byte lane
        // comes from the data-port offset (`CFC + (reg & 3)`).  Linux always
        // writes an aligned register to CF8 and then accesses `CFC + lane`,
        // so deriving the lane from the address latch would lose the offset.
        let reg = (self.addr & 0xFC) as usize;
        let lane = (lane & 3) as usize;
        if !enable || reg + 4 > 256 {
            return 0xFFFF_FFFF;
        }
        let Some(f) = self.functions.iter_mut().find(|f| bus == 0 && f.dev == dev && f.func == func)
        else {
            return 0xFFFF_FFFF;
        };
        if write {
            // BARs and the expansion ROM BAR are special: unimplemented ones
            // ignore writes and read as zero; implemented IDE BARs are sized
            // and keep their programmed base.
            let bar_region = (0x10..=0x27).contains(&reg) || reg == 0x30;
            if bar_region {
                // VGA BAR0 is memory space (bit 0 = 0); IDE BARs are I/O space
                // (bit 0 = 1).  Handle them separately.
                if let Some(bar_size) = vga_bar_size(f.dev, f.func, reg) {
                    if size == 4 && lane == 0 {
                        let base = value & !(bar_size - 1);
                        f.cfg[reg..reg + 4].copy_from_slice(&base.to_le_bytes());
                        self.vga_base = base;
                    }
                    return 0;
                }
                if let Some(bar_size) = ide_bar_size(f.dev, f.func, reg) {
                    if size == 4 && lane == 0 {
                        let base = (value & !(bar_size - 1)) | 1;
                        f.cfg[reg..reg + 4].copy_from_slice(&base.to_le_bytes());
                        if reg == 0x20 {
                            self.bmide_base = (base & 0xFFF0) as u16;
                        }
                    }
                    return 0;
                }
                if let Some(bar_size) = nic_bar_size(f.dev, f.func, reg) {
                    if size == 4 && lane == 0 {
                        let base = (value & !(bar_size - 1)) | 1;
                        f.cfg[reg..reg + 4].copy_from_slice(&base.to_le_bytes());
                        self.nic_base = (base & 0xFFE0) as u16;
                    }
                    return 0;
                }
                return 0;
            }
            let bytes = value.to_le_bytes();
            let n = (size as usize).min(4);
            // Only the byte lanes selected by the register offset are written.
            for i in 0..n {
                if lane + i < 4 && reg + lane + i < 256 {
                    f.cfg[reg + lane + i] = bytes[i];
                }
            }
            0
        } else {
            let bar_region = (0x10..=0x27).contains(&reg) || reg == 0x30;
            let dword = if bar_region {
                read_bar_dword(f, reg)
            } else {
                cfg_dword(f, reg)
            };
            let shifted = dword >> (lane * 8);
            match size {
                1 => shifted & 0xFF,
                2 => shifted & 0xFFFF,
                _ => shifted,
            }
        }
    }
}

impl Default for PciConfig {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_host_bridge_and_piix_ide() {
        let mut pci = PciConfig::new();
        // Bus 0 dev 0 fn 0
        pci.write_addr(0x8000_0000);
        assert_eq!(pci.access_data(false, 4, 0, 0), 0x1237_8086);
        // Bus 0 dev 1 fn 1 (IDE)
        pci.write_addr(0x8000_0000 | (1 << 11) | (1 << 8));
        assert_eq!(pci.access_data(false, 4, 0, 0), 0x7010_8086);
        // Linux writes the aligned dword address and selects the lane through
        // the data port: device ID lives at CFC+2 (latch already 0x...900).
        pci.write_addr(0x8000_0000 | (1 << 11) | (1 << 8));
        assert_eq!(pci.access_data(false, 2, 2, 0), 0x7010);
        // class/subclass/progif dword at 0x08
        pci.write_addr(0x8000_0000 | (1 << 11) | (1 << 8) | 0x08);
        assert_eq!(pci.access_data(false, 4, 0, 0), 0x0101_8002);
        // subclass/class word at lane 2 must be 0x0101, not the low word.
        assert_eq!(pci.access_data(false, 2, 2, 0), 0x0101);
        // NIC at 00:03.0
        pci.write_addr(0x8000_0000 | (3 << 11));
        assert_eq!(pci.access_data(false, 4, 0, 0), 0x8029_10ec);
        // absent function (dev 4 is empty)
        pci.write_addr(0x8000_0000 | (4 << 11));
        assert_eq!(pci.access_data(false, 4, 0, 0), 0xFFFF_FFFF);
    }

    #[test]
    fn bar_writes_round_trip() {
        let mut pci = PciConfig::new();
        let addr = 0x8000_0000 | (1 << 11) | (1 << 8) | 0x20;
        pci.write_addr(addr);
        pci.access_data(true, 4, 0, 0xC001);
        assert_eq!(pci.bmide_base, 0xC000);
        assert_eq!(pci.access_data(false, 4, 0, 0), 0xC001);
    }
}
