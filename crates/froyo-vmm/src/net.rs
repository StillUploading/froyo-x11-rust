//! User-mode network backend.
//!
//! The emulated NE2000 exchanges Ethernet frames over a `SOCK_DGRAM` Unix
//! socketpair with a `slirp4netns` child process (`--netns-type=tapfd`).
//! That gives the guest DHCP/DNS/NAT/TCP/UDP through the host's network
//! without requiring root, TAP setup, or extra Rust crates.

use std::io::{Read, Write};
use std::os::unix::io::RawFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub struct NetBackend {
    fd: RawFd,
    child: Child,
    api_socket: Option<PathBuf>,
}

impl NetBackend {
    /// Start `slirp4netns` attached to one end of a socketpair.
    /// When `api_socket` is supplied, the QMP-like control socket is enabled.
    pub fn spawn(api_socket: Option<PathBuf>) -> Option<Self> {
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
        cmd.args(["--netns-type=tapfd"]);
        if let Some(ref path) = api_socket {
            let _ = std::fs::remove_file(path);
            cmd.arg(format!("--api-socket={}", path.display()));
        }
        cmd.arg("3")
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
        Some(Self { fd: host_fd, child, api_socket })
    }

    /// Expose a host TCP port to a guest TCP port via the slirp4netns API.
    pub fn add_hostfwd(&self, host_port: u16, guest_addr: &str, guest_port: u16) -> bool {
        let Some(ref path) = self.api_socket else {
            return false;
        };
        let req = format!(
            "{{\"execute\":\"add_hostfwd\",\"arguments\":{{\"proto\":\"tcp\",\"host_addr\":\"127.0.0.1\",\"host_port\":{host_port},\"guest_addr\":\"{guest_addr}\",\"guest_port\":{guest_port}}}}}"
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut stream = loop {
            match UnixStream::connect(path) {
                Ok(s) => break s,
                Err(_) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => {
                    eprintln!("[net] API socket connect failed: {e}");
                    return false;
                }
            }
        };
        if stream.write_all(req.as_bytes()).is_err() {
            return false;
        }
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let mut resp = String::new();
        let _ = stream.read_to_string(&mut resp);
        if resp.contains("\"return\"") {
            eprintln!("[adb] forwarding 127.0.0.1:{host_port} -> guest {guest_addr}:{guest_port}");
            true
        } else {
            eprintln!("[adb] hostfwd failed: {resp}");
            false
        }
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
        if let Some(ref path) = self.api_socket {
            let _ = std::fs::remove_file(path);
        }
    }
}
