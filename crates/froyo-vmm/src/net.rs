//! User-mode network backend.
//!
//! The emulated NE2000 exchanges Ethernet frames over a `SOCK_DGRAM` Unix
//! socketpair with a `slirp4netns` child process (`--netns-type=tapfd`).
//! That gives the guest DHCP/DNS/NAT/TCP/UDP through the host's network
//! without requiring root, TAP setup, or extra Rust crates.

use std::os::unix::io::RawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};

pub struct NetBackend {
    fd: RawFd,
    child: Child,
}

impl NetBackend {
    /// Start `slirp4netns` attached to one end of a socketpair.
    pub fn spawn() -> Option<Self> {
        let mut fds = [0 as libc::c_int; 2];
        let rc = unsafe {
            libc::socketpair(
                libc::AF_UNIX,
                libc::SOCK_DGRAM,
                0,
                fds.as_mut_ptr(),
            )
        };
        if rc != 0 {
            eprintln!("[net] socketpair failed: {}", std::io::Error::last_os_error());
            return None;
        }
        let (host_fd, child_fd) = (fds[0], fds[1]);
        unsafe {
            for fd in [host_fd, child_fd] {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                if flags >= 0 {
                    libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                }
                let fdflags = libc::fcntl(fd, libc::F_GETFD);
                if fdflags >= 0 {
                    libc::fcntl(fd, libc::F_SETFD, fdflags | libc::FD_CLOEXEC);
                }
            }
        }

        let mut cmd = Command::new("slirp4netns");
        cmd.args(["--netns-type=tapfd", "3"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        unsafe {
            cmd.pre_exec(move || {
                if libc::dup2(child_fd, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                eprintln!("[net] slirp4netns unavailable: {e}");
                unsafe { libc::close(host_fd); libc::close(child_fd); }
                return None;
            }
        };
        unsafe { libc::close(child_fd); }
        eprintln!("[net] user-mode network started (slirp4netns, 10.0.2.0/24)");
        Some(Self { fd: host_fd, child })
    }

    pub fn send_frame(&mut self, frame: &[u8]) {
        let mut off = 0usize;
        while off < frame.len() {
            let n = unsafe {
                libc::write(
                    self.fd,
                    frame[off..].as_ptr() as *const libc::c_void,
                    frame.len() - off,
                )
            };
            if n > 0 {
                off += n as usize;
            } else {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                // Non-blocking socket full: drop this frame (TCP will retry).
                break;
            }
        }
    }

    pub fn recv_frame(&mut self) -> Option<Vec<u8>> {
        let mut buf = [0u8; 2048];
        loop {
            let n = unsafe {
                libc::recv(
                    self.fd,
                    buf.as_mut_ptr() as *mut libc::c_void,
                    buf.len(),
                    libc::MSG_DONTWAIT,
                )
            };
            if n > 0 {
                return Some(buf[..n as usize].to_vec());
            }
            if n < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
            }
            return None;
        }
    }
}

impl Drop for NetBackend {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        unsafe { libc::close(self.fd); }
    }
}
