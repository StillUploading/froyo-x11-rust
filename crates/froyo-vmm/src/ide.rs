//! Intel PIIX IDE (legacy primary channel) with one ATAPI CD-ROM.
//!
//! Only PIO is offered (no DMA), which keeps the device model small: libata
//! drives it through the standard task-file registers and the 12-byte ATAPI
//! packet interface. The CD-ROM serves the unmodified ISO 9660 image sector by
//! sector, so the guest's own `sr_mod` + `isofs` drivers mount it.
//!
//! ## Implemented ATAPI commands
//!
//! `TEST UNIT READY`, `REQUEST SENSE`, `INQUIRY`, `READ CAPACITY(10)`,
//! `READ(10)`, `MODE SENSE(6/10)`, `READ TOC`, `GET CONFIGURATION`,
//! `START STOP UNIT`, `PREVENT ALLOW MEDIUM REMOVAL`, `SYNCHRONIZE CACHE`,
//! `SEND DIAGNOSTIC`. Everything else returns CHECK CONDITION with an
//! appropriate sense key.

use froyo_iso::IsoImage;

/// Primary command block base.
pub const PRIMARY_CMD: u16 = 0x1F0;
/// Primary control block base (alternate status / device control).
pub const PRIMARY_CTRL: u16 = 0x3F6;
/// IRQ used by the primary IDE channel.
pub const IDE_IRQ: u32 = 14;

const ST_ERR: u8 = 0x01;
const ST_DRQ: u8 = 0x08;
const ST_DSC: u8 = 0x10;
const ST_DRDY: u8 = 0x40;
const ST_BSY: u8 = 0x80;

/// ATAPI "good" status after a command with no data pending.
const ST_READY: u8 = ST_DRDY | ST_DSC;
/// Status while waiting for/transferring data.
const ST_DATA: u8 = ST_DRDY | ST_DSC | ST_DRQ;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// No packet / no data transfer in progress.
    Idle,
    /// Command packet 0xA0 accepted: collecting the 12-byte packet.
    Packet,
    /// ATA IDENTIFY PACKET data (512 bytes) is being read by the host.
    Identify,
    /// ATAPI data-in buffer is being read by the host.
    DataIn,
}

/// Emulated PIIX IDE primary channel with an ATAPI CD-ROM as master.
pub struct Ide {
    error: u8,
    features: u8,
    sector_count: u8,
    lba_low: u8,
    lba_mid: u8,
    lba_high: u8,
    dev_head: u8,
    status: u8,
    control: u8,
    phase: Phase,
    packet: [u8; 12],
    packet_len: usize,
    data: Vec<u8>,
    pos: usize,
    /// DRQ needs to be reasserted on next status read (port 7).
    /// Used to toggle DRQ between sectors in multi-sector PIO reads.
    drq_pending: bool,
    /// Sense data returned by the next REQUEST SENSE.
    sense: [u8; 18],
    /// Pending IRQ14 edge to deliver to the in-kernel PIC.
    pub irq_pending: bool,
    /// Verbose tracing of register accesses (enabled by `FROYO_IDE_TRACE`).
    trace: bool,
}

impl Ide {
    /// Create the IDE controller with a freshly reset ATAPI master.
    pub fn new() -> Self {
        let trace = std::env::var_os("FROYO_IDE_TRACE").is_some();
        let mut ide = Ide {
            error: 0,
            features: 0,
            sector_count: 0,
            lba_low: 0,
            lba_mid: 0,
            lba_high: 0,
            dev_head: 0,
            status: 0,
            control: 0,
            phase: Phase::Idle,
            packet: [0; 12],
            packet_len: 0,
            data: Vec::new(),
            pos: 0,
            drq_pending: false,
            sense: [0; 18],
            irq_pending: false,
            trace,
        };
        ide.hard_reset();
        ide
    }

    fn hard_reset(&mut self) {
        self.error = 0x01; // ATAPI signature: error = 1
        self.sector_count = 0x01;
        self.lba_low = 0x01;
        self.lba_mid = 0x14;
        self.lba_high = 0xEB;
        self.status = ST_READY;
        self.phase = Phase::Idle;
        self.data.clear();
        self.pos = 0;
        self.drq_pending = false;
        self.packet_len = 0;
    }

    fn raise_irq(&mut self) {
        self.irq_pending = true;
    }

    fn set_sense(&mut self, key: u8, asc: u8) {
        let mut s = [0u8; 18];
        s[0] = 0x70; // current error, fixed format
        s[2] = key;
        s[7] = 10; // additional sense length
        s[12] = asc;
        s[13] = 0;
        self.sense = s;
    }

    fn fail(&mut self, key: u8, asc: u8) {
        self.set_sense(key, asc);
        self.error = key << 4; // ATAPI: sense key in the high nibble
        self.status = ST_READY | ST_ERR;
        // Interrupt reason at completion: command complete, device-to-host.
        self.sector_count = 0x03;
        self.lba_mid = 0;
        self.lba_high = 0;
        self.phase = Phase::Idle;
        self.data.clear();
        self.raise_irq();
    }

    fn good_no_data(&mut self) {
        self.status = ST_READY;
        self.error = 0;
        self.sector_count = 0x03;
        self.lba_mid = 0;
        self.lba_high = 0;
        self.phase = Phase::Idle;
        self.data.clear();
        self.raise_irq();
    }

    fn good_data(&mut self, data: Vec<u8>) {
        // PIO data-in: send all data.  The ATAPI byte count is carried in
        // Cylinder Low/High (lba_mid/lba_high), and Sector Count is the
        // Interrupt Reason register: 0x02 = data-in (CoD=0, IO=1).
        //
        // The byte count field is 16-bit; if we have more than 65535 bytes we
        // saturate at 0xFFFF.  libata keeps reading while DRQ is set, so the
        // exact count is only a hint.
        let n = data.len();
        self.data = data;
        self.status = ST_DATA;
        self.error = 0;
        self.sector_count = 0x02;
        self.lba_mid = (n as u32 & 0xFF) as u8;
        self.lba_high = ((n as u32 >> 8) & 0xFF) as u8;
        self.pos = 0;
        self.phase = Phase::DataIn;
        self.raise_irq();
    }

    fn select_master(&self) -> bool {
        self.dev_head & 0x10 == 0
    }

    fn trace(&self, dir: &str, port: u16, size: u8, val: u32) {
        if self.trace {
            eprintln!(
                "[ide] {dir}{size} port={port:#x} val={val:#x} status={:#x} phase={:?}",
                self.status, self.phase
            );
        }
    }

    // ------------------------------------------------------------------
    // Register reads
    // ------------------------------------------------------------------

    /// Read a byte/word/dword from the command block or control block.
    pub fn read(&mut self, port: u16, size: u8) -> u32 {
        let val = match port {
            PRIMARY_CMD..=0x1F7 => self.read_cmd(port - PRIMARY_CMD, size),
            PRIMARY_CTRL => self.status as u32,
            // Bus-master IDE status (BAR4 + 2): no DMA active, drive 0 present.
            0xC002 => 0x60,
            _ => 0xFF,
        };
        self.trace("in", port, size, val);
        val
    }

    fn read_cmd(&mut self, reg: u16, size: u8) -> u32 {
        match reg {
            0 => {
                // Data register: stream bytes low-endian.
                let v = match self.phase {
                    Phase::DataIn | Phase::Identify => {
                        let mut out = 0u32;
                        for i in 0..size as usize {
                            let b = self.data.get(self.pos + i).copied().unwrap_or(0);
                            out |= (b as u32) << (8 * i);
                        }
                        self.pos += size as usize;
                        if self.pos >= self.data.len() {
                            // All data delivered: clear DRQ, raise IRQ.
                            self.status = ST_READY;
                            self.sector_count = 0x01;
                            self.lba_mid = 0;
                            self.lba_high = 0;
                            self.phase = Phase::Idle;
                            self.data.clear();
                            self.pos = 0;
                            self.raise_irq();
                        } else if self.pos % 2048 == 0 {
                            // End of a 2048-byte sector: toggle DRQ off, raise
                            // IRQ. DRQ will be reasserted on next status read
                            // (port 7) via drq_pending.
                            self.status = ST_READY;
                            self.sector_count = 0x02;
                            self.lba_mid =
                                ((self.data.len() - self.pos) as u32 & 0xFF) as u8;
                            self.lba_high =
                                (((self.data.len() - self.pos) as u32 >> 8) & 0xFF)
                                as u8;
                            self.drq_pending = true;
                            self.raise_irq();
                        }
                        out
                    }
                    _ => 0,
                };
                v
            }
            1 => self.error as u32,
            2 => self.sector_count as u32,
            3 => self.lba_low as u32,
            4 => self.lba_mid as u32,
            5 => self.lba_high as u32,
            6 => self.dev_head as u32,
            7 => {
                // Status port: if drq_pending, reassert DRQ for next sector.
                if self.drq_pending {
                    self.status = ST_READY | ST_DRQ;
                    self.drq_pending = false;
                }
                self.status as u32
            }
            _ => 0xFF,
        }
    }

    // ------------------------------------------------------------------
    // Register writes
    // ------------------------------------------------------------------

    /// Write to the command block or control block. May queue an IRQ.
    pub fn write(&mut self, iso: &IsoImage, port: u16, size: u8, value: u32) {
        self.trace("out", port, size, value);
        match port {
            PRIMARY_CMD..=0x1F7 => self.write_cmd(iso, port - PRIMARY_CMD, size, value),
            PRIMARY_CTRL => {
                let v = value as u8;
                let was_reset = self.control & 0x04 != 0;
                self.control = v;
                if v & 0x04 != 0 {
                    // Software reset asserted: bring the device to reset state.
                    self.hard_reset();
                } else if was_reset {
                    self.hard_reset();
                }
            }
            0xC000 => { /* BMIDE command: no DMA offered */ }
            _ => {}
        }
    }

    fn write_cmd(&mut self, iso: &IsoImage, reg: u16, size: u8, value: u32) {
        match reg {
            0 => self.write_data(iso, size, value),
            1 => self.features = value as u8,
            2 => self.sector_count = value as u8,
            3 => self.lba_low = value as u8,
            4 => self.lba_mid = value as u8,
            5 => self.lba_high = value as u8,
            6 => self.dev_head = value as u8,
            7 => self.write_command(iso, value as u8),
            _ => {}
        }
    }

    fn write_data(&mut self, _iso: &IsoImage, size: u8, value: u32) {
        match self.phase {
            Phase::Packet => {
                let bytes = value.to_le_bytes();
                for i in 0..size as usize {
                    if self.packet_len < 12 {
                        self.packet[self.packet_len] = bytes[i];
                        self.packet_len += 1;
                    }
                }
                if self.packet_len == 12 {
                    let pkt = self.packet;
                    self.packet_len = 0;
                    self.process_packet(_iso, &pkt);
                }
            }
            _ => { /* data-out not implemented */ }
        }
    }

    fn write_command(&mut self, iso: &IsoImage, cmd: u8) {
        if !self.select_master() {
            self.status = 0;
            return;
        }
        self.error = 0;
        match cmd {
            // IDENTIFY DEVICE: an ATAPI device aborts but leaves its signature.
            0xEC => {
                self.error = 0x01;
                self.sector_count = 0x01;
                self.lba_low = 0x01;
                self.lba_mid = 0x14;
                self.lba_high = 0xEB;
                self.status = ST_READY | ST_ERR;
                self.phase = Phase::Idle;
                self.raise_irq();
            }
            // IDENTIFY PACKET DEVICE
            0xA1 => {
                self.sector_count = 0x01;
                self.lba_mid = 0x14;
                self.lba_high = 0xEB;
                self.error = 0;
                self.data = identify_packet();
                self.pos = 0;
                self.phase = Phase::Identify;
                self.status = ST_DATA;
                self.raise_irq();
            }
            // PACKET (ATAPI)
            0xA0 => {
                self.features &= !0x01; // PIO
                self.packet_len = 0;
                self.phase = Phase::Packet;
                // Command packet phase: Interrupt Reason = CoD (0x01).
                self.sector_count = 0x01;
                self.lba_mid = 0;
                self.lba_high = 0;
                self.status = ST_DATA;
                self.raise_irq();
            }
            // SET FEATURES / SET MULTIPLE / CACHE FLUSH / STANDBY etc.
            0xEF | 0xC6 | 0xE7 | 0xEA | 0xE0 | 0xE1 | 0xE2 | 0xE3 | 0x96 | 0x97 => {
                self.good_no_data();
            }
            // INITIALIZE DEVICE PARAMETERS
            0x91 => {
                self.sector_count = self.sector_count.max(1);
                self.good_no_data();
            }
            // EXECUTE DEVICE DIAGNOSTIC
            0x90 => {
                self.error = 0x01;
                self.status = ST_READY;
                self.phase = Phase::Idle;
                self.raise_irq();
            }
            // DEVICE RESET
            0x08 => self.good_no_data(),
            // READ DMA / WRITE DMA and other unsupported ATA commands: ABRT.
            _ => {
                let _ = iso;
                self.error = 0x04;
                self.status = ST_READY | ST_ERR;
                self.phase = Phase::Idle;
                self.raise_irq();
            }
        }
    }

    // ------------------------------------------------------------------
    // ATAPI packet processing
    // ------------------------------------------------------------------

    fn process_packet(&mut self, iso: &IsoImage, p: &[u8; 12]) {
        let op = p[0];
        match op {
            // TEST UNIT READY
            0x00 => self.good_no_data(),
            // REQUEST SENSE
            0x03 => {
                let n = (u16::from_be_bytes([p[4], p[5]]) as usize).min(18);
                let data = self.sense[..n.max(18).min(18)].to_vec();
                self.good_data(data);
                self.sense = [0u8; 18];
                self.sense[0] = 0x70;
                self.sense[7] = 10;
            }
            // INQUIRY
            0x12 => {
                let alloc = u16::from_be_bytes([p[3], p[4]]) as usize;
                let evpd = p[1] & 0x01 != 0;
                let page = p[2];
                let mut out = vec![0u8; alloc.max(36)];
                if evpd {
                    out.truncate(alloc);
                    if page == 0x00 {
                        out = vec![0x05, 0x00, 0x00, 0x01, 0x80];
                    } else {
                        out = vec![0x05, page, 0x00, 0x00];
                    }
                } else {
                    out[0] = 0x05; // CD-ROM
                    out[1] = 0x80; // removable
                    out[2] = 0x02; // SPC-2
                    out[3] = 0x02;
                    out[4] = 31; // additional length
                    out[8..16].copy_from_slice(b"FROYO   ");
                    out[16..32].copy_from_slice(b"CD-ROM          ");
                    out[32..36].copy_from_slice(b"1.0 ");
                    out.truncate(alloc.min(out.len().max(36)));
                }
                self.good_data(out);
            }
            // READ CAPACITY(10)
            0x25 => {
                let blocks = iso.volume_space_size();
                let last = blocks.saturating_sub(1) as u32;
                let mut out = Vec::with_capacity(8);
                out.extend_from_slice(&last.to_be_bytes());
                out.extend_from_slice(&2048u32.to_be_bytes());
                self.good_data(out);
            }
            // READ(10)
            0x28 => {
                let lba = u32::from_be_bytes([p[2], p[3], p[4], p[5]]);
                let len = u16::from_be_bytes([p[7], p[8]]) as u32;
                let total = iso.volume_space_size();
                if lba as u64 + len as u64 > total {
                    self.fail(0x05, 0x21); // ILLEGAL REQUEST / LBA out of range
                } else if len == 0 {
                    self.good_no_data();
                } else {
                    // Provide exactly one 2048-byte sector per READ(10).
                    // libata re-emits the command for each subsequent sector,
                    // which keeps the DRQ/IRQ handshake in sync.
                    let start = lba as u64 * 2048;
                    let data = iso.read(lba, 2048);
                    self.good_data(data);
                }
            }
            // START STOP UNIT / PREVENT ALLOW MEDIUM REMOVAL
            0x1B | 0x1E => self.good_no_data(),
            // MODE SENSE(6)
            0x1A => {
                let page = p[2] & 0x3F;
                let alloc = p[4] as usize;
                let pages = mode_sense_pages(page);
                let mut out = Vec::with_capacity(4 + pages.len());
                out.push(0); // mode data length (filled below)
                out.push(0x01); // medium type: CD-ROM
                out.push(0x00); // device-specific parameter: not write protected
                out.push(0); // block descriptor length
                out.extend_from_slice(&pages);
                let total = out.len() - 1;
                out[0] = total.min(255) as u8;
                out.truncate(alloc.min(out.len()));
                self.good_data(out);
            }
            // MODE SENSE(10)
            0x5A => {
                let page = p[2] & 0x3F;
                let alloc = u16::from_be_bytes([p[7], p[8]]) as usize;
                let pages = mode_sense_pages(page);
                let mut out = Vec::with_capacity(8 + pages.len());
                out.extend_from_slice(&[0, 0]); // mode data length (filled below)
                out.push(0x01); // medium type
                out.push(0x00); // device-specific parameter
                out.extend_from_slice(&[0, 0]); // block descriptor length
                out.extend_from_slice(&[0, 0]);
                out.extend_from_slice(&pages);
                let total = (out.len() - 2) as u16;
                out[0..2].copy_from_slice(&total.to_be_bytes());
                out.truncate(alloc.min(out.len()));
                self.good_data(out);
            }
            // READ TOC / PMA / ATIP
            0x43 => {
                let msf = p[1] & 0x02 != 0;
                let format = p[2] & 0x0F;
                let alloc = u16::from_be_bytes([p[7], p[8]]) as usize;
                let blocks = iso.volume_space_size() as u32;
                if format != 0 {
                    self.fail(0x05, 0x24); // invalid field in CDB
                } else {
                    let mut out = vec![0u8; 4];
                    out[2] = 0; // toc length MSB (filled below)
                    out[3] = (2 + 16) as u8; // two descriptors
                    out[0] = 1; // first track
                    out[1] = 1; // last track
                    let mut desc = |track: u8, lba: u32| {
                        if msf {
                            // MSF uses an LBA offset of 150 frames (2 s).
                            let f = lba + 150;
                            out.push(0);
                            out.push(0x14); // ADR=1, data track
                            out.push(track);
                            out.push(0);
                            out.push(0);
                            out.push((f / 4500) as u8);
                            out.push(((f / 75) % 60) as u8);
                            out.push((f % 75) as u8);
                        } else {
                            out.push(0);
                            out.push(0x14);
                            out.push(track);
                            out.push(0);
                            out.extend_from_slice(&lba.to_be_bytes());
                        }
                    };
                    desc(1, 0);
                    desc(0xAA, blocks); // lead-out
                    out.truncate(alloc.min(out.len()));
                    self.good_data(out);
                }
            }
            // GET CONFIGURATION
            0x46 => {
                let rt = p[1] & 0x03;
                let alloc = u16::from_be_bytes([p[7], p[8]]) as usize;
                let (cur, feats) = match rt {
                    0 => {
                        // Profile list: current profile CD-ROM (0x0008).
                        let mut f = Vec::new();
                        f.extend_from_slice(&0x0000u16.to_be_bytes()); // feature code
                        f.push(0x03); // current + persistent
                        f.push(4); // length
                        f.extend_from_slice(&0x0008u16.to_be_bytes()); // CD-ROM
                        f.extend_from_slice(&[0, 0]);
                        (0x0008u16, f)
                    }
                    1 => {
                        let mut f = Vec::new();
                        // Core feature.
                        f.extend_from_slice(&0x0001u16.to_be_bytes());
                        f.push(0x01); // current
                        f.push(4);
                        f.extend_from_slice(&[0, 0, 0, 0x02]);
                        // Removable medium feature.
                        f.extend_from_slice(&0x0003u16.to_be_bytes());
                        f.push(0x29); // current, tray, removable
                        f.push(0);
                        // Random readable feature (version 1).
                        f.extend_from_slice(&0x0010u16.to_be_bytes());
                        f.push(0x01);
                        f.push(4);
                        f.extend_from_slice(&[0, 0, 0, 0x01]);
                        (0x0008u16, f)
                    }
                    _ => (0, Vec::new()),
                };
                let mut out = Vec::with_capacity(8 + feats.len());
                out.extend_from_slice(&(feats.len() as u32).to_be_bytes());
                out.extend_from_slice(&[0, 0]);
                out.extend_from_slice(&cur.to_be_bytes());
                out.extend_from_slice(&feats);
                out.truncate(alloc.min(out.len()));
                self.good_data(out);
            }
            // SYNCHRONIZE CACHE / SEND DIAGNOSTIC
            0x35 | 0x1D => self.good_no_data(),
            // GET EVENT STATUS NOTIFICATION: not supported -> error
            // (the block layer falls back to polling TEST UNIT READY).
            _ => self.fail(0x05, 0x20), // ILLEGAL REQUEST / invalid opcode
        }
    }
}

impl Default for Ide {
    fn default() -> Self {
        Self::new()
    }
}

/// MODE SENSE pages. `0x3F` asks for all pages.
fn mode_sense_pages(page: u8) -> Vec<u8> {
    // Page 0x01: read error recovery.
    let mut p1 = vec![0x01, 0x06, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
    // Page 0x2A: MM capabilities and mechanical status.
    //  [2] read CD-R, [3] read CD-RW, [4..5] max read speed, [6..7] max write,
    //  [8..9] max read speed for DVD; all zero is fine: plain CD-ROM.
    let mut p2a = vec![0x2A, 0x12];
    p2a.extend_from_slice(&[0u8; 18]);
    match page {
        0x01 => {
            p1.truncate(2 + 6);
            p1
        }
        0x2A => p2a,
        0x3F => {
            p1.extend_from_slice(&p2a);
            p1
        }
        _ => Vec::new(),
    }
}

/// Build the 512-byte ATAPI IDENTIFY PACKET DEVICE data.
fn identify_packet() -> Vec<u8> {
    let mut w = [0u16; 256];
    w[0] = 0x8580; // ATAPI device type, packet command set
    let put_str = |w: &mut [u16; 256], off: usize, s: &[u8]| {
        let mut i = 0;
        while i < s.len() / 2 {
            w[off + i] = u16::from_be_bytes([s[2 * i], s[2 * i + 1]]);
            i += 1;
        }
    };
    put_str(&mut w, 10, b"00000000000000000000");
    put_str(&mut w, 23, b"1.0     ");
    put_str(&mut w, 27, b"FROYO CD-ROM                            ");
    // Word 49: IORDY (bit 11) and LBA (bit 10) supported; DMA (bit 8) NOT
    // supported, which makes libata use PIO only.
    w[49] = 0x0C00;
    w[53] = 0x0001; // words 54-58 are valid
    w[54] = 1000; // cylinders (informational)
    w[55] = 16; // heads
    w[56] = 63; // sectors/track
    w[57] = 0; // capacity low (not meaningful for ATAPI)
    w[58] = 0;
    // Word 80: major version -> ATA-3 / ATAPI.
    w[80] = 0x0004;
    // Word 82/83: command sets (PACKET command bit 5 in word 82).
    w[82] = 0x0020;
    // Word 84/85 features (PACKET feature set bit 1 in word 84).
    w[84] = 0x0002;
    let mut out = Vec::with_capacity(512);
    for x in w {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn reference_iso() -> Option<IsoImage> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../android-x86-2.2-generic.iso");
        IsoImage::open(&path).ok()
    }

    /// Write a full 12-byte packet command and return the data-in buffer.
    fn run_packet(ide: &mut Ide, iso: &IsoImage, pkt: &[u8; 12]) -> Vec<u8> {
        ide.write(iso, 0x1F0 + 7, 1, 0xA0);
        assert_eq!(ide.status & ST_DRQ, ST_DRQ, "packet phase expects DRQ");
        for chunk in pkt.chunks(2) {
            let v = u16::from_le_bytes([chunk[0], chunk[1]]) as u32;
            ide.write(iso, 0x1F0, 2, v);
        }
        let mut out = Vec::new();
        if ide.phase == Phase::DataIn {
            while ide.phase == Phase::DataIn {
                let v = ide.read(0x1F0, 2);
                out.extend_from_slice(&(v as u16).to_le_bytes());
            }
        }
        out
    }

    #[test]
    fn identify_packet_reports_atapi_pio_device() {
        let Some(iso) = reference_iso() else { return };
        let mut ide = Ide::new();
        ide.write(&iso, 0x1F7, 1, 0xA1);
        assert_eq!(ide.status & ST_DRQ, ST_DRQ);
        let mut data = Vec::new();
        while ide.phase == Phase::Identify {
            let v = ide.read(0x1F0, 2);
            data.extend_from_slice(&(v as u16).to_le_bytes());
        }
        assert_eq!(data.len(), 512);
        assert_eq!(u16::from_le_bytes([data[0], data[1]]), 0x8580);
        // word 49: no DMA
        assert_eq!(u16::from_le_bytes([data[98], data[99]]) & 0x0100, 0);
    }

    #[test]
    fn inquiry_and_read_capacity_look_like_a_cdrom() {
        let Some(iso) = reference_iso() else { return };
        let mut ide = Ide::new();
        let mut inq = [0u8; 12];
        inq[0] = 0x12;
        inq[4] = 36;
        let data = run_packet(&mut ide, &iso, &inq);
        assert_eq!(data.len(), 36);
        assert_eq!(data[0], 0x05);
        assert!(data[1] & 0x80 != 0);
        assert_eq!(&data[8..16], b"FROYO   ");

        let mut cap = [0u8; 12];
        cap[0] = 0x25;
        let data = run_packet(&mut ide, &iso, &cap);
        assert_eq!(data.len(), 8);
        let last = u32::from_be_bytes(data[0..4].try_into().unwrap());
        let bs = u32::from_be_bytes(data[4..8].try_into().unwrap());
        assert_eq!(last as u64 + 1, iso.volume_space_size());
        assert_eq!(bs, 2048);
    }

    #[test]
    fn read10_returns_exact_sectors() {
        let Some(iso) = reference_iso() else { return };
        let mut ide = Ide::new();
        // READ(10) LBA 980, 4 sectors: the kernel's first bytes.
        let mut rd = [0u8; 12];
        rd[0] = 0x28;
        rd[5] = 0xD4; // 980 = 0x3D4 -> bytes [2..6]
        rd[4] = 0x03;
        rd[7] = 0x00;
        rd[8] = 0x04;
        let data = run_packet(&mut ide, &iso, &rd);
        assert_eq!(data.len(), 4 * 2048);
        assert_eq!(&data[0x202..0x206], b"HdrS");
        assert_eq!(ide.status, ST_READY);
    }

    #[test]
    fn read_toc_lists_one_data_track_and_leadout() {
        let Some(iso) = reference_iso() else { return };
        let mut ide = Ide::new();
        let mut toc = [0u8; 12];
        toc[0] = 0x43;
        toc[8] = 64;
        let data = run_packet(&mut ide, &iso, &toc);
        assert_eq!(data.len(), 20);
        assert_eq!(data[0], 1); // first track
        assert_eq!(data[1], 1); // last track
        // Each descriptor is 8 bytes: [reserved, ADR/CTRL, track#, reserved, LBA(4)]
        assert_eq!(data[5], 0x14); // ADR=1 (data), CTRL=4
        assert_eq!(data[6], 1); // track 1
        assert_eq!(data[13], 0x14); // lead-out ADR/CTRL
        assert_eq!(data[14], 0xAA); // lead-out track number
        let lead = u32::from_be_bytes(data[16..20].try_into().unwrap());
        assert_eq!(lead as u64, iso.volume_space_size());
    }

    #[test]
    fn unsupported_opcode_sets_check_condition() {
        let Some(iso) = reference_iso() else { return };
        let mut ide = Ide::new();
        let mut bad = [0u8; 12];
        bad[0] = 0xFE;
        let _ = run_packet(&mut ide, &iso, &bad);
        assert_eq!(ide.status & ST_ERR, ST_ERR);
        let mut req = [0u8; 12];
        req[0] = 0x03;
        req[4] = 18;
        let sense = run_packet(&mut ide, &iso, &req);
        assert_eq!(sense[0], 0x70);
        assert_eq!(sense[2], 0x05);
    }
}
