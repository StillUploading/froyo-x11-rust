//! Safe-ish wrappers: [`Kvm`] (the `/dev/kvm` device) and [`Vm`] (a machine).

use crate::error::{Error, Result};
use crate::sys;
use crate::vcpu::Vcpu;

/// The `/dev/kvm` device: the entry point for creating VMs.
pub struct Kvm {
    fd: libc::c_int,
}

impl Kvm {
    /// Open `/dev/kvm`.
    pub fn open() -> Result<Self> {
        let path = std::ffi::CString::new("/dev/kvm").expect("static C string");
        let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDWR | libc::O_CLOEXEC) };
        if fd < 0 {
            return Err(Error::OpenKvm {
                source: std::io::Error::last_os_error(),
            });
        }
        Ok(Kvm { fd })
    }

    /// KVM API version reported by the kernel (expect [`sys::API_VERSION`]).
    pub fn api_version(&self) -> Result<u32> {
        let v = sys::ioctl(self.fd, sys::KVM_GET_API_VERSION, "KVM_GET_API_VERSION", 0)?;
        Ok(v as u32)
    }

    /// Whether a capability is available (`KVM_CHECK_EXTENSION`).
    pub fn check_extension(&self, cap: u32) -> Result<bool> {
        let v = sys::ioctl(self.fd, sys::KVM_CHECK_EXTENSION, "KVM_CHECK_EXTENSION", cap as usize)?;
        Ok(v > 0)
    }

    /// Bytes to `mmap` per vCPU for its `kvm_run` region.
    pub fn vcpu_mmap_size(&self) -> Result<usize> {
        let v = sys::ioctl(self.fd, sys::KVM_GET_VCPU_MMAP_SIZE, "KVM_GET_VCPU_MMAP_SIZE", 0)?;
        Ok(v)
    }

    /// Query the CPUID feature set supported by KVM on this host
    /// (`KVM_GET_SUPPORTED_CPUID`).
    ///
    /// Returns a ready-to-send buffer: a `kvm_cpuid2` header followed by its
    /// `kvm_cpuid_entry2` array. The kernel's default vCPU CPUID is a bare
    /// 486-era model; copying the supported set into the vCPU is what makes
    /// modern instructions (and a 586+ CPUID) visible to the guest.
    pub fn supported_cpuid(&self) -> Result<Vec<u8>> {
        const ENTRY_SIZE: usize = std::mem::size_of::<sys::KvmCpuidEntry2>();
        let max = 256usize;
        let mut buf = vec![0u8; 8 + max * ENTRY_SIZE];
        buf[0..4].copy_from_slice(&(max as u32).to_le_bytes());
        sys::ioctl(
            self.fd,
            sys::KVM_GET_SUPPORTED_CPUID,
            "KVM_GET_SUPPORTED_CPUID",
            buf.as_mut_ptr() as usize,
        )?;
        let nent = u32::from_le_bytes(buf[0..4].try_into().unwrap()) as usize;
        if nent > max {
            return Err(Error::InvalidState("KVM_GET_SUPPORTED_CPUID nent too large"));
        }
        buf.truncate(8 + nent * ENTRY_SIZE);
        Ok(buf)
    }

    /// Create a new VM (`KVM_CREATE_VM`).
    pub fn create_vm(&self) -> Result<Vm> {
        let fd = sys::ioctl(self.fd, sys::KVM_CREATE_VM, "KVM_CREATE_VM", 0)?;
        Ok(Vm { fd: fd as libc::c_int })
    }
}

impl Drop for Kvm {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

/// A virtual machine: memory slots + vCPU creation + in-kernel devices.
pub struct Vm {
    fd: libc::c_int,
}

impl Vm {
    /// Map a host buffer as a guest physical memory region (a "memslot").
    ///
    /// `userspace_addr` is the host virtual address of `memory_size` bytes of
    /// memory that will appear at guest physical address `guest_phys_addr`.
    ///
    /// # Requirements
    ///
    /// KVM requires `userspace_addr` to be **page-aligned** and `memory_size`
    /// to be a multiple of the page size; otherwise the ioctl returns
    /// `EINVAL`. The VMM therefore backs guest RAM with page-aligned `mmap`.
    pub fn set_user_memory_region(
        &self,
        slot: u32,
        guest_phys_addr: u64,
        memory_size: u64,
        userspace_addr: u64,
    ) -> Result<()> {
        let region = sys::KvmUserspaceMemoryRegion {
            slot,
            flags: 0,
            guest_phys_addr,
            memory_size,
            userspace_addr,
        };
        sys::ioctl(
            self.fd,
            sys::KVM_SET_USER_MEMORY_REGION,
            "KVM_SET_USER_MEMORY_REGION",
            &region as *const _ as usize,
        )?;
        Ok(())
    }

    /// Create vCPU `id`, mmap-ing its `kvm_run` region.
    ///
    /// Needs the [`Kvm`] handle to query the run-region size.
    pub fn create_vcpu(&self, kvm: &Kvm, id: u32) -> Result<Vcpu> {
        let fd = sys::ioctl(self.fd, sys::KVM_CREATE_VCPU, "KVM_CREATE_VCPU", id as usize)?;
        Vcpu::new(fd as libc::c_int, id, kvm.vcpu_mmap_size()?)
    }

    /// Create the in-kernel programmable interrupt controller (PIC + IOAPIC).
    pub fn create_irqchip(&self) -> Result<()> {
        sys::ioctl(self.fd, sys::KVM_CREATE_IRQCHIP, "KVM_CREATE_IRQCHIP", 0)?;
        Ok(())
    }

    /// Create the in-kernel 8254 programmable interval timer (PIT2 variant).
    pub fn create_pit2(&self) -> Result<()> {
        let cfg = sys::KvmPitConfig {
            flags: 0,
            pad: [0; 15],
        };
        sys::ioctl(
            self.fd,
            sys::KVM_CREATE_PIT2,
            "KVM_CREATE_PIT2",
            &cfg as *const _ as usize,
        )?;
        Ok(())
    }

    /// Set the guest physical address of the TSS page (needed by some
    /// in-kernel irqchip setups).
    pub fn set_tss_addr(&self, addr: u64) -> Result<()> {
        sys::ioctl(self.fd, sys::KVM_SET_TSS_ADDR, "KVM_SET_TSS_ADDR", addr as usize)?;
        Ok(())
    }

    /// Drive a level-triggered IRQ line (requires an irqchip).
    pub fn irq_line(&self, irq: u32, level: bool) -> Result<()> {
        let il = sys::KvmIrqLevel {
            irq,
            level: u32::from(level),
        };
        sys::ioctl(self.fd, sys::KVM_IRQ_LINE, "KVM_IRQ_LINE", &il as *const _ as usize)?;
        Ok(())
    }
}

impl Drop for Vm {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}