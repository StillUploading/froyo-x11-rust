//! # froyo-x11
//!
//! The desktop surface: an **X11 window** that shows the guest framebuffer and
//! feeds mouse input back into the emulated PS/2 controller.
//!
//! ## Planned responsibilities (milestones M4 / M5)
//!
//! - open a connection to the X server (`DISPLAY`) and create a window sized
//!   to the guest framebuffer mode;
//! - blit the shared-memory linear framebuffer into the window each frame
//!   (`XPutImage`, or `XShmPutImage` when MIT-SHM is available);
//! - capture mouse motion / button / wheel events and emit them as PS/2 mouse
//!   packets for `froyo-vmm`'s 8042 device;
//! - talk to `libX11` through hand-written FFI (the library is present on the
//!   system; no crate download needed).
//!
//! No public API yet — it lands with milestone M4.