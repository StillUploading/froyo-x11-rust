//! Intel 8042 PS/2 controller (`0x60`/`0x64`) with a PS/2 keyboard and mouse.
//!
//! The guest's `serio`/`i8042` + `atkbd` + `psmouse` drivers drive standard
//! PS/2 devices; Android reads the resulting `/dev/input/event*` nodes through
//! EventHub. We implement the 8042 command set needed for reset/probe plus a
//! streaming PS/2 mouse (3-byte packets) that the X11 surface feeds.
//!
//! Interrupts: mouse bytes raise IRQ12 once the kernel has addressed the AUX
//! port (`0xD3` loopback/`0xD4`), and keyboard bytes raise IRQ1 once the kernel
//! owns the controller. Early boot firmware commands never pulse a real-mode
//! IRQ.

use std::collections::VecDeque;

/// IRQ for the keyboard.
pub const IRQ_KBD: u32 = 1;
/// IRQ for the auxiliary (mouse) port.
pub const IRQ_MOUSE: u32 = 12;

/// One byte waiting in the controller's output buffer.
#[derive(Debug, Clone, Copy)]
struct OutByte {
    data: u8,
    aux: bool,
}

/// Deliver a pending mouse interrupt level; the caller drives KVM's IRQ line.
#[derive(Debug, Default)]
pub struct IrqPulse {
    /// IRQ number to pulse (1 or 12), if any.
    pub irq: Option<u32>,
}

/// The 8042 controller + its two devices.
pub struct I8042 {
    /// Controller configuration byte (command byte).
    config: u8,
    /// Bytes waiting to be read from port `0x60`.
    out: VecDeque<OutByte>,
    /// Last command written to `0x64` (reported in status bit 3).
    last_cmd: u8,
    /// `0xD4` was the last `0x64` command: next `0x60` write goes to the mouse.
    mouse_write_pending: bool,
    /// `0xD3` was issued: next `0x60` byte is looped back as AUX output.
    aux_loop_pending: bool,
    /// `0xD2` was the last `0x64` command: next `0x60` write is injected as
    /// keyboard output (BIOS style).
    kbd_inject_pending: bool,
    /// Next write to port 0x60 is the controller configuration byte.
    expect_config: bool,
    /// Keyboard command expects one argument byte.
    kbd_arg: bool,
    /// Mouse command expects one argument byte.
    mouse_arg: bool,
    /// Mouse is streaming (0xF4 accepted, not disabled since).
    pub mouse_streaming: bool,
    /// Mouse has been addressed by the kernel, so IRQ12 is safe to raise.
    mouse_irq_allowed: bool,
    /// Kernel has self-tested the 8042, so keyboard IRQ1 is safe to raise.
    kbd_irq_allowed: bool,
    /// Pending mouse motion not yet sent as a packet (queued packets).
    mouse_queue: VecDeque<[u8; 3]>,
    /// Remaining bytes of the packet currently being emitted.
    packet_pos: usize,
    /// Current packet.
    packet: [u8; 3],
    /// Pending IRQ pulse to return to the machine loop.
    pub irq: Option<u32>,
    /// Verbose tracing (enabled by `FROYO_I8042_TRACE`).
    trace: bool,
}

impl I8042 {
    /// Create a reset 8042 with keyboard and mouse ports enabled.
    pub fn new() -> Self {
        I8042 {
            config: 0x47, // translation, keyboard IRQ, mouse IRQ, mouse clock
            out: VecDeque::new(),
            last_cmd: 0,
            mouse_write_pending: false,
            aux_loop_pending: false,
            kbd_inject_pending: false,
            expect_config: false,
            kbd_arg: false,
            mouse_arg: false,
            mouse_streaming: false,
            mouse_irq_allowed: false,
            kbd_irq_allowed: false,
            mouse_queue: VecDeque::new(),
            packet_pos: 0,
            packet: [0; 3],
            irq: None,
            trace: std::env::var_os("FROYO_I8042_TRACE").is_some(),
        }
    }

    fn enqueue(&mut self, data: u8, aux: bool) {
        if aux {
            // The guest routes bytes by the AUXDATA status bit of the byte at
            // the head of the queue. Keep queued AUX replies (including
            // loopback) ahead of any stale keyboard replies so IRQ12 always
            // sees AUXDATA set, while preserving order among AUX bytes.
            let pos = self.out.iter().position(|b| !b.aux).unwrap_or(self.out.len());
            self.out.insert(pos, OutByte { data, aux: true });
        } else {
            self.out.push_back(OutByte { data, aux: false });
        }
        if aux {
            if self.mouse_irq_allowed {
                self.irq = Some(IRQ_MOUSE);
            }
        } else {
            // Keyboard replies raise IRQ1 only when no AUX bytes are ahead and
            // the kernel owns the controller. Otherwise the guest would read
            // AUX data on IRQ1 with the wrong status routing.
            if self.kbd_irq_allowed && !self.out.iter().any(|b| b.aux) {
                self.irq = Some(IRQ_KBD);
            }
        }
    }

    fn status(&self) -> u8 {
        let mut s = 0x14; // SYS flag + keyboard clock enabled
        if self.last_cmd != 0 {
            s |= 0x08; // command/data
        }
        if !self.out.is_empty() {
            s |= 0x01; // OBF
            if self.out.front().map(|b| b.aux).unwrap_or(false) {
                s |= 0x20; // AUX data
            }
        }
        s
    }

    /// Read port `0x60` (output buffer) or `0x64` (status, 1 byte).
    pub fn read(&mut self, port: u16) -> u8 {
        if port == 0x64 {
            let st = self.status();
            if self.trace && (st & 0x01) != 0 {
                eprintln!("[i8042] status -> {st:#x} out={}", self.out.len());
            }
            return st;
        }
        self.last_cmd = 0;
        if self.out.is_empty() {
            return 0;
        }
        let b = self.out.pop_front().unwrap();
        if self.trace {
            eprintln!("[i8042] in 0x60 -> {:#x} (aux={})", b.data, b.aux);
        }
        // When the last byte of the current mouse packet has been read, send
        // the next queued packet.
        if b.aux && self.packet_pos > 0 {
            self.packet_pos -= 1;
        }
        if b.aux && self.packet_pos == 0 && !self.out.iter().any(|x| x.aux) {
            self.send_next_mouse_packet();
        }
        // The guest's i8042 IRQ handler reads one byte per interrupt. If the
        // device left more bytes (multi-byte replies, next mouse packet),
        // request another edge for the next byte.
        if let Some(next) = self.out.front() {
            if next.aux {
                if self.mouse_irq_allowed {
                    self.irq = Some(IRQ_MOUSE);
                }
            } else if self.kbd_irq_allowed {
                self.irq = Some(IRQ_KBD);
            }
        }
        b.data
    }

    /// Write port `0x60` (data) or `0x64` (command).
    pub fn write(&mut self, port: u16, value: u8) {
        if self.trace {
            eprintln!("[i8042] out {port:#x} <- {value:#x}");
        }
        if port == 0x64 {
            self.command(value);
        } else {
            self.data_write(value);
        }
    }

    fn command(&mut self, cmd: u8) {
        self.last_cmd = cmd;
        match cmd {
            0x20 => {
                let c = self.config;
                self.enqueue(c, false);
            }
            0x60 => {
                self.kbd_arg = false;
                self.mouse_arg = false;
                // Next byte written to 0x60 is the config byte.
                self.expect_config = true;
            }
            0xAA => {
                // Controller self-test passed. This happens during kernel
                // i8042 probe (IDT installed), so keyboard IRQs are safe now.
                self.kbd_irq_allowed = true;
                self.enqueue(0x55, false);
            }
            0xAB => {
                // Keyboard interface test passed.
                self.enqueue(0x00, false);
            }
            0xA7 => {
                self.config |= 0x20; // disable auxiliary (mouse) interface
            }
            0xA8 => {
                self.config &= !0x20; // enable auxiliary (mouse) interface
            }
            0xA9 => {
                // Auxiliary interface test passed.
                self.enqueue(0x00, false);
            }
            0xAD => {
                self.config |= 0x10; // disable keyboard
            }
            0xAE => {
                self.config &= !0x10; // enable keyboard
            }
            0xC0 => {
                // Read input port: keyboard clock/data high, mouse clock/data.
                let v = 0x80; // SYS
                self.enqueue(v, false);
            }
            0xD0 => {
                self.enqueue(0x00, false); // output port (A20 on, etc.)
            }
            0xD1 => {
                // Write output port: next byte to 0x60 is ignored.
                self.kbd_inject_pending = true;
            }
            0xD2 => {
                self.kbd_inject_pending = true;
            }
            0xD3 => {
                // AUX loopback: next data byte comes back with AUXDATA set.
                self.aux_loop_pending = true;
                self.mouse_write_pending = false;
                self.expect_config = false;
            }
            0xD4 => {
                self.mouse_write_pending = true;
                self.mouse_irq_allowed = true;
                // Kernel is probing the AUX port, so IRQ1 is safe for KBD too.
                self.kbd_irq_allowed = true;
                self.last_cmd = 0;
            }
            0xE0 | 0xF0 | 0xF1 | 0xFE | 0xFF => {
                // Mostly no-ops we can ignore.
                if cmd == 0xFF {
                    self.kbd_arg = false;
                    self.mouse_write_pending = false;
                    self.aux_loop_pending = false;
                    self.expect_config = false;
                }
            }
            _ => {}
        }
    }

    fn data_write(&mut self, value: u8) {
        if self.expect_config {
            self.expect_config = false;
            self.config = value & 0x7F;
            return;
        }
        if self.kbd_inject_pending {
            self.kbd_inject_pending = false;
            self.enqueue(value, false);
            return;
        }
        if self.aux_loop_pending {
            self.aux_loop_pending = false;
            // The kernel uses loopback during AUX discovery and then waits
            // for IRQ12 to confirm delivery. From here AUX bytes may pulse it.
            self.mouse_irq_allowed = true;
            self.enqueue(value, true);
            return;
        }
        if self.mouse_write_pending {
            self.mouse_write_pending = false;
            self.mouse_command(value);
            return;
        }
        self.keyboard_command(value);
    }

    fn keyboard_command(&mut self, cmd: u8) {
        if self.kbd_arg {
            self.kbd_arg = false;
            self.enqueue(0xFA, false);
            return;
        }
        match cmd {
            0xFF => {
                // Reset: ACK, self-test OK, keyboard id 0.
                self.enqueue(0xFA, false);
                self.enqueue(0xAA, false);
                self.enqueue(0x00, false);
            }
            0xEE => self.enqueue(0xEE, false), // echo
            0xF2 => {
                self.enqueue(0xFA, false);
                self.enqueue(0xAB, false);
                self.enqueue(0x83, false);
            }
            0xF3 | 0xED | 0xF0 => {
                self.enqueue(0xFA, false);
                self.kbd_arg = true;
            }
            _ => self.enqueue(0xFA, false),
        }
    }

    fn mouse_command(&mut self, cmd: u8) {
        if self.mouse_arg {
            self.mouse_arg = false;
            self.enqueue(0xFA, true);
            return;
        }
        let reply = |me: &mut Self, b: u8| {
            me.enqueue(b, true);
        };
        match cmd {
            0xFF => {
                // Reset: ACK, self-test pass, device id 0.
                self.mouse_streaming = false;
                reply(self, 0xFA);
                reply(self, 0xAA);
                reply(self, 0x00);
            }
            0xF6 => reply(self, 0xFA), // set defaults
            0xF5 => {
                self.mouse_streaming = false;
                reply(self, 0xFA);
            }
            0xF4 => {
                self.mouse_streaming = true;
                reply(self, 0xFA);
            }
            0xF3 | 0xE8 => {
                // Sample rate / resolution: ACK then expect one argument.
                reply(self, 0xFA);
                self.mouse_arg = true;
            }
            0xE6 => reply(self, 0xFA), // set scaling 1:1
            0xE7 => reply(self, 0xFA), // set scaling 2:1
            0xF2 => {
                // Get device id: ACK then 0 (standard PS/2 mouse).
                reply(self, 0xFA);
                reply(self, 0x00);
            }
            0xE9 => {
                // Status request.
                reply(self, 0xFA);
                reply(self, 0x00);
                reply(self, 0x02); // resolution
                reply(self, 100); // sample rate
            }
            0xEA => {
                // Set stream mode.
                self.mouse_streaming = true;
                reply(self, 0xFA);
            }
            0xEB => {
                // Read data: report a single packet.
                reply(self, 0xFA);
                reply(self, 0x08);
                reply(self, 0x00);
                reply(self, 0x00);
            }
            _ => reply(self, 0xFA),
        }
    }

    /// Queue keyboard scancode bytes (make or break) for the guest.
    pub fn push_key(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.enqueue(b, false);
        }
    }

    /// Queue a relative mouse movement/buttons as a PS/2 packet.
    ///
    /// `dx` is positive to the right, `dy` positive upward (as X11 reports);
    /// PS/2 uses positive Y = up, so no sign flip here. Values are clamped to
    /// the 8-bit two's-complement range supported by the protocol.
    pub fn push_mouse(&mut self, dx: i32, dy: i32, buttons: u8, wheel: i32) {
        if self.trace {
            eprintln!("[i8042] push dx={dx} dy={dy} buttons={buttons} streaming={}", self.mouse_streaming);
        }
        if !self.mouse_streaming {
            return;
        }
        let dx = dx.clamp(-4096, 4096);
        let dy = dy.clamp(-4096, 4096);
        // Split large motions into multiple packets (max 127 per packet).
        let mut rem_x = dx;
        let mut rem_y = dy;
        let mut first = true;
        loop {
            let step_x = rem_x.clamp(-127, 127);
            let step_y = rem_y.clamp(-127, 127);
            let mut b0 = 0x08u8; // always 1
            let x8 = (step_x as i8) as u8;
            let y8 = (step_y as i8) as u8;
            if x8 & 0x80 != 0 {
                b0 |= 0x10;
            }
            if y8 & 0x80 != 0 {
                b0 |= 0x20;
            }
            if first {
                if buttons & 0x01 != 0 {
                    b0 |= 0x01; // left
                }
                if buttons & 0x04 != 0 {
                    b0 |= 0x02; // right
                }
                if buttons & 0x02 != 0 {
                    b0 |= 0x04; // middle
                }
            }
            self.mouse_queue.push_back([b0, x8, y8]);
            // Wheel: standard PS/2 mouse has no wheel. Emit as 4th-byte
            // extension (IntelliMouse) only when nonzero; we keep the device
            // id at 0 (plain mouse) so wheel is approximated by buttons.
            let _ = wheel;
            rem_x -= step_x as i32;
            rem_y -= step_y as i32;
            first = false;
            if rem_x == 0 && rem_y == 0 {
                break;
            }
        }
        self.send_next_mouse_packet();
    }

    fn send_next_mouse_packet(&mut self) {
        // Do not flood the output buffer: only start a packet when idle.
        if self.packet_pos != 0 || self.out.iter().any(|b| b.aux) {
            if self.trace {
                eprintln!("[i8042] mouse packet delayed pos={} out_aux={}", self.packet_pos, self.out.iter().filter(|b| b.aux).count());
            }
            return;
        }
        let Some(p) = self.mouse_queue.pop_front() else {
            return;
        };
        self.packet = p;
        self.packet_pos = 0;
        for b in p {
            self.enqueue(b, true);
        }
        if self.trace {
            eprintln!("[i8042] sent mouse packet {:02x?} irq_allowed={}", p, self.mouse_irq_allowed);
        }
    }

    /// True once the guest has enabled mouse streaming and IRQ12 delivery,
    /// so injected mouse packets will reach Android's input stack.
    pub fn mouse_ready(&self) -> bool {
        self.mouse_streaming && self.mouse_irq_allowed
    }

    /// Take the pending IRQ pulse, if any.
    pub fn take_irq(&mut self) -> Option<u32> {
        self.irq.take()
    }
}

impl Default for I8042 {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_test_and_ack() {
        let mut c = I8042::new();
        c.write(0x64, 0xAA);
        assert_eq!(c.read(0x60), 0x55);
        // Mouse enable sequence through 0xD4.
        c.write(0x64, 0xD4);
        c.write(0x60, 0xFF);
        assert_eq!(c.read(0x60), 0xFA);
        assert_eq!(c.read(0x60), 0xAA);
        assert_eq!(c.read(0x60), 0x00);
        c.write(0x64, 0xD4);
        c.write(0x60, 0xF4);
        assert_eq!(c.read(0x60), 0xFA);
        assert!(c.mouse_streaming);
    }

    #[test]
    fn mouse_packets_are_three_bytes_with_signs() {
        let mut c = I8042::new();
        c.mouse_irq_allowed = true;
        c.mouse_streaming = true;
        c.push_mouse(-5, 10, 1, 0);
        assert_eq!(c.take_irq(), Some(IRQ_MOUSE));
        assert_eq!(c.status() & 0x20, 0x20); // AUX data
        let b0 = c.read(0x60);
        let b1 = c.read(0x60);
        let b2 = c.read(0x60);
        assert_eq!(b0 & 0x08, 0x08);
        assert_eq!(b0 & 0x01, 0x01); // left button
        assert_eq!(b0 & 0x10, 0x10); // X sign
        assert_eq!(b1 as i8, -5);
        assert_eq!(b2 as i8, 10);
    }
}
