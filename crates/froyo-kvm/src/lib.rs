//! # froyo-kvm
//!
//! Hand-written Rust bindings to the Linux **KVM** ABI (`/dev/kvm`).
//!
//! The project's build constraint is *zero external downloads*, so instead of
//! pulling a crate like `kvm-ioctls`, the subset of the KVM interface needed
//! by `froyo-x11-rust` is implemented directly here. Struct layouts and ioctl
//! numbers are transcribed from the local system UAPI headers
//! (`/usr/include/linux/kvm.h`, `/usr/include/x86_64-linux-gnu/asm/kvm.h`);
//! the KVM ABI is stable, so these definitions are forward-compatible.
//!
//! ## Layers
//!
//! - [`sys`] — the raw ABI: structures, ioctl numbers, exit reasons, caps.
//! - [`Kvm`] / [`Vm`] — safe-ish wrappers over the device and a machine.
//! - [`Vcpu`] / [`VcpuExit`] — a vCPU and the classification of `KVM_RUN`.
//!
//! ## Example (self-test shape)
//!
//! ```no_run
//! use froyo_kvm::{cap, Kvm};
//!
//! let kvm = Kvm::open().unwrap();
//! assert!(kvm.api_version().unwrap() >= 12);
//! let vm = kvm.create_vm().unwrap();
//! if kvm.check_extension(cap::IRQCHIP).unwrap() {
//!     vm.create_irqchip().unwrap();
//! }
//! let vcpu = vm.create_vcpu(&kvm, 0).unwrap();
//! let regs = vcpu.get_regs().unwrap();
//! let _ = regs.rip;
//! ```

mod error;
mod vm;
mod vcpu;

/// The raw KVM ABI (structures, ioctls, exit reasons, capabilities).
pub mod sys;

pub use crate::error::{Error, Result};
pub use crate::sys::{
    cap, exit, KvmCpuidEntry2, KvmDtable, KvmFpu, KvmRegs, KvmSegment, KvmSregs,
    KvmUserspaceMemoryRegion, API_VERSION,
};
pub use crate::vm::{Kvm, Vm};
pub use crate::vcpu::{Vcpu, VcpuExit};

#[cfg(test)]
mod tests {
    use super::*;

    /// Open `/dev/kvm`, or `None` (skipping the test) when unavailable.
    fn kvm_or_skip() -> Option<Kvm> {
        match Kvm::open() {
            Ok(k) => Some(k),
            Err(e) => {
                eprintln!("skipping: /dev/kvm unavailable ({e})");
                None
            }
        }
    }

    #[test]
    fn opens_and_reports_api_version() {
        let Some(kvm) = kvm_or_skip() else { return };
        let v = kvm.api_version().unwrap();
        assert!(v >= 12, "KVM API version {v} is older than expected");
    }

    #[test]
    fn creates_vm_vcpu_irqchip_pit() {
        let Some(kvm) = kvm_or_skip() else { return };
        let vm = kvm.create_vm().unwrap();

        if kvm.check_extension(cap::IRQCHIP).unwrap() {
            vm.create_irqchip().unwrap();
        }
        if kvm.check_extension(cap::PIT2).unwrap() {
            vm.create_pit2().unwrap();
        }

        let vcpu = vm.create_vcpu(&kvm, 0).unwrap();
        assert_eq!(vcpu.id(), 0);

        // A fresh vCPU is readable; just exercise the accessors.
        let regs = vcpu.get_regs().unwrap();
        let sregs = vcpu.get_sregs().unwrap();
        let _ = (regs.rip, sregs.cs.selector);
    }

    #[test]
    fn memslot_registers() {
        let Some(kvm) = kvm_or_skip() else { return };
        let vm = kvm.create_vm().unwrap();
        // KVM requires the backing memory to be page-aligned (the real VMM
        // mmaps guest RAM page-aligned, so this mirrors production use).
        let size = 4096;
        let buf = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_ne!(buf, libc::MAP_FAILED, "mmap failed");
        vm.set_user_memory_region(0, 0x1000, size as u64, buf as u64)
            .unwrap();
        unsafe { libc::munmap(buf, size) };
    }

    #[test]
    fn ioctl_numbers_match_known_values() {
        // Sanity-check a few encodings against the values the kernel uses.
        assert_eq!(sys::KVM_GET_API_VERSION, 0xAE00);
        assert_eq!(sys::KVM_CREATE_VM, 0xAE01);
        assert_eq!(sys::KVM_RUN, 0xAE80);
        // _IOR(KVMIO, 0x81, struct kvm_regs{144}) = 0x8090AE81
        assert_eq!(sys::KVM_GET_REGS, 0x8090_AE81);
    }
}