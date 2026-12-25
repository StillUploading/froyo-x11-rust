//! Raw bindings to the Linux KVM ABI.
//!
//! Every struct layout and ioctl number here is transcribed from the *local*
//! system UAPI headers (`/usr/include/linux/kvm.h` and
//! `/usr/include/x86_64-linux-gnu/asm/kvm.h`). Nothing is downloaded: the KVM
//! ABI is stable, so these definitions work across kernel versions.
//!
//! # Safety
//!
//! This module is the unsafe core of the crate (raw pointers, ioctls, mmaps).
//! The safe wrappers live in [`crate::vm`] and [`crate::vcpu`].

use std::mem::size_of;

// ---------------------------------------------------------------------------
// ioctl number construction (mirrors <asm-generic/ioctl.h>)
// ---------------------------------------------------------------------------

const IOC_NRBITS: u32 = 8;
const IOC_TYPEBITS: u32 = 8;
const IOC_SIZEBITS: u32 = 14;
#[allow(dead_code)] // documents the layout; not needed by the shift math
const IOC_DIRBITS: u32 = 2;

const IOC_NRSHIFT: u32 = 0;
const IOC_TYPESHIFT: u32 = IOC_NRBITS + IOC_NRSHIFT;
const IOC_SIZESHIFT: u32 = IOC_TYPESHIFT + IOC_TYPEBITS;
const IOC_DIRSHIFT: u32 = IOC_SIZESHIFT + IOC_SIZEBITS;

const IOC_NONE: u32 = 0;
/// Data flows user-space -> kernel.
const IOC_WRITE: u32 = 1;
/// Data flows kernel -> user-space.
const IOC_READ: u32 = 2;

const fn ioc(dir: u32, ty: u32, nr: u32, size: u32) -> u64 {
    ((dir << IOC_DIRSHIFT) | (ty << IOC_TYPESHIFT) | (nr << IOC_NRSHIFT) | (size << IOC_SIZESHIFT))
        as u64
}

const fn ioc_none(ty: u32, nr: u32) -> u64 {
    ioc(IOC_NONE, ty, nr, 0)
}
const fn ioc_write(ty: u32, nr: u32, size: u32) -> u64 {
    ioc(IOC_WRITE, ty, nr, size)
}
const fn ioc_read(ty: u32, nr: u32, size: u32) -> u64 {
    ioc(IOC_READ, ty, nr, size)
}
const fn ioc_rw(ty: u32, nr: u32, size: u32) -> u64 {
    ioc(IOC_READ | IOC_WRITE, ty, nr, size)
}

/// The KVM ioctl magic (`KVMIO` in `<asm/kvm.h>`).
pub const KVMIO: u32 = 0xAE;

/// The KVM API version this crate is written against.
pub const API_VERSION: u32 = 12;

// ---------------------------------------------------------------------------
// UAPI structures (transcribed 1:1 from linux/kvm.h + asm/kvm.h)
// ---------------------------------------------------------------------------

/// `struct kvm_userspace_memory_region` — one guest RAM slot.
#[repr(C)]
pub struct KvmUserspaceMemoryRegion {
    /// Slot index.
    pub slot: u32,
    /// [`KVM_MEM_*`] flags.
    pub flags: u32,
    /// Guest physical start address.
    pub guest_phys_addr: u64,
    /// Region size in bytes.
    pub memory_size: u64,
    /// Host virtual address of the backing memory.
    pub userspace_addr: u64,
}

/// `struct kvm_segment`.
#[repr(C)]
pub struct KvmSegment {
    /// Segment base.
    pub base: u64,
    /// Segment limit.
    pub limit: u32,
    /// Segment selector.
    pub selector: u16,
    /// Segment type (the C field is `type`, a Rust keyword).
    pub ty: u8,
    /// Present bit.
    pub present: u8,
    /// Descriptor privilege level.
    pub dpl: u8,
    /// Default/big bit.
    pub db: u8,
    /// Scope (0 = system, 1 = code/data).
    pub s: u8,
    /// Long-mode bit.
    pub l: u8,
    /// Granularity bit.
    pub g: u8,
    /// AVL bit.
    pub avl: u8,
    /// Unusable bit.
    pub unusable: u8,
    /// Padding to keep the 24-byte layout.
    pub padding: u8,
}

/// `struct kvm_dtable`.
#[repr(C)]
pub struct KvmDtable {
    /// Table base.
    pub base: u64,
    /// Table limit.
    pub limit: u16,
    /// Padding.
    pub padding: [u16; 3],
}

/// `struct kvm_sregs` — segment/control registers.
#[repr(C)]
pub struct KvmSregs {
    /// CS.
    pub cs: KvmSegment,
    /// DS.
    pub ds: KvmSegment,
    /// ES.
    pub es: KvmSegment,
    /// FS.
    pub fs: KvmSegment,
    /// GS.
    pub gs: KvmSegment,
    /// SS.
    pub ss: KvmSegment,
    /// Task register.
    pub tr: KvmSegment,
    /// LDT.
    pub ldt: KvmSegment,
    /// GDT.
    pub gdt: KvmDtable,
    /// IDT.
    pub idt: KvmDtable,
    /// CR0.
    pub cr0: u64,
    /// CR2.
    pub cr2: u64,
    /// CR3.
    pub cr3: u64,
    /// CR4.
    pub cr4: u64,
    /// CR8.
    pub cr8: u64,
    /// EFER (IA32_EFER).
    pub efer: u64,
    /// APIC base MSR.
    pub apic_base: u64,
    /// Interrupt injection bitmap.
    pub interrupt_bitmap: [u64; 4],
}

/// `struct kvm_regs` — general-purpose registers + RIP/RFLAGS.
#[repr(C)]
pub struct KvmRegs {
    /// RAX.
    pub rax: u64,
    /// RBX.
    pub rbx: u64,
    /// RCX.
    pub rcx: u64,
    /// RDX.
    pub rdx: u64,
    /// RSI.
    pub rsi: u64,
    /// RDI.
    pub rdi: u64,
    /// RSP.
    pub rsp: u64,
    /// RBP.
    pub rbp: u64,
    /// R8.
    pub r8: u64,
    /// R9.
    pub r9: u64,
    /// R10.
    pub r10: u64,
    /// R11.
    pub r11: u64,
    /// R12.
    pub r12: u64,
    /// R13.
    pub r13: u64,
    /// R14.
    pub r14: u64,
    /// R15.
    pub r15: u64,
    /// RIP.
    pub rip: u64,
    /// RFLAGS.
    pub rflags: u64,
}

/// `struct kvm_fpu`.
#[repr(C)]
pub struct KvmFpu {
    /// x87 registers.
    pub fpr: [[u8; 16]; 8],
    /// x87 control word.
    pub fcw: u16,
    /// x87 status word.
    pub fsw: u16,
    /// x87 tag word (fxsave format).
    pub ftwx: u8,
    /// Padding.
    pub pad1: u8,
    /// Last opcode.
    pub last_opcode: u16,
    /// Last instruction pointer.
    pub last_ip: u64,
    /// Last data pointer.
    pub last_dp: u64,
    /// SSE registers.
    pub xmm: [[u8; 16]; 16],
    /// MXCSR.
    pub mxcsr: u32,
    /// Padding.
    pub pad2: u32,
}

/// `struct kvm_msr_entry`.
#[repr(C)]
pub struct KvmMsrEntry {
    /// MSR index.
    pub index: u32,
    /// Reserved.
    pub reserved: u32,
    /// MSR value.
    pub data: u64,
}

/// `struct kvm_msrs` (a flexible array of [`KvmMsrEntry`] follows).
#[repr(C)]
pub struct KvmMsrs {
    /// Number of entries.
    pub nmsrs: u32,
    /// Padding.
    pub pad: u32,
}

/// `struct kvm_msr_list` (a flexible array of u32 indices follows).
#[repr(C)]
pub struct KvmMsrList {
    /// Number of indices.
    pub nmsrs: u32,
}

/// `struct kvm_cpuid_entry2`.
#[repr(C)]
pub struct KvmCpuidEntry2 {
    /// CPUID function (EAX).
    pub function: u32,
    /// CPUID index (ECX for sub-leaves).
    pub index: u32,
    /// Flags ([`KVM_CPUID_FLAG_*`]).
    pub flags: u32,
    /// EAX result.
    pub eax: u32,
    /// EBX result.
    pub ebx: u32,
    /// ECX result.
    pub ecx: u32,
    /// EDX result.
    pub edx: u32,
    /// Padding.
    pub padding: [u32; 3],
}

/// `struct kvm_cpuid2` (a flexible array of [`KvmCpuidEntry2`] follows).
#[repr(C)]
pub struct KvmCpuid2 {
    /// Number of entries.
    pub nent: u32,
    /// Padding.
    pub padding: u32,
}

/// `struct kvm_clock_data`.
#[repr(C)]
pub struct KvmClockData {
    /// Guest clock (ns).
    pub clock: u64,
    /// Flags.
    pub flags: u32,
    /// Padding.
    pub pad0: u32,
    /// Realtime offset.
    pub realtime: u64,
    /// Host TSC at `clock`.
    pub host_tsc: u64,
    /// Padding.
    pub pad: [u32; 4],
}

/// `struct kvm_pit_config` (for `KVM_CREATE_PIT2`).
#[repr(C)]
pub struct KvmPitConfig {
    /// PIT flags.
    pub flags: u32,
    /// Padding.
    pub pad: [u32; 15],
}

/// `struct kvm_enable_cap`.
#[repr(C)]
pub struct KvmEnableCap {
    /// Capability number.
    pub cap: u32,
    /// Flags.
    pub flags: u32,
    /// Capability arguments.
    pub args: [u64; 4],
    /// Padding.
    pub pad: [u8; 64],
}

/// `struct kvm_irq_level` (for `KVM_IRQ_LINE`).
#[repr(C)]
pub struct KvmIrqLevel {
    /// IRQ number (GSI).
    pub irq: u32,
    /// New level.
    pub level: u32,
}

/// `struct kvm_lapic_state`.
#[repr(C)]
pub struct KvmLapicState {
    /// Opaque LAPIC register file.
    pub regs: [u8; 0x400],
}

// --- struct kvm_run ---------------------------------------------------------

/// `kvm_run.io` payload.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct KvmRunIo {
    /// [`exit::IO_IN`] or [`exit::IO_OUT`].
    pub direction: u8,
    /// Access size in bytes (1/2/4/8).
    pub size: u8,
    /// I/O port.
    pub port: u16,
    /// Number of string iterations.
    pub count: u32,
    /// Offset (from the start of `kvm_run`) of the data buffer.
    pub data_offset: u64,
}

/// `kvm_run.mmio` payload.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct KvmRunMmio {
    /// Physical address accessed.
    pub phys_addr: u64,
    /// Data (up to 8 bytes).
    pub data: [u8; 8],
    /// Access length.
    pub len: u32,
    /// Non-zero for writes.
    pub is_write: u8,
}

/// `kvm_run.hypercall` payload.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct KvmRunHypercall {
    /// Hypercall number.
    pub nr: u64,
    /// Arguments.
    pub args: [u64; 6],
    /// Return value.
    pub ret: u64,
}

/// `kvm_run.fail_entry` payload.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct KvmRunFailEntry {
    /// Hardware entry failure reason.
    pub hardware_entry_failure_reason: u64,
    /// vCPU id.
    pub cpu: u32,
}

/// `kvm_run.ex` payload.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct KvmRunException {
    /// Exception vector.
    pub exception: u32,
    /// Exception error code.
    pub error_code: u32,
}

/// `kvm_run.internal` payload.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct KvmRunInternalError {
    /// Sub-error code.
    pub suberror: u32,
    /// Number of valid `data` entries.
    pub ndata: u32,
    /// Error data.
    pub data: [u64; 16],
}

/// Tagged union of the `kvm_run` exit payloads (only the members we use are
/// declared; all share the same base offset, matching the kernel layout).
#[derive(Clone, Copy)]
#[repr(C)]
pub union KvmRunUnion {
    /// `KVM_EXIT_UNKNOWN`.
    pub hw: KvmRunFailEntry,
    /// `KVM_EXIT_FAIL_ENTRY`.
    pub fail_entry: KvmRunFailEntry,
    /// `KVM_EXIT_EXCEPTION`.
    pub exception: KvmRunException,
    /// `KVM_EXIT_IO`.
    pub io: KvmRunIo,
    /// `KVM_EXIT_MMIO`.
    pub mmio: KvmRunMmio,
    /// `KVM_EXIT_HYPERCALL`.
    pub hypercall: KvmRunHypercall,
    /// `KVM_EXIT_INTERNAL_ERROR`.
    pub internal: KvmRunInternalError,
}

/// `struct kvm_run` — the shared region between KVM and user-space.
#[repr(C)]
pub struct KvmRun {
    /// Ask KVM to open an interrupt window before the next `KVM_RUN`.
    pub request_interrupt_window: u8,
    /// Set to 1 to make `KVM_RUN` exit immediately.
    pub immediate_exit: u8,
    /// Padding.
    pub padding1: [u8; 6],
    /// Why `KVM_RUN` stopped (see [`exit`]).
    pub exit_reason: u32,
    /// Whether the vCPU is ready for interrupt injection.
    pub ready_for_interrupt_injection: u8,
    /// Guest IF flag.
    pub if_flag: u8,
    /// Exit flags.
    pub flags: u16,
    /// CR8 (TPR).
    pub cr8: u64,
    /// APIC base MSR.
    pub apic_base: u64,
    /// Exit-specific payload (union).
    pub u: KvmRunUnion,
}

// ---------------------------------------------------------------------------
// ioctl numbers
// ---------------------------------------------------------------------------

/// `KVM_GET_API_VERSION`
pub const KVM_GET_API_VERSION: u64 = ioc_none(KVMIO, 0x00);
/// `KVM_CREATE_VM`
pub const KVM_CREATE_VM: u64 = ioc_none(KVMIO, 0x01);
/// `KVM_GET_MSR_INDEX_LIST`
pub const KVM_GET_MSR_INDEX_LIST: u64 = ioc_rw(KVMIO, 0x02, size_of::<KvmMsrList>() as u32);
/// `KVM_CHECK_EXTENSION`
pub const KVM_CHECK_EXTENSION: u64 = ioc_none(KVMIO, 0x03);
/// `KVM_GET_VCPU_MMAP_SIZE`
pub const KVM_GET_VCPU_MMAP_SIZE: u64 = ioc_none(KVMIO, 0x04);
/// `KVM_GET_SUPPORTED_CPUID`
pub const KVM_GET_SUPPORTED_CPUID: u64 = ioc_rw(KVMIO, 0x05, size_of::<KvmCpuid2>() as u32);
/// `KVM_CREATE_VCPU`
pub const KVM_CREATE_VCPU: u64 = ioc_none(KVMIO, 0x41);
/// `KVM_SET_USER_MEMORY_REGION`
pub const KVM_SET_USER_MEMORY_REGION: u64 =
    ioc_write(KVMIO, 0x46, size_of::<KvmUserspaceMemoryRegion>() as u32);
/// `KVM_SET_TSS_ADDR`
pub const KVM_SET_TSS_ADDR: u64 = ioc_none(KVMIO, 0x47);
/// `KVM_CREATE_IRQCHIP`
pub const KVM_CREATE_IRQCHIP: u64 = ioc_none(KVMIO, 0x60);
/// `KVM_IRQ_LINE`
pub const KVM_IRQ_LINE: u64 = ioc_write(KVMIO, 0x61, size_of::<KvmIrqLevel>() as u32);
/// `KVM_CREATE_PIT`
pub const KVM_CREATE_PIT: u64 = ioc_none(KVMIO, 0x64);
/// `KVM_CREATE_PIT2`
pub const KVM_CREATE_PIT2: u64 = ioc_write(KVMIO, 0x77, size_of::<KvmPitConfig>() as u32);
/// `KVM_SET_CLOCK`
pub const KVM_SET_CLOCK: u64 = ioc_write(KVMIO, 0x7B, size_of::<KvmClockData>() as u32);
/// `KVM_GET_CLOCK`
pub const KVM_GET_CLOCK: u64 = ioc_read(KVMIO, 0x7C, size_of::<KvmClockData>() as u32);
/// `KVM_RUN`
pub const KVM_RUN: u64 = ioc_none(KVMIO, 0x80);
/// `KVM_GET_REGS`
pub const KVM_GET_REGS: u64 = ioc_read(KVMIO, 0x81, size_of::<KvmRegs>() as u32);
/// `KVM_SET_REGS`
pub const KVM_SET_REGS: u64 = ioc_write(KVMIO, 0x82, size_of::<KvmRegs>() as u32);
/// `KVM_GET_SREGS`
pub const KVM_GET_SREGS: u64 = ioc_read(KVMIO, 0x83, size_of::<KvmSregs>() as u32);
/// `KVM_SET_SREGS`
pub const KVM_SET_SREGS: u64 = ioc_write(KVMIO, 0x84, size_of::<KvmSregs>() as u32);
/// `KVM_GET_MSRS`
pub const KVM_GET_MSRS: u64 = ioc_rw(KVMIO, 0x88, size_of::<KvmMsrs>() as u32);
/// `KVM_SET_MSRS`
pub const KVM_SET_MSRS: u64 = ioc_write(KVMIO, 0x89, size_of::<KvmMsrs>() as u32);
/// `KVM_GET_FPU`
pub const KVM_GET_FPU: u64 = ioc_read(KVMIO, 0x8C, size_of::<KvmFpu>() as u32);
/// `KVM_SET_FPU`
pub const KVM_SET_FPU: u64 = ioc_write(KVMIO, 0x8D, size_of::<KvmFpu>() as u32);
/// `KVM_GET_LAPIC`
pub const KVM_GET_LAPIC: u64 = ioc_read(KVMIO, 0x8E, size_of::<KvmLapicState>() as u32);
/// `KVM_SET_LAPIC`
pub const KVM_SET_LAPIC: u64 = ioc_write(KVMIO, 0x8F, size_of::<KvmLapicState>() as u32);
/// `KVM_SET_CPUID2`
pub const KVM_SET_CPUID2: u64 = ioc_write(KVMIO, 0x90, size_of::<KvmCpuid2>() as u32);
/// `KVM_GET_CPUID2`
pub const KVM_GET_CPUID2: u64 = ioc_rw(KVMIO, 0x91, size_of::<KvmCpuid2>() as u32);
/// `KVM_NMI`
pub const KVM_NMI: u64 = ioc_none(KVMIO, 0x9A);
/// `KVM_ENABLE_CAP`
pub const KVM_ENABLE_CAP: u64 = ioc_write(KVMIO, 0xA3, size_of::<KvmEnableCap>() as u32);

// ---------------------------------------------------------------------------
// exit reasons / directions / capabilities
// ---------------------------------------------------------------------------

/// Values of `kvm_run.exit_reason` (authoritative, from `<linux/kvm.h>`).
pub mod exit {
    /// `KVM_EXIT_UNKNOWN`.
    pub const UNKNOWN: u32 = 0;
    /// `KVM_EXIT_EXCEPTION`.
    pub const EXCEPTION: u32 = 1;
    /// `KVM_EXIT_IO`.
    pub const IO: u32 = 2;
    /// `KVM_EXIT_HYPERCALL`.
    pub const HYPERCALL: u32 = 3;
    /// `KVM_EXIT_DEBUG`.
    pub const DEBUG: u32 = 4;
    /// `KVM_EXIT_HLT`.
    pub const HLT: u32 = 5;
    /// `KVM_EXIT_MMIO`.
    pub const MMIO: u32 = 6;
    /// `KVM_EXIT_IRQ_WINDOW_OPEN`.
    pub const IRQ_WINDOW_OPEN: u32 = 7;
    /// `KVM_EXIT_SHUTDOWN`.
    pub const SHUTDOWN: u32 = 8;
    /// `KVM_EXIT_FAIL_ENTRY`.
    pub const FAIL_ENTRY: u32 = 9;
    /// `KVM_EXIT_INTR`.
    pub const INTR: u32 = 10;
    /// `KVM_EXIT_SET_TPR`.
    pub const SET_TPR: u32 = 11;
    /// `KVM_EXIT_TPR_ACCESS`.
    pub const TPR_ACCESS: u32 = 12;
    /// `KVM_EXIT_NMI`.
    pub const NMI: u32 = 16;
    /// `KVM_EXIT_INTERNAL_ERROR`.
    pub const INTERNAL_ERROR: u32 = 17;
    /// `KVM_EXIT_SYSTEM_EVENT`.
    pub const SYSTEM_EVENT: u32 = 24;
    /// `KVM_EXIT_IOAPIC_EOI`.
    pub const IOAPIC_EOI: u32 = 26;
    /// `KVM_EXIT_HYPERV`.
    pub const HYPERV: u32 = 27;

    /// `kvm_run.io.direction`: guest reads from a port.
    pub const IO_IN: u8 = 0;
    /// `kvm_run.io.direction`: guest writes to a port.
    pub const IO_OUT: u8 = 1;
}

/// Capability numbers for `KVM_CHECK_EXTENSION` / `KVM_ENABLE_CAP`.
pub mod cap {
    /// `KVM_CAP_IRQCHIP`.
    pub const IRQCHIP: u32 = 0;
    /// `KVM_CAP_USER_MEMORY`.
    pub const USER_MEMORY: u32 = 3;
    /// `KVM_CAP_IRQFD`.
    pub const IRQFD: u32 = 32;
    /// `KVM_CAP_PIT2`.
    pub const PIT2: u32 = 33;
    /// `KVM_CAP_XSAVE`.
    pub const XSAVE: u32 = 55;
    /// `KVM_CAP_ASYNC_PF`.
    pub const ASYNC_PF: u32 = 59;
}

// ---------------------------------------------------------------------------
// raw helper
// ---------------------------------------------------------------------------

/// Issue a KVM ioctl. `arg` is the third ioctl argument (pass `0` when unused).
///
/// Returns the raw ioctl return value on success.
pub(crate) fn ioctl(fd: libc::c_int, request: u64, context: &'static str, arg: usize) -> crate::error::Result<usize> {
    let ret = unsafe { libc::ioctl(fd, request as libc::c_ulong, arg) };
    if ret == -1 {
        Err(crate::error::Error::ioctl(request, fd, context))
    } else {
        Ok(ret as usize)
    }
}