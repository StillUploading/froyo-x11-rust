//! # froyo-x11
//!
//! An **X11 window** that polls the guest framebuffer and feeds mouse motion
//! back into the emulated PS/2 controller.
//!
//! libX11 is bound by **hand-written FFI** (the library is present on the
//! system; no crate download needed).
//!
//! ## Pixel format
//!
//! The guest framebuffer is BGRA8888 in little-endian memory (VBE mode
//! `0x1FF`: red@16, green@8, blue@0). On a little-endian host the in-memory
//! u32 of a pixel is `0xAARRGGBB`, which a standard X11 truecolor visual
//! interprets as R=bits16-23, G=bits8-15, B=bits0-7 — exactly the guest
//! convention. So we can copy the guest pixels straight into the XImage
//! without any channel swap.

use std::os::raw::c_char;

use libc::{c_int, c_long, c_uint, c_ulong};

const ZPIXMAP: c_int = 2;

const BUTTON_PRESS_MASK: c_long = 1 << 2;
const BUTTON_RELEASE_MASK: c_long = 1 << 3;
const POINTER_MOTION_MASK: c_long = 1 << 6;
const ENTER_WINDOW_MASK: c_long = 1 << 4;
const LEAVE_WINDOW_MASK: c_long = 1 << 5;
const STRUCTURE_NOTIFY_MASK: c_long = 1 << 17;
const KEY_PRESS_MASK: c_long = 1 << 0;
const KEY_RELEASE_MASK: c_long = 1 << 1;
const KEY_PRESS: c_int = 2;
const KEY_RELEASE: c_int = 3;
const BUTTON_PRESS: c_int = 4;
const CONFIGURE_NOTIFY: c_int = 22;
const XA_ATOM: c_ulong = 4;
const PROP_MODE_REPLACE: c_int = 0;

const BUTTON1_MASK: c_uint = 1 << 8; // left
const BUTTON2_MASK: c_uint = 1 << 9; // middle
const BUTTON3_MASK: c_uint = 1 << 10; // right

/// X11 `XKeyEvent` layout (64-bit Linux, `c_ulong` = 8 bytes).
#[repr(C)]
struct XKeyEvent {
    _type: c_int,
    _pad: c_int,
    _serial: c_ulong,
    _send_event: c_int,
    _pad2: c_int,
    _display: *mut libc::c_void,
    _window: c_ulong,
    _root: c_ulong,
    _subwindow: c_ulong,
    _time: c_ulong,
    _x: c_int,
    _y: c_int,
    _x_root: c_int,
    _y_root: c_int,
    _state: c_uint,
    keycode: c_uint,
    _same_screen: c_int,
}

/// X11 `XConfigureEvent` layout (fields we need; matches Xlib on 64-bit).
#[repr(C)]
struct XConfigureEvent {
    _type: c_int,
    _pad: c_int,
    _serial: c_ulong,
    _send_event: c_int,
    _pad2: c_int,
    _display: *mut libc::c_void,
    _event: c_ulong,
    _window: c_ulong,
    _x: c_int,
    _y: c_int,
    width: c_int,
    height: c_int,
    _border_width: c_int,
    _pad3: c_int,
    _above: c_ulong,
    _override_redirect: c_int,
}

#[link(name = "X11")]
extern "C" {
    fn XOpenDisplay(display_name: *const c_char) -> *mut libc::c_void;
    fn XCloseDisplay(display: *mut libc::c_void) -> c_int;
    fn XDefaultScreen(display: *mut libc::c_void) -> c_int;
    fn XRootWindow(display: *mut libc::c_void, screen_number: c_int) -> c_ulong;
    fn XBlackPixel(display: *mut libc::c_void, screen_number: c_int) -> c_ulong;
    fn XCreateSimpleWindow(
        display: *mut libc::c_void,
        parent: c_ulong,
        x: c_int,
        y: c_int,
        width: c_uint,
        height: c_uint,
        border_width: c_uint,
        border: c_ulong,
        background: c_ulong,
    ) -> c_ulong;
    fn XMapWindow(display: *mut libc::c_void, w: c_ulong);
    fn XFlush(display: *mut libc::c_void);
    fn XCreateGC(
        display: *mut libc::c_void,
        w: c_ulong,
        valuemask: c_ulong,
        values: *mut libc::c_void,
    ) -> c_ulong;
    fn XPutImage(
        display: *mut libc::c_void,
        d: c_ulong,
        gc: c_ulong,
        image: *mut libc::c_void,
        src_x: c_int,
        src_y: c_int,
        dest_x: c_int,
        dest_y: c_int,
        width: c_uint,
        height: c_uint,
    );
    fn XCreateImage(
        display: *mut libc::c_void,
        visual: *mut libc::c_void,
        depth: c_uint,
        format: c_int,
        offset: c_int,
        data: *mut c_char,
        width: c_uint,
        height: c_uint,
        bitmap_pad: c_int,
        bytes_per_line: c_int,
    ) -> *mut libc::c_void;
    fn XPending(display: *mut libc::c_void) -> c_int;
    fn XNextEvent(display: *mut libc::c_void, event_return: *mut libc::c_void);
    fn XQueryPointer(
        display: *mut libc::c_void,
        w: c_ulong,
        root_return: *mut c_ulong,
        child_return: *mut c_ulong,
        root_x_return: *mut c_int,
        root_y_return: *mut c_int,
        win_x_return: *mut c_int,
        win_y_return: *mut c_int,
        mask_return: *mut c_uint,
    ) -> c_int;
    fn XSelectInput(display: *mut libc::c_void, w: c_ulong, event_mask: c_long);
    fn XStoreName(display: *mut libc::c_void, w: c_ulong, window_name: *const c_char);
    fn XInternAtom(
        display: *mut libc::c_void,
        atom_name: *const c_char,
        only_if_exists: c_int,
    ) -> c_ulong;
    fn XSetWMProtocols(
        display: *mut libc::c_void,
        w: c_ulong,
        protocols: *mut c_ulong,
        count: c_int,
    );
    fn XLookupKeysym(key_event: *mut XKeyEvent, index: c_int) -> c_ulong;
    fn XSetInputFocus(
        display: *mut libc::c_void,
        w: c_ulong,
        revert_to: c_int,
        time: c_ulong,
    );
    fn XChangeProperty(
        display: *mut libc::c_void,
        w: c_ulong,
        property: c_ulong,
        type_: c_ulong,
        format: c_int,
        mode: c_int,
        data: *const u8,
        nelements: c_int,
    );
    fn XFree(data: *mut libc::c_void) -> c_int;
}

/// Absolute pointer position in guest-framebuffer coordinates.
///
/// `y` is positive **downwards** (X11 convention); the caller is responsible
/// for flipping it for `Machine::push_mouse` (which expects positive = up).
pub struct MouseEvent {
    pub x: i32,
    pub y: i32,
    pub buttons: u8, // bit 0 = left, bit 1 = middle, bit 2 = right
    pub _wheel: i32,
}

/// One key press/release from the X11 window, as an X11 KeySym.
#[derive(Debug, Clone, Copy)]
pub struct KeyEvent {
    pub pressed: bool,
    pub keysym: c_ulong,
}

pub struct X11 {
    display: *mut libc::c_void,
    window: c_ulong,
    gc: c_ulong,
    image: *mut libc::c_void,
    /// Guest framebuffer dimensions.
    width: c_int,
    height: c_int,
    /// Current X11 client-area dimensions (may be larger than the guest FB,
    /// e.g. after the window is maximized).
    out_width: c_int,
    out_height: c_int,
    /// Scratch pixel buffer (scaled to `out_width × out_height`) copied into
    /// the XImage on each blit.
    pixels: Vec<u32>,
    /// Precomputed nearest-neighbour X mapping (dest x -> source x).
    xmap: Vec<usize>,
    /// Last guest framebuffer content, to skip unchanged frames.
    last_fb: Vec<u32>,
    has_last_fb: bool,
    closed: bool,
    keys: Vec<KeyEvent>,
}

impl X11 {
    /// Open the X display (`$DISPLAY`) and create a window of the given size.
    pub fn new(title: &str, width: u32, height: u32) -> Result<Self, String> {
        unsafe {
            let display = XOpenDisplay(std::ptr::null());
            if display.is_null() {
                return Err("cannot open X display (is $DISPLAY set?)".to_string());
            }

            let screen = XDefaultScreen(display);
            let root = XRootWindow(display, screen);
            let black = XBlackPixel(display, screen);

            let window = XCreateSimpleWindow(
                display, root, 0, 0, width, height, 0, black, black,
            );

            let title = std::ffi::CString::new(title).map_err(|e| e.to_string())?;
            XStoreName(display, window, title.as_ptr());

            XSelectInput(
                display,
                window,
                BUTTON_PRESS_MASK
                    | BUTTON_RELEASE_MASK
                    | POINTER_MOTION_MASK
                    | ENTER_WINDOW_MASK
                    | LEAVE_WINDOW_MASK
                    | STRUCTURE_NOTIFY_MASK
                    | KEY_PRESS_MASK
                    | KEY_RELEASE_MASK,
            );

            let atom = XInternAtom(
                display,
                b"WM_DELETE_WINDOW\0".as_ptr() as *const c_char,
                0,
            );
            XSetWMProtocols(display, window, &atom as *const c_ulong as *mut c_ulong, 1);

            // Ask the window manager to start maximized (EWMH).
            let net_wm_state = XInternAtom(
                display,
                b"_NET_WM_STATE\0".as_ptr() as *const c_char,
                0,
            );
            let max_horz = XInternAtom(
                display,
                b"_NET_WM_STATE_MAXIMIZED_HORZ\0".as_ptr() as *const c_char,
                0,
            );
            let max_vert = XInternAtom(
                display,
                b"_NET_WM_STATE_MAXIMIZED_VERT\0".as_ptr() as *const c_char,
                0,
            );
            let states = [max_horz, max_vert];
            XChangeProperty(
                display,
                window,
                net_wm_state,
                XA_ATOM,
                32,
                PROP_MODE_REPLACE,
                states.as_ptr() as *const u8,
                2,
            );

            XMapWindow(display, window);
            XFlush(display);

            let mut pixels = vec![0u32; (width * height) as usize];
            let image = XCreateImage(
                display,
                std::ptr::null_mut(),
                24,
                ZPIXMAP,
                0,
                pixels.as_mut_ptr() as *mut c_char,
                width,
                height,
                32,
                (width * 4) as c_int,
            );
            if image.is_null() {
                XCloseDisplay(display);
                return Err("XCreateImage failed".to_string());
            }

            let gc = XCreateGC(display, window, 0, std::ptr::null_mut());
            let xmap: Vec<usize> = (0..width as usize).collect();

            Ok(Self {
                display,
                window,
                gc,
                image,
                width: width as c_int,
                height: height as c_int,
                out_width: width as c_int,
                out_height: height as c_int,
                pixels,
                xmap,
                last_fb: vec![0u32; (width * height) as usize],
                has_last_fb: false,
                closed: false,
                keys: Vec::new(),
            })
        }
    }

    /// Copy the guest framebuffer (`BGRA8888`, `width × height`) into the
    /// window and push it to the X server.
    pub fn blit(&mut self, fb: &[u8]) {
        let sw = self.width as usize;
        let sh = self.height as usize;
        let ow = self.out_width as usize;
        let oh = self.out_height as usize;
        assert!(sw * sh * 4 <= fb.len(), "framebuffer too small for mode");
        let src = unsafe { std::slice::from_raw_parts(fb.as_ptr() as *const u32, sw * sh) };

        // Skip the entire scaling + X11 transfer when the guest is idle.
        if self.has_last_fb && self.last_fb.as_slice() == src {
            return;
        }
        self.last_fb.copy_from_slice(src);
        self.has_last_fb = true;

        if sw == ow && sh == oh {
            self.pixels.copy_from_slice(src);
        } else {
            // Nearest-neighbour scale with precomputed X map: only one
            // division per output row instead of one per pixel.
            for y in 0..oh {
                let sy = y * sh / oh;
                let srow = &src[sy * sw..(sy + 1) * sw];
                let drow = &mut self.pixels[y * ow..(y + 1) * ow];
                for x in 0..ow {
                    drow[x] = srow[self.xmap[x]];
                }
            }
        }
        unsafe {
            XPutImage(
                self.display,
                self.window,
                self.gc,
                self.image,
                0,
                0,
                0,
                0,
                self.out_width as c_uint,
                self.out_height as c_uint,
            );
            XFlush(self.display);
        }
    }

    fn resize_output(&mut self, width: c_int, height: c_int) {
        if width <= 0 || height <= 0 || (width == self.out_width && height == self.out_height) {
            return;
        }
        self.out_width = width;
        self.out_height = height;
        self.pixels = vec![0u32; (width as usize) * (height as usize)];
        let sw = self.width as usize;
        self.xmap = (0..width as usize)
            .map(|x| x * sw / width as usize)
            .collect();
        self.has_last_fb = false; // force a redraw into the new XImage
        unsafe {
            if !self.image.is_null() {
                XFree(self.image);
            }
            self.image = XCreateImage(
                self.display,
                std::ptr::null_mut(),
                24,
                ZPIXMAP,
                0,
                self.pixels.as_mut_ptr() as *mut c_char,
                width as c_uint,
                height as c_uint,
                32,
                width * 4,
            );
        }
    }

    /// Drain pending X11 events and report the current pointer position in
    /// guest-framebuffer coordinates. Returns `None` while the pointer is
    /// outside the window or if `XQueryPointer` fails.
    pub fn poll_mouse(&mut self) -> Option<MouseEvent> {
        unsafe {
            while XPending(self.display) > 0 {
                // XEvent is a 24-long union (192 bytes on 64-bit).
                let mut ev = [0u64; 24];
                XNextEvent(self.display, ev.as_mut_ptr() as *mut libc::c_void);
                let evtype = ev[0] as c_int;
                // A ClientMessage (e.g. WM_DELETE_WINDOW) means the user wants
                // to close the window.
                if evtype == 33 {
                    self.closed = true;
                } else if evtype == BUTTON_PRESS {
                    // Clicking the guest surface focuses the window so keyboard
                    // input works even with a click-to-type window manager.
                    XSetInputFocus(self.display, self.window, 2, 0);
                } else if evtype == CONFIGURE_NOTIFY {
                    let cfg = ev.as_ptr() as *const XConfigureEvent;
                    let (nw, nh) = ((*cfg).width, (*cfg).height);
                    self.resize_output(nw, nh);
                } else if evtype == KEY_PRESS || evtype == KEY_RELEASE {
                    let key = ev.as_mut_ptr() as *mut XKeyEvent;
                    let keysym = XLookupKeysym(key, 0);
                    self.keys.push(KeyEvent {
                        pressed: evtype == KEY_PRESS,
                        keysym: keysym as c_ulong,
                    });
                }
            }

            let mut root = 0u64;
            let mut child = 0u64;
            let mut _rx = 0i32;
            let mut _ry = 0i32;
            let mut wx = 0i32;
            let mut wy = 0i32;
            let mut mask = 0u32;
            let ok = XQueryPointer(
                self.display,
                self.window,
                &mut root as *mut u64 as *mut c_ulong,
                &mut child as *mut u64 as *mut c_ulong,
                &mut _rx,
                &mut _ry,
                &mut wx,
                &mut wy,
                &mut mask as *mut u32 as *mut c_uint,
            );
            if ok == 0 || wx < 0 || wy < 0 || wx >= self.out_width || wy >= self.out_height {
                return None;
            }

            let buttons = (((mask & BUTTON1_MASK) != 0) as u8)
                | (((mask & BUTTON2_MASK) != 0) as u8) << 1
                | (((mask & BUTTON3_MASK) != 0) as u8) << 2;

            // Map the window-local pixel back into guest framebuffer coordinates.
            let gx = wx * self.width / self.out_width;
            let gy = wy * self.height / self.out_height;

            Some(MouseEvent {
                x: gx,
                y: gy,
                buttons,
                _wheel: 0,
            })
        }
    }

    /// Drain key events collected by `poll_mouse`.
    pub fn take_keys(&mut self) -> Vec<KeyEvent> {
        std::mem::take(&mut self.keys)
    }

    pub fn closed(&self) -> bool {
        self.closed
    }
}

impl Drop for X11 {
    fn drop(&mut self) {
        unsafe {
            if !self.display.is_null() {
                let _ = XCloseDisplay(self.display);
            }
        }
    }
}
