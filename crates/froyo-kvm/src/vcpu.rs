//! [`Vcpu`]: one virtual CPU, plus [`VcpuExit`] classification of `KVM_RUN`.

use crate::error::{Error, Result};
use crate::sys;

/// Why `KVM_RUN` stopped, carrying the payload the device layer needs.
#[derive(Debug, Clone)]
pub enum VcpuExit {
    /// Guest executed `IN` from a port; the data lives in the run region.
    In {
        /// Source port.
        port: u16,
        /// Access width in bytes.
        size: u8,
        /// String-iteration count.
        count: u32,
        /// Offset of the data buffer within the run region.
        data_offset: u64,
    },
    /// Guest executed `OUT` to a port; the data lives in the run region.
    Out {
        /// Destination port.
        port: u16,
        /// Access width in bytes.
        size: u8,
        /// String-iteration count.
        count: u32,
        /// Offset of the data buffer within the run region.
        data_offset: u64,
    },
    /// Guest touched an unmapped MMIO physical address.
    Mmio {
        /// Physical address.
        phys_addr: u64,
        /// Up to 8 bytes of data.
        data: [u8; 8],
        /// Access length.
        len: u32,
        /// `true` for a write.
        write: bool,
    },
    /// Guest executed `HLT`.
    Hlt,
    /// `KVM_RUN` was interrupted by a host signal before any guest exit.
    Interrupted,
    /// Guest shut down (triple fault / shutdown port).
    Shutdown,
    /// A KVM hypercall (`KVM_HC_*`).
    Hypercall {
        /// Hypercall number.
        nr: u64,
        /// Arguments.
        args: [u64; 6],
    },
    /// VM entry failed (hardware error).
    FailEntry {
        /// Failure reason.
        reason: u64,
    },
    /// The guest raised an exception KVM could not deliver.
    Exception {
        /// Exception vector.
        vector: u32,
        /// Error code (if any).
        error_code: u32,
    },
    /// An internal KVM error.
    InternalError {
        /// Sub-error code.
        suberror: u32,
        /// Error data.
        data: Vec<u64>,
    },
    /// Any other exit reason (should not occur in normal operation).
    Unknown(u32),
}

/// A single virtual CPU.
///
/// The vCPU owns its `kvm_run` mmap and its file descriptor; both are released
/// on [`Drop`]. A `Vcpu` may be moved to another thread (it is `Send`), but it
/// must not be *used* concurrently from two threads.
pub struct Vcpu {
    fd: libc::c_int,
    id: u32,
    run: *mut sys::KvmRun,
    run_size: usize,
}

// The raw `kvm_run` pointer is only ever touched through `&mut self` methods,
// so moving a Vcpu between threads is sound as long as one thread uses it at
// a time (the same contract as the fd).
unsafe impl Send for Vcpu {}

impl Vcpu {
    pub(crate) fn new(fd: libc::c_int, id: u32, mmap_size: usize) -> Result<Self> {
        if mmap_size < std::mem::size_of::<sys::KvmRun>() {
            return Err(Error::InvalidState(
                "kvm_run mmap region smaller than struct kvm_run",
            ));
        }
        let run = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                mmap_size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        if run == libc::MAP_FAILED {
            return Err(Error::Mmap(std::io::Error::last_os_error()));
        }
        Ok(Vcpu {
            fd,
            id,
            run: run as *mut sys::KvmRun,
            run_size: mmap_size,
        })
    }

    /// This vCPU's id.
    pub fn id(&self) -> u32 {
        self.id
    }

    /// Enter the guest (`KVM_RUN`) and return the exit classification.
    ///
    /// A host signal (e.g. a periodic timer used to refresh the X11 window
    /// while the guest is halted) returns [`VcpuExit::Interrupted`] instead of
    /// looping inside `KVM_RUN` forever.
    pub fn run(&mut self) -> Result<VcpuExit> {
        // Safety: `self.run` points at this vCPU's mmap'd kvm_run and no
        // other reference is live across the ioctl.
        unsafe { (*self.run).immediate_exit = 0 };
        match sys::ioctl(self.fd, sys::KVM_RUN, "KVM_RUN", 0) {
            Ok(_) => {}
            Err(Error::Ioctl { source, .. }) if source.raw_os_error() == Some(libc::EINTR) => {
                return Ok(VcpuExit::Interrupted);
            }
            Err(e) => return Err(e),
        }
        // Safety: KVM_RUN returned 0, so the run region holds a valid,
        // freshly-written exit; `classify` reads only the matching member.
        Ok(unsafe { classify(&*self.run) })
    }

    /// Slice over the I/O data buffer of the most recent `KVM_EXIT_IO`.
    ///
    /// `exit` must be the value just returned by [`Vcpu::run`].
    pub fn io_data(&self, exit: &VcpuExit) -> Option<&[u8]> {
        let (data_offset, count, size) = match exit {
            VcpuExit::In {
                data_offset,
                count,
                size,
                ..
            }
            | VcpuExit::Out {
                data_offset,
                count,
                size,
                ..
            } => (*data_offset, *count, *size),
            _ => return None,
        };
        let len = count as usize * size as usize;
        if self.run_size < data_offset as usize + len {
            return None;
        }
        // Safety: `data_offset .. data_offset+len` lies inside the mmap'd run
        // region for as long as `&self` (and thus the mapping) is alive.
        Some(unsafe {
            std::slice::from_raw_parts(self.run.cast::<u8>().add(data_offset as usize), len)
        })
    }

    /// Mutable slice over the I/O data buffer of the most recent `KVM_EXIT_IO`.
    ///
    /// For `IN` exits the device layer writes the value the guest should read
    /// here; for `OUT` exits it reads what the guest wrote.
    pub fn io_data_mut(&mut self, exit: &VcpuExit) -> Option<&mut [u8]> {
        let (data_offset, count, size) = match exit {
            VcpuExit::In {
                data_offset,
                count,
                size,
                ..
            }
            | VcpuExit::Out {
                data_offset,
                count,
                size,
                ..
            } => (*data_offset, *count, *size),
            _ => return None,
        };
        let len = count as usize * size as usize;
        if self.run_size < data_offset as usize + len {
            return None;
        }
        // Safety: the region lies inside the mmap'd run area (checked above).
        Some(unsafe {
            std::slice::from_raw_parts_mut(self.run.cast::<u8>().add(data_offset as usize), len)
        })
    }

    /// Install a CPUID feature set previously returned by
    /// [`Kvm::supported_cpuid`](crate::Kvm::supported_cpuid)
    /// (`KVM_SET_CPUID2`).
    pub fn set_cpuid(&self, cpuid: &[u8]) -> Result<()> {
        if cpuid.len() < 8 {
            return Err(Error::InvalidState("cpuid buffer too short"));
        }
        // Safety: the buffer header + entries are read-only for the ioctl.
        sys::ioctl(self.fd, sys::KVM_SET_CPUID2, "KVM_SET_CPUID2", cpuid.as_ptr() as usize)?;
        Ok(())
    }

    /// Read general-purpose registers + RIP/RFLAGS.
    pub fn get_regs(&self) -> Result<sys::KvmRegs> {
        let mut regs = std::mem::MaybeUninit::zeroed();
        sys::ioctl(
            self.fd,
            sys::KVM_GET_REGS,
            "KVM_GET_REGS",
            &mut regs as *mut _ as usize,
        )?;
        // Safety: KVM_GET_REGS fully initializes the struct on success.
        Ok(unsafe { regs.assume_init() })
    }

    /// Write general-purpose registers + RIP/RFLAGS.
    pub fn set_regs(&self, regs: &sys::KvmRegs) -> Result<()> {
        sys::ioctl(
            self.fd,
            sys::KVM_SET_REGS,
            "KVM_SET_REGS",
            regs as *const _ as usize,
        )?;
        Ok(())
    }

    /// Read segment registers and control registers.
    pub fn get_sregs(&self) -> Result<sys::KvmSregs> {
        let mut sregs = std::mem::MaybeUninit::zeroed();
        sys::ioctl(
            self.fd,
            sys::KVM_GET_SREGS,
            "KVM_GET_SREGS",
            &mut sregs as *mut _ as usize,
        )?;
        // Safety: KVM_GET_SREGS fully initializes the struct on success.
        Ok(unsafe { sregs.assume_init() })
    }

    /// Write segment registers and control registers.
    pub fn set_sregs(&self, sregs: &sys::KvmSregs) -> Result<()> {
        sys::ioctl(
            self.fd,
            sys::KVM_SET_SREGS,
            "KVM_SET_SREGS",
            sregs as *const _ as usize,
        )?;
        Ok(())
    }
}

impl Drop for Vcpu {
    fn drop(&mut self) {
        if !self.run.is_null() {
            unsafe { libc::munmap(self.run as *mut libc::c_void, self.run_size) };
        }
        unsafe { libc::close(self.fd) };
    }
}

/// Classify a `kvm_run` after `KVM_RUN` returned.
///
/// # Safety
///
/// `run` must point at a run region whose `exit_reason` was just set by KVM.
/// Only the union member matching `exit_reason` is read, which is the active
/// member by the KVM tagged-union discipline.
fn classify(run: &sys::KvmRun) -> VcpuExit {
    match run.exit_reason {
        sys::exit::IO => {
            // Safety: exit_reason == IO => `io` is the active union member.
            let io = unsafe { &run.u.io };
            let (port, size, count, data_offset) = (io.port, io.size, io.count, io.data_offset);
            if io.direction == sys::exit::IO_IN {
                VcpuExit::In {
                    port,
                    size,
                    count,
                    data_offset,
                }
            } else {
                VcpuExit::Out {
                    port,
                    size,
                    count,
                    data_offset,
                }
            }
        }
        sys::exit::MMIO => {
            let m = unsafe { &run.u.mmio };
            VcpuExit::Mmio {
                phys_addr: m.phys_addr,
                data: m.data,
                len: m.len,
                write: m.is_write != 0,
            }
        }
        sys::exit::HLT => VcpuExit::Hlt,
        sys::exit::SHUTDOWN => VcpuExit::Shutdown,
        sys::exit::HYPERCALL => {
            let h = unsafe { &run.u.hypercall };
            VcpuExit::Hypercall { nr: h.nr, args: h.args }
        }
        sys::exit::FAIL_ENTRY => {
            let f = unsafe { &run.u.fail_entry };
            VcpuExit::FailEntry {
                reason: f.hardware_entry_failure_reason,
            }
        }
        sys::exit::EXCEPTION => {
            let e = unsafe { &run.u.exception };
            VcpuExit::Exception {
                vector: e.exception,
                error_code: e.error_code,
            }
        }
        sys::exit::INTERNAL_ERROR => {
            let i = unsafe { &run.u.internal };
            let n = (i.ndata as usize).min(i.data.len());
            VcpuExit::InternalError {
                suberror: i.suberror,
                data: i.data[..n].to_vec(),
            }
        }
        other => VcpuExit::Unknown(other),
    }
}