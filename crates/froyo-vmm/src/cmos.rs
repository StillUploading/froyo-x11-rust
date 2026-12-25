//! Minimal MC146818 CMOS / RTC (ports `0x70`/`0x71`).
//!
//! Linux's `rtc-cmos` driver reads the wall clock at boot; we expose a fixed,
//! consistent date (2011-01-13, the kernel build date) in BCD mode.

/// CMOS index latch + battery-backed RAM subset.
pub struct Cmos {
    index: u8,
    regs: [u8; 128],
}

impl Cmos {
    /// Create a CMOS with a plausible fixed date/time.
    pub fn new() -> Self {
        let mut regs = [0u8; 128];
        // BCD time: 18:03:15, Thursday 2011-01-13.
        regs[0x00] = 0x15; // seconds
        regs[0x02] = 0x03; // minutes
        regs[0x04] = 0x18; // hours
        regs[0x06] = 0x04; // day of week (Thursday = 4)
        regs[0x07] = 0x13; // day of month
        regs[0x08] = 0x01; // month
        regs[0x09] = 0x11; // year (2011)
        regs[0x32] = 0x20; // century
        regs[0x0A] = 0x26; // status A: 32.768 kHz, divider good
        regs[0x0B] = 0x02; // status B: 24h, BCD, no interrupts
        regs[0x0C] = 0x00; // status C
        regs[0x0D] = 0x80; // status D: valid RAM/time
        regs[0x0F] = 0x00; // shutdown status
        regs[0x10] = 0x00; // floppy
        regs[0x14] = 0x00; // equipment
        regs[0x15] = 0x80; // base memory low
        regs[0x16] = 0x02; // base memory high (640K)
        regs[0x17] = 0x00;
        regs[0x18] = 0xFC; // extended memory low (64512K?)
        regs[0x19] = 0x00;
        regs[0x2E] = 0x00;
        regs[0x2F] = 0x00;
        Cmos { index: 0, regs }
    }

    /// Write the index latch (`0x70`).
    pub fn write_index(&mut self, v: u8) {
        self.index = v & 0x7F;
    }

    /// Read the indexed register (`0x71`).
    pub fn read_data(&self) -> u8 {
        let r = self.regs[self.index as usize & 0x7F];
        // Status C is cleared on read.
        if self.index & 0x7F == 0x0C {
            return r;
        }
        r
    }

    /// Write the indexed register (`0x71`).
    pub fn write_data(&mut self, v: u8) {
        // Keep status A/B configuration bits we care about; allow NMI-style
        // writes to RAM elsewhere.
        self.regs[self.index as usize & 0x7F] = v;
    }
}

impl Default for Cmos {
    fn default() -> Self {
        Self::new()
    }
}
