//! Error types for the KVM bindings.

use thiserror::Error;

/// Convenience result alias used across this crate.
pub type Result<T> = std::result::Result<T, Error>;

/// Errors produced when talking to `/dev/kvm`.
#[derive(Debug, Error)]
pub enum Error {
    /// `/dev/kvm` could not be opened (missing, permissions, …).
    #[error("cannot open /dev/kvm: {source}")]
    OpenKvm {
        /// Underlying OS error.
        source: std::io::Error,
    },

    /// An `ioctl` failed.
    #[error("ioctl {request:#x} on fd {fd} failed ({context}): {source}")]
    Ioctl {
        /// The ioctl request number that failed.
        request: u64,
        /// The file descriptor it was issued on.
        fd: libc::c_int,
        /// Human-readable context (which operation).
        context: &'static str,
        /// Underlying OS error.
        source: std::io::Error,
    },

    /// `mmap` of the vCPU run region failed.
    #[error("mmap of vCPU run region failed: {0}")]
    Mmap(#[source] std::io::Error),

    /// The running kernel reports an unexpected KVM API version.
    #[error("unexpected KVM API version: expected {expected}, got {got}")]
    ApiVersion {
        /// Version this crate was written against.
        expected: u32,
        /// Version reported by the kernel.
        got: u32,
    },

    /// A requested capability is not supported by this kernel.
    #[error("capability {0} is not supported by this KVM")]
    UnsupportedCapability(u32),

    /// An operation was attempted in an invalid state.
    #[error("invalid state: {0}")]
    InvalidState(&'static str),
}

impl Error {
    /// Build an [`Error::Ioctl`] from the current `errno`.
    pub(crate) fn ioctl(request: u64, fd: libc::c_int, context: &'static str) -> Error {
        Error::Ioctl {
            request,
            fd,
            context,
            source: std::io::Error::last_os_error(),
        }
    }
}