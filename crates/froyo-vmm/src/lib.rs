//! # froyo-vmm
//!
//! The virtual machine core: guest memory map, device emulation, and the
//! `KVM_RUN` dispatch loop that routes I/O exits to the right device.
//!
//! ## Planned responsibilities (milestones M2–M6)
//!
//! - guest RAM map (32-bit layout, see `docs/ARCHITECTURE.md` §3), including
//!   the shared-memory framebuffer slot owned by the host;
//! - device emulation:
//!   - **Intel PIIX IDE** + **ATAPI CD-ROM** serving the ISO (`/dev/sr0`),
//!   - **Intel 8042** PS/2 controller (mouse → evdev → Android EventHub),
//!   - **shared-memory framebuffer** (vesafb → `/dev/fb0`),
//!   - **16550 UART** at `0x3F8` (debug console);
//! - the `KVM_RUN` loop dispatching [`froyo_kvm::VcpuExit`] to devices.
//!
//! ## Milestone M1 (this commit)
//!
//! Skeleton only: proves the [`Kvm`]/[`Vm`] wiring compiles and links. Devices
//! and the run loop land in M2–M5.

use froyo_kvm::{Kvm, Vm};

/// The machine under construction: holds the KVM device and the VM.
pub struct Machine {
    kvm: Kvm,
    vm: Vm,
}

impl Machine {
    /// Open `/dev/kvm` and create the VM (no memory, no devices yet).
    pub fn new() -> froyo_kvm::Result<Self> {
        let kvm = Kvm::open()?;
        let vm = kvm.create_vm()?;
        Ok(Machine { kvm, vm })
    }

    /// Borrow the underlying [`Vm`] (memslots, vCPU creation, irqchip).
    pub fn vm(&self) -> &Vm {
        &self.vm
    }

    /// Borrow the [`Kvm`] device handle.
    pub fn kvm(&self) -> &Kvm {
        &self.kvm
    }
}

impl Default for Machine {
    fn default() -> Self {
        Self::new().expect("create KVM machine")
    }
}