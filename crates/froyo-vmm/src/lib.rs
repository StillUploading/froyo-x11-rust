//! # froyo-vmm
//!
//! The virtual machine core: guest memory map, device emulation, and the
//! `KVM_RUN` dispatch loop that routes I/O exits to the right device.
//!
//! ## Guest memory map (32-bit)
//!
//! | Guest phys      | Size     | Contents                                        |
//! |-----------------|----------|-------------------------------------------------|
//! | `0x0000_0000`   | 512 MiB  | RAM (memslot 0): BIOS stub, boot params, kernel |
//! | `0x3000_0000`   | 8 MiB    | shared-memory VESA framebuffer (memslot 1)      |
//! | `0x4000_0000`   | 4 KiB    | in-kernel irqchip TSS scratch (not backed)      |
//!
//! ## Emulated devices
//!
//! - **PIIX3 PCI** (`00:00.0` host bridge, `00:01.0` ISA, `00:01.1` IDE)
//! - **PIIX IDE** primary channel with an **ATAPI CD-ROM** serving the ISO
//! - **16550A UART** at `0x3F8` (guest console → host output)
//! - **8042** PS/2 controller with keyboard stub and PS/2 mouse
//! - **CMOS/RTC** (`0x70`/`0x71`)
//! - in-kernel **PIC + PIT** (KVM irqchip), driven through `KVM_IRQ_LINE`
//! - **IDE hard disk** (secondary channel `0x170`, IRQ15) serving an ext2
//!   image (e.g. `system.img` extracted from `system.sfs`) for M6, enabled
//!   with `FROYO_HDD=<path>`.
//!
//! Everything else (port 0x80, ...) is answered trivially. The framebuffer is
//! ordinary guest memory from KVM's point of view: the guest's vesafb writes
//! pixels into it and the host reads the very same pages for X11.

pub mod cmos;
pub mod i8042;
pub mod ide;
pub mod hdd;
pub mod net;
pub mod nic;
pub mod pci;
pub mod serial;

use std::path::Path;
use std::ptr::NonNull;

use froyo_boot::LoadedBoot;
use froyo_iso::IsoImage;
use froyo_kvm::{Kvm, Vcpu, VcpuExit, Vm};

pub use froyo_boot::{FB_BASE, FB_BPP, FB_HEIGHT, FB_SIZE, FB_WIDTH, RAM_SIZE};

/// Errors from the machine layer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// KVM ioctl failure.
    #[error("KVM: {0}")]
    Kvm(#[from] froyo_kvm::Error),
    /// ISO reader failure.
    #[error("ISO: {0}")]
    Iso(#[from] froyo_iso::IsoError),
    /// Boot layout failure.
    #[error("boot: {0}")]
    Boot(#[from] froyo_boot::BootError),
    /// An explicit initrd override could not be read.
    #[error("initrd: {0}")]
    Initrd(std::io::Error),
    /// `mmap` failed.
    #[error("mmap failed: {0}")]
    Mmap(std::io::Error),
    /// The ISO path does not exist / cannot be opened.
    #[error("reference media not found: {0}")]
    MissingMedia(String),
    /// The vCPU stopped in a way the VMM does not handle.
    #[error("vCPU fault: {0}")]
    VcpuFault(String),
}

/// Completion state of a single `KVM_RUN`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The guest executed something and is still runnable.
    Running,
    /// The guest executed `HLT`; it will resume on the next interrupt.
    Halted,
    /// The guest shut down (or triple-faulted).
    Shutdown,
}

/// Guest RAM + framebuffer backed by anonymous `mmap` (page-aligned, which
/// KVM requires for memslots).
struct GuestMem {
    ram: NonNull<u8>,
    ram_len: usize,
    fb: NonNull<u8>,
    fb_len: usize,
}

// The mappings are owned by GuestMem and only accessed through &mut Machine.
unsafe impl Send for GuestMem {}

impl GuestMem {
    fn new() -> Result<Self, Error> {
        let ram_len = RAM_SIZE as usize;
        let fb_len = FB_SIZE as usize;
        let ram = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                ram_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                -1,
                0,
            )
        };
        if ram == libc::MAP_FAILED {
            return Err(Error::Mmap(std::io::Error::last_os_error()));
        }
        let fb = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                fb_len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if fb == libc::MAP_FAILED {
            let e = std::io::Error::last_os_error();
            unsafe { libc::munmap(ram, ram_len) };
            return Err(Error::Mmap(e));
        }
        Ok(GuestMem {
            ram: NonNull::new(ram as *mut u8).unwrap(),
            ram_len,
            fb: NonNull::new(fb as *mut u8).unwrap(),
            fb_len,
        })
    }

    fn ram(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ram.as_ptr(), self.ram_len) }
    }

    fn ram_mut(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ram.as_ptr(), self.ram_len) }
    }

    fn fb(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.fb.as_ptr(), self.fb_len) }
    }
}

impl Drop for GuestMem {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ram.as_ptr() as *mut libc::c_void, self.ram_len);
            libc::munmap(self.fb.as_ptr() as *mut libc::c_void, self.fb_len);
        }
    }
}

/// Physical address of the TSS scratch page expected by KVM's in-kernel
/// irqchip (must not overlap any memslot).
const TSS_ADDR: u64 = 0x4000_0000;

/// The machine: KVM VM + vCPU, guest RAM, shared framebuffer, devices.
pub struct Machine {
    kvm: Kvm,
    vm: Vm,
    vcpu: Vcpu,
    mem: GuestMem,
    iso: IsoImage,
    pub(crate) serial: serial::Serial16550,
    pub(crate) ide: ide::Ide,
    pub(crate) hdd: Option<hdd::Hdd>,
    pub(crate) i8042: i8042::I8042,
    pub(crate) nic: nic::Ne2000,
    pub(crate) net: Option<net::NetBackend>,
    pub(crate) pci: pci::PciConfig,
    pub(crate) cmos: cmos::Cmos,
    /// Boot facts (for logs).
    pub boot: LoadedBoot,
    /// Number of I/O exits serviced (diagnostics).
    pub io_count: u64,
    /// Number of HLT exits (diagnostics).
    pub halted_count: u64,
    /// Shadow of the PCI config-address latch for sub-dword writes.
    pci_addr_shadow: u32,
    /// Bring-up tracing of non-console I/O ports (`FROYO_IO_TRACE`).
    io_trace: bool,
    io_trace_count: u64,
    /// Ring buffer of recent exits (for shutdown diagnostics).
    exit_ring: std::collections::VecDeque<String>,
    /// Last driven level of the UART IRQ4 line.
    serial_irq_level: bool,
}

impl Machine {
    /// Boot a machine from an ISO 9660 image using the given kernel command
    /// line (see [`froyo_boot::DEFAULT_CMDLINE`]).
    pub fn new(iso_path: impl AsRef<Path>, cmdline: &str) -> Result<Self, Error> {
        let iso_path = iso_path.as_ref();
        if !iso_path.exists() {
            return Err(Error::MissingMedia(iso_path.display().to_string()));
        }
        let iso = IsoImage::open(iso_path)?;
        let kernel = iso.read_file("/kernel")?;
        let initrd = match std::env::var("FROYO_INITRD") {
            Ok(path) => std::fs::read(&path).map_err(Error::Initrd)?,
            Err(_) => {
                // A locally generated initrd.img (see scripts/make-initrd.sh)
                // takes precedence over the ISO's slow stock initrd.
                let local = Path::new("initrd.img");
                if local.is_file() {
                    std::fs::read(local).map_err(Error::Initrd)?
                } else {
                    iso.read_file("/initrd.img")?
                }
            }
        };

        let mut mem = GuestMem::new()?;
        let boot = froyo_boot::setup(mem.ram_mut(), &kernel, &initrd, cmdline)?;

        let kvm = Kvm::open()?;
        let vm = kvm.create_vm()?;
        // Memslot 0: low RAM.
        vm.set_user_memory_region(0, 0, mem.ram_len as u64, mem.ram.as_ptr() as u64)?;
        // Memslot 1: shared linear framebuffer.
        vm.set_user_memory_region(1, FB_BASE, mem.fb_len as u64, mem.fb.as_ptr() as u64)?;
        // In-kernel irqchip (PIC/PIT/IOAPIC) with TSS scratch outside RAM.
        let _ = vm.set_tss_addr(TSS_ADDR);
        vm.create_irqchip()?;
        vm.create_pit2()?;

        let vcpu = vm.create_vcpu(&kvm, 0)?;
        // Replace KVM's default 486-era CPUID with the host's supported set so
        // the 2.6.35 kernel passes its i586 check and sees the right features.
        let cpuid = kvm.supported_cpuid()?;
        vcpu.set_cpuid(&cpuid)?;
        setup_vcpu(&vcpu, &boot)?;

        if std::env::var_os("FROYO_DEBUG").is_some() {
            let r = mem.ram();
            eprintln!("[debug] IVT 0x10: {:02x?}; IVT 0x15: {:02x?}", &r[0x40..0x44], &r[0x54..0x58]);
            eprintln!("[debug] BIOS @0xE00EE: {:02x?}", &r[0xE00EE..0xE00EE + 24]);
        }
        let serial = serial::Serial16550::new(Box::new(serial::StdoutSink::default()));
        // Optional IDE hard disk on the secondary channel (M6).
        let hdd = std::env::var("FROYO_HDD")
            .ok()
            .and_then(|path| hdd::Hdd::new(&path).ok());
        if hdd.is_some() {
            eprintln!("[hdd] secondary-channel IDE hard disk enabled");
        }
        let net_requested = cmdline.split_whitespace().any(|t| t == "froyo_net=1");
        let adb_requested = cmdline.split_whitespace().any(|t| t == "froyo_adb=1");
        let api_socket = if adb_requested {
            Some(std::env::temp_dir().join(format!("froyo-slirp-{}.sock", std::process::id())))
        } else {
            None
        };
        let net = if net_requested && std::env::var("FROYO_NO_NET").is_err() {
            let backend = net::NetBackend::spawn(api_socket);
            if adb_requested {
                if let Some(ref b) = backend {
                    b.add_hostfwd(5555, "10.0.2.15", 5555);
                }
            }
            backend
        } else {
            None
        };
        Ok(Machine {
            kvm,
            vm,
            vcpu,
            mem,
            iso,
            serial,
            ide: ide::Ide::new(),
            hdd,
            i8042: i8042::I8042::new(),
            nic: nic::Ne2000::new(),
            net,
            pci: pci::PciConfig::new(),
            cmos: cmos::Cmos::new(),
            boot,
            io_count: 0,
            halted_count: 0,
            pci_addr_shadow: 0,
            io_trace: std::env::var_os("FROYO_IO_TRACE").is_some(),
            io_trace_count: 0,
            exit_ring: std::collections::VecDeque::new(),
            serial_irq_level: false,
        })
    }

    /// Borrow the underlying KVM device (for capability queries).
    pub fn kvm(&self) -> &Kvm {
        &self.kvm
    }

    /// Borrow the VM (memslots, IRQ lines).
    pub fn vm(&self) -> &Vm {
        &self.vm
    }

    /// Borrow the vCPU.
    pub fn vcpu(&self) -> &Vcpu {
        &self.vcpu
    }

    /// Guest RAM (diagnostics / tests).
    pub fn ram(&self) -> &[u8] {
        self.mem.ram()
    }

    /// The shared-memory framebuffer (BGRA8888, `FB_WIDTH × FB_HEIGHT`).
    pub fn fb(&self) -> &[u8] {
        self.mem.fb()
    }

    /// Pulse an ISA IRQ line on the in-kernel PIC.
    fn pulse_irq(&self, irq: u32) {
        let _ = self.vm.irq_line(irq, true);
        let _ = self.vm.irq_line(irq, false);
    }

    fn sync_serial_irq(&mut self) {
        let level = self.serial.irq_line();
        if level != self.serial_irq_level {
            let _ = self.vm.irq_line(4, level);
            self.serial_irq_level = level;
        }
    }

    fn deliver_irqs(&mut self) {
        if self.ide.irq_pending {
            self.ide.irq_pending = false;
            self.pulse_irq(ide::IDE_IRQ);
        }
        if let Some(irq) = self.hdd.as_mut().and_then(|h| h.take_irq()) {
            self.pulse_irq(irq);
        }
        self.sync_serial_irq();
        if let Some(irq) = self.i8042.take_irq() {
            self.pulse_irq(irq);
        }
        if let Some(irq) = self.nic.take_irq() {
            self.pulse_irq(irq);
        }
    }

    /// Flush guest frames to the user-mode backend and deliver received
    /// frames into the NE2000 receive ring.
    fn poll_network(&mut self) {
        while let Some(frame) = self.nic.take_tx() {
            if let Some(ref mut net) = self.net {
                net.send_frame(&frame);
            }
        }
        if let Some(ref mut net) = self.net {
            for _ in 0..64 {
                match net.recv_frame() {
                    Some(frame) => self.nic.receive(&frame),
                    None => break,
                }
            }
        }
    }

    /// True once the guest PS/2 mouse is streaming and IRQ12 is enabled.
    pub fn mouse_ready(&self) -> bool {
        self.i8042.mouse_ready()
    }

    /// Queue a relative mouse motion + button state to the guest.
    ///
    /// `buttons`: bit 0 = left, bit 1 = middle, bit 2 = right (X11 convention).
    pub fn push_mouse(&mut self, dx: i32, dy: i32, buttons: u8, wheel: i32) {
        self.i8042.push_mouse(dx, dy, buttons, wheel);
        self.deliver_irqs();
    }

    /// Queue PS/2 keyboard scancode bytes (make/break).
    pub fn push_key(&mut self, bytes: &[u8]) {
        self.i8042.push_key(bytes);
        self.deliver_irqs();
    }

    // ------------------------------------------------------------------
    // Port I/O dispatch
    // ------------------------------------------------------------------

    fn io_in(&mut self, port: u16, size: u8) -> u32 {
        self.io_count += 1;
        let trace = std::env::var_os("FROYO_PCI_TRACE").is_some()
            && matches!(port, 0xCF8..=0xCFF);
        let v = self.io_in_inner(port, size);
        if trace {
            let (rip, rsp) = self.vcpu.get_regs().map(|r| (r.rip, r.rsp)).unwrap_or((0, 0));
            let ram = self.ram();
            let pa = (rsp as usize).wrapping_sub(0xC000_0000) + 8;
            let ret = u32::from_le_bytes(ram[pa..pa + 4].try_into().unwrap_or([0; 4]));
            eprintln!("[pci] in{size} {port:#x} -> {v:#x} rip={rip:#x} ret={ret:#x} (addr latch {:#x})", self.pci_addr_shadow);
        }
        v
    }

    fn io_in_inner(&mut self, port: u16, size: u8) -> u32 {
        let nic_base = self.pci.nic_base;
        if nic_base != 0 && port >= nic_base && port < nic_base.wrapping_add(0x20) {
            return self.nic.read((port - nic_base) as u8, size);
        }
        if self.io_trace && self.io_trace_count < 400 {
            let noisy = matches!(port, 0x3F8..=0x3FF | 0x1F0..=0x1F7 | 0xCF8..=0xCFF | 0x3F6);
            if !noisy {
                let rip = self.vcpu.get_regs().map(|r| r.rip).unwrap_or(0);
                eprintln!("[io] in{size} {port:#x} rip={rip:#x}");
                self.io_trace_count += 1;
            }
        }
        match port {
            // 16550A COM1
            0x3F8..=0x3FF => self.serial.read(port - 0x3F8) as u32,
            // PIIX IDE primary channel + control
            0x1F0..=0x1F7 | 0x3F6 => self.ide.read(port, size),
            // IDE secondary channel (hard disk)
            0x170..=0x177 | 0x376 => {
                if let Some(ref mut hdd) = self.hdd {
                    if port == 0x376 {
                        // Control / alternate status port: return status.
                        hdd.status as u32
                    } else {
                        hdd.read_cmd((port - 0x170) as u16, size)
                    }
                } else {
                    0xFF
                }
            }
            // Bus-master IDE status (BAR4 + 2)
            0xC002 => self.ide.read(port, size),
            // 8042
            0x60 | 0x64 => self.i8042.read(port) as u32,
            // CMOS
            0x71 => self.cmos.read_data() as u32,
            // VGA registers (0x3C0-0x3DF): attribute controller, sequencer,
            // DAC, graphics controller, CRTC.  Return sensible defaults so
            // vesafb can probe the controller without failing.
            0x3C0..=0x3DF => {
                // VGA Misc Output Register (0x3CC) bit 2-3 = clock select,
                // bit 5 = page select, bit 7 = polarity.  Return a sane
                // default (color mode, 28 MHz clock).
                if port == 0x3CC {
                    return 0xE3;
                }
                // Feature Control Register (0x3CA) default.
                if port == 0x3CA {
                    return 0x01;
                }
                // Input Status Register 0 (0x3C2) / 1 (0x3DA): vertical
                // retrace bit (bit 3) = 0 (not in retrace).
                if port == 0x3C2 || port == 0x3DA {
                    return 0x08;
                }
                0
            }
            // PCI config data
            0xCFC..=0xCFF => self.pci.access_data(false, size, (port - 0xCFC) as u8, 0),
            // PCI config address latch is readable back (mechanism #1 probe).
            0xCF8..=0xCFB => {
                let shift = (port - 0xCF8) as u32 * 8;
                let v = self.pci_addr_shadow >> shift;
                match size {
                    1 => v & 0xFF,
                    2 => v & 0xFFFF,
                    _ => v,
                }
            }
            // Fast A20 gate
            0x92 => 0x02,
            // POST port
            0x80 => 0xFF,
            // Everything else floats high.
            _ => 0xFF,
        }
    }

    fn io_out(&mut self, port: u16, size: u8, value: u32) {
        self.io_count += 1;
        let nic_base = self.pci.nic_base;
        if nic_base != 0 && port >= nic_base && port < nic_base.wrapping_add(0x20) {
            self.nic.write((port - nic_base) as u8, size, value);
            return;
        }
        if std::env::var_os("FROYO_PCI_TRACE").is_some() && matches!(port, 0xCF8..=0xCFF) {
            let (rip, rsp) = self.vcpu.get_regs().map(|r| (r.rip, r.rsp)).unwrap_or((0, 0));
            let ram = self.ram();
            let pa = (rsp as usize).wrapping_sub(0xC000_0000) + 8;
            let ret = u32::from_le_bytes(ram[pa..pa + 4].try_into().unwrap_or([0; 4]));
            eprintln!("[pci] out{size} {port:#x} <- {value:#x} rip={rip:#x} ret={ret:#x}");
        }
        if self.io_trace && self.io_trace_count < 400 {
            let noisy = matches!(port, 0x3F8..=0x3FF | 0x1F0..=0x1F7 | 0xCF8..=0xCFF | 0x3F6);
            if !noisy {
                let rip = self.vcpu.get_regs().map(|r| r.rip).unwrap_or(0);
                eprintln!("[io] out{size} {port:#x} <- {value:#x} rip={rip:#x}");
                self.io_trace_count += 1;
            }
        }
        match port {
            0x3F8..=0x3FF => self.serial.write(port - 0x3F8, value as u8),
            0x1F0..=0x1F7 | 0x3F6 => self.ide.write(&self.iso, port, size, value),
            0xC000..=0xC007 => self.ide.write(&self.iso, port, size, value),
            // IDE secondary channel command block (0x170-0x177)
            0x170..=0x177 => {
                if let Some(ref mut hdd) = self.hdd {
                    hdd.write_cmd((port - 0x170) as u16, size, value);
                }
            }
            // IDE secondary channel device control (0x376): soft reset, nIEN.
            0x376 => {
                if let Some(ref mut hdd) = self.hdd {
                    hdd.write_devctl(value as u8);
                }
            }
            0x60 | 0x64 => self.i8042.write(port, value as u8),
            0x70 => self.cmos.write_index(value as u8),
            0x71 => self.cmos.write_data(value as u8),
            // VGA registers (0x3C0-0x3DF): ignore writes; read defaults are
            // handled in io_in_inner.
            0x3C0..=0x3DF => {}
            0xCF8..=0xCFB => {
                // Config address latch: assemble the 32-bit value from any
                // access size/offset, then latch it into the PCI root.
                let base = (port - 0xCF8) as u32 * 8;
                let mut cur = self.pci_addr_shadow;
                for i in 0..size as u32 {
                    let sh = base + 8 * i;
                    if sh < 32 {
                        let b = (value >> (8 * i)) & 0xFF;
                        cur = (cur & !(0xFFu32 << sh)) | (b << sh);
                    }
                }
                self.pci_addr_shadow = cur;
                self.pci.write_addr(cur);
            }
            0xCFC..=0xCFF => {
                let _ = self.pci.access_data(true, size, (port - 0xCFC) as u8, value);
            }
            // Everything else (POST 0x80, A20, PIC/PIT handled by KVM, ISA
            // DMA/PCI edge ports): ignored.
            _ => {}
        }
    }

    // ------------------------------------------------------------------
    // The KVM_RUN loop
    // ------------------------------------------------------------------

    /// Run the vCPU once and service the resulting exit.
    pub fn step(&mut self) -> Result<Step, Error> {
        self.poll_network();
        self.sync_serial_irq();
        self.deliver_irqs();
        let exit = self.vcpu.run()?;
        if self.io_trace {
            let (ip, csb) = match (self.vcpu.get_regs(), self.vcpu.get_sregs()) {
                (Ok(r), Ok(s)) => (r.rip, s.cs.base),
                _ => (0, 0),
            };
            let rip = format!("ip={ip:#x} csb={csb:#x} lin={:#x}", csb + ip);
            let desc = match &exit {
                VcpuExit::In { port, size, count, .. } => format!("IN{size} {port:#x} n={count} {rip}"),
                VcpuExit::Out { port, size, count, .. } => format!("OUT{size} {port:#x} n={count} {rip}"),
                VcpuExit::Hlt => format!("HLT {rip}"),
                VcpuExit::Mmio { phys_addr, len, write, .. } => format!("MMIO {} {phys_addr:#x} len={len} {rip}", if *write {"W"} else {"R"}),
                other => format!("{other:?} {rip}"),
            };
            if self.exit_ring.len() >= 80 { self.exit_ring.pop_front(); }
            self.exit_ring.push_back(desc);
        }
        match exit {
            VcpuExit::In {
                port, size, count, ..
            } => {
                let mut vals = Vec::new();
                for _ in 0..count.max(1) {
                    let v = self.io_in(port, size);
                    vals.push(v);
                }
                if let Some(data) = self.vcpu.io_data_mut(&exit) {
                    for (i, v) in vals.iter().enumerate() {
                        let b = v.to_le_bytes();
                        let off = i * size as usize;
                        for k in 0..size as usize {
                            if off + k < data.len() {
                                data[off + k] = b[k];
                            }
                        }
                    }
                }
                self.deliver_irqs();
                Ok(Step::Running)
            }
            VcpuExit::Out {
                port, size, count, ..
            } => {
                let mut vals = Vec::new();
                if let Some(data) = self.vcpu.io_data(&exit) {
                    for i in 0..count.max(1) {
                        let off = i as usize * size as usize;
                        let mut v = 0u32;
                        for k in 0..size as usize {
                            if let Some(b) = data.get(off + k) {
                                v |= (*b as u32) << (8 * k);
                            }
                        }
                        vals.push(v);
                    }
                }
                for v in vals {
                    self.io_out(port, size, v);
                }
                self.deliver_irqs();
                Ok(Step::Running)
            }
            VcpuExit::Hlt => {
                self.halted_count += 1;
                Ok(Step::Halted)
            }
            VcpuExit::Interrupted => Ok(Step::Running),
            VcpuExit::Shutdown => {
                if self.io_trace {
                    let ram = self.mem.ram();
                    for base in [0x93100usize, 0x1440000usize] {
                        let cnt = ram[base + 0x1e8];
                        eprintln!("[boot] boot_params@{base:#x}: alt_mem_k={:#x} e820_entries={cnt} raw={:02x?}",
                            u32::from_le_bytes(ram[base + 0x1e0..base + 0x1e4].try_into().unwrap()),
                            &ram[base + 0x2d0..base + 0x2d0 + 48]);
                        for i in 0..cnt.min(8) as usize {
                            let e = &ram[base + 0x2d0 + i * 20..base + 0x2d0 + i * 20 + 20];
                            let a = u64::from_le_bytes(e[0..8].try_into().unwrap());
                            let l = u64::from_le_bytes(e[8..16].try_into().unwrap());
                            let t = u32::from_le_bytes(e[16..20].try_into().unwrap());
                            eprintln!("[boot]   e820[{i}] {a:#x}..{:#x} ({l:#x}) type {t}", a + l);
                        }
                    }
                    for e in &self.exit_ring { eprintln!("[ring] {e}"); }
                    let ram = self.mem.ram();
                    eprintln!("[boot] VGA text buffer:");
                    for row in 0..25 {
                        let mut line = String::new();
                        for col in 0..80 {
                            let c = ram[0xB8000 + (row * 80 + col) * 2];
                            line.push(if c >= 0x20 && c < 0x7f { c as char } else { ' ' });
                        }
                        let t = line.trim_end();
                        if !t.is_empty() {
                            eprintln!("[vga] {t}");
                        }
                    }
                    match self.vcpu.get_regs() {
                        Ok(r) => {
                            if let Ok(s) = self.vcpu.get_sregs() {
                                eprintln!("[boot] SHUTDOWN rip={:#x} rsp={:#x} cr0={:#x} cr3={:#x} cs=({:#x},{:#x}) efer={:#x} idt=({:#x},{:#x})",
                                    r.rip, r.rsp, s.cr0, s.cr3, s.cs.selector, s.cs.base, s.efer, s.idt.base, s.idt.limit);
                            } else {
                                eprintln!("[boot] SHUTDOWN rip={:#x} rsp={:#x} (sregs unavailable)", r.rip, r.rsp);
                            }
                        }
                        Err(e) => eprintln!("[boot] SHUTDOWN (regs unavailable: {e})"),
                    }
                }
                Ok(Step::Shutdown)
            }
            VcpuExit::Mmio {
                phys_addr,
                len,
                write,
                ..
            } => {
                // No MMIO devices are modelled (the framebuffer is RAM). Log
                // the first accesses to help bring-up, otherwise ignore.
                if self.io_count < 200 {
                    eprintln!(
                        "[vmm] unhandled MMIO {} phys={phys_addr:#x} len={len}",
                        if write { "write" } else { "read" }
                    );
                }
                Ok(Step::Running)
            }
            VcpuExit::Exception {
                vector,
                error_code,
            } => Err(Error::VcpuFault(format!(
                "unhandled guest exception vector={vector} error={error_code}"
            ))),
            VcpuExit::FailEntry { reason } => {
                Err(Error::VcpuFault(format!("VM entry failed: {reason:#x}")))
            }
            VcpuExit::InternalError { suberror, data } => Err(Error::VcpuFault(format!(
                "internal error suberror={suberror} data={data:?}"
            ))),
            other => Err(Error::VcpuFault(format!("unhandled exit {other:?}"))),
        }
    }

    /// Run until the guest shuts down (or `max_steps` KVM_RUNs, for tests).
    pub fn run_until_shutdown(&mut self, max_steps: u64) -> Result<u64, Error> {
        for i in 0..max_steps {
            match self.step()? {
                Step::Running | Step::Halted => {}
                Step::Shutdown => return Ok(i),
            }
        }
        Ok(max_steps)
    }
}

/// Set the initial real-mode vCPU state to enter the kernel's setup block.
fn setup_vcpu(vcpu: &Vcpu, boot: &LoadedBoot) -> Result<(), Error> {
    let e = &boot.entry;
    let mut regs = vcpu.get_regs()?;
    regs.rip = e.eip;
    regs.rsp = e.esp;
    regs.rflags = 0x2;
    vcpu.set_regs(&regs)?;

    let mut s = vcpu.get_sregs()?;
    // Real-mode code segment: CS:IP = 9020:0000 -> 0x90200.
    s.cs.base = e.cs_base;
    s.cs.selector = e.cs;
    s.cs.limit = 0xFFFF;
    s.cs.ty = 0xB; // code, read/accessed
    s.cs.s = 1;
    s.cs.present = 1;
    s.cs.dpl = 0;
    s.cs.db = 0;
    s.cs.l = 0;
    s.cs.g = 0;
    s.cs.avl = 0;
    s.cs.unusable = 0;
    // Data/stack segments base 0x90000.
    for seg in [&mut s.ds, &mut s.es, &mut s.ss] {
        *seg = froyo_kvm::KvmSegment {
            base: e.ds_base,
            limit: 0xFFFF,
            selector: e.ds,
            ty: 0x3, // data, read/write/accessed
            present: 1,
            dpl: 0,
            db: 0,
            s: 1,
            l: 0,
            g: 0,
            avl: 0,
            unusable: 0,
            padding: 0,
        };
    }
    for seg in [&mut s.fs, &mut s.gs] {
        *seg = froyo_kvm::KvmSegment {
            base: 0,
            limit: 0xFFFF,
            selector: 0,
            ty: 0x3,
            present: 1,
            dpl: 0,
            db: 0,
            s: 1,
            l: 0,
            g: 0,
            avl: 0,
            unusable: 0,
            padding: 0,
        };
    }
    // Real mode: PE=0, PG=0. ET=1.
    s.cr0 = (s.cr0 & !((1 << 0) | (1 << 31) | (1 << 1))) | (1 << 4);
    s.cr4 = 0;
    s.efer = 0;
    s.idt.base = 0;
    s.idt.limit = 0xFFFF;
    s.gdt.base = 0;
    s.gdt.limit = 0xFFFF;
    vcpu.set_sregs(&s)?;
    Ok(())
}
