//! Minimal 16550A UART (COM1, `0x3F8..0x3FF`).
//!
//! The guest's 8250 driver probes the port with its standard loopback test and
//! then uses it as a polled console (`console=ttyS0`). We model just enough:
//! DLAB/DLL/DLM, IER, IIR, FCR, LCR, MCR (including loopback), LSR, MSR, SCR.
//! Interrupts are not raised; the polled console only needs LSR.

/// A byte sink for the console (e.g. host stdout or a log buffer).
pub trait ConsoleSink: Send {
    /// Called for every byte transmitted by the guest.
    fn write_byte(&mut self, byte: u8);
}

/// Sink that mirrors the guest console to standard output (`print!`).
#[derive(Default)]
pub struct StdoutSink;

impl ConsoleSink for StdoutSink {
    fn write_byte(&mut self, byte: u8) {
        // Rust's stdout is line-buffered; bytes without a newline are held
        // until a newline or the process exits.
        print!("{}", byte as char);
        if byte == b'\n' {
            use std::io::Write;
            let _ = std::io::stdout().flush();
        }
    }
}

impl StdoutSink {
    /// Flush the standard output stream.
    pub fn flush(&self) {
        use std::io::Write;
        let _ = std::io::stdout().flush();
    }
}

/// Sink that collects the guest console into a string (for tests/logs).
#[derive(Default)]
pub struct CaptureSink {
    /// Everything written so far.
    pub output: String,
}

impl ConsoleSink for CaptureSink {
    fn write_byte(&mut self, byte: u8) {
        self.output.push(byte as char);
    }
}

/// 16550 UART state.
pub struct Serial16550 {
    dll: u8,
    dlm: u8,
    ier: u8,
    fcr: u8,
    lcr: u8,
    mcr: u8,
    scr: u8,
    rx: std::collections::VecDeque<u8>,
    sink: Box<dyn ConsoleSink>,
    /// Pending IRQ4 (receive-data-available or transmitter-empty).
    irq: bool,
}

impl Serial16550 {
    /// Create a UART with the given output sink.
    pub fn new(sink: Box<dyn ConsoleSink>) -> Self {
        Serial16550 {
            dll: 0,
            dlm: 0,
            ier: 0,
            fcr: 0,
            lcr: 0,
            mcr: 0,
            scr: 0,
            rx: std::collections::VecDeque::new(),
            sink,
            irq: false,
        }
    }

    fn loopback(&self) -> bool {
        self.mcr & 0x10 != 0
    }

    fn dlab(&self) -> bool {
        self.lcr & 0x80 != 0
    }

    /// Read from a port offset `0..=7`.
    pub fn read(&mut self, offset: u16) -> u8 {
        match offset {
            0 => {
                if self.dlab() {
                    self.dll
                } else {
                    let v = self.rx.pop_front().unwrap_or(0);
                    v
                }
            }
            1 => {
                if self.dlab() {
                    self.dlm
                } else {
                    self.ier
                }
            }
            2 => {
                // IIR: 0x04 = received data, 0x02 = THR empty, 0x01 = none.
                // Reading IIR acknowledges the highest-priority interrupt.
                let v = if self.ier & 0x01 != 0 && !self.rx.is_empty() {
                    self.irq = false;
                    0x04
                } else if self.ier & 0x02 != 0 && self.irq {
                    self.irq = false;
                    0x02
                } else {
                    0x01
                };
                v
            }
            3 => self.lcr,
            4 => self.mcr,
            5 => {
                let mut lsr = 0x60; // THRE | TEMT
                if !self.rx.is_empty() {
                    lsr |= 0x01; // DR
                }
                lsr
            }
            6 => {
                if self.loopback() {
                    // Loopback: MSR[7:4] reflects MCR[3:0], plus loopback bit.
                    ((self.mcr & 0x0f) << 4) | 0x10
                } else {
                    0xB0 // CTS | DSR | DCD asserted
                }
            }
            7 => self.scr,
            _ => 0,
        }
    }

    /// Current level of the IRQ4 output line.
    pub fn irq_line(&self) -> bool {
        (self.ier & 0x01 != 0 && !self.rx.is_empty()) || (self.ier & 0x02 != 0 && self.irq)
    }

    /// Write to a port offset `0..=7`.
    pub fn write(&mut self, offset: u16, value: u8) {
        if std::env::var_os("FROYO_SERIAL_TRACE").is_some() {
            eprintln!("[ser] write off={offset} val={value:#x} ier={:#x} dlab={} lb={}", self.ier, self.dlab(), self.loopback());
        }
        match offset {
            0 => {
                if self.dlab() {
                    self.dll = value;
                } else if self.loopback() {
                    self.rx.push_back(value);
                } else {
                    self.sink.write_byte(value);
                    // Transmitter is instantly empty again: raise THRE.
                    if self.ier & 0x02 != 0 {
                        self.irq = true;
                    }
                }
            }
            1 => {
                if self.dlab() {
                    self.dlm = value;
                } else {
                    self.ier = value & 0x0F;
                    if self.ier & 0x02 != 0 {
                        self.irq = true;
                    }
                }
            }
            2 => {
                self.fcr = value;
                if value & 0x02 != 0 {
                    // clear receive FIFO
                }
            }
            3 => self.lcr = value,
            4 => {
                let was_loopback = self.loopback();
                self.mcr = value;
                if was_loopback && !self.loopback() {
                    self.rx.clear();
                }
            }
            7 => self.scr = value,
            _ => {}
        }
    }
}
