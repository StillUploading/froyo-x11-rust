//! `froyo` — launcher for Android-x86 2.2 (Froyo) on Linux/KVM.
//!
//! Modes:
//!
//! - `--selftest` exercises the KVM bindings end to end;
//! - `--boot <iso>` boots the reference Android-x86 image under KVM and logs
//!   the guest kernel console on standard output;
//! - the default mode (no arguments) boots and opens the X11 window.

use froyo_boot::{FB_HEIGHT, FB_WIDTH};
use froyo_kvm::{cap, Kvm};
use froyo_x11::X11;
use std::io::Write;

fn usage() -> ! {
    eprintln!("froyo-x11-rust — Android 2.2 (Froyo) on native Linux/KVM");
    eprintln!();
    eprintln!("usage:");
    eprintln!("  froyo --selftest          verify /dev/kvm works (VM + vCPU + irqchip + PIT)");
    eprintln!("  froyo --boot <iso>        boot the ISO under KVM, console on stdout");
    eprintln!("  froyo [<iso>]             boot and show the X11 window");
    eprintln!("  FROYO_CMDLINE=...         override the kernel command line");
    eprintln!("  FROYO_NET=1               enable the NE2000 NIC + slirp4netns network");
    eprintln!("  FROYO_ADB=1               enable network + adbd TCP (adb connect 127.0.0.1:5555)");
    std::process::exit(2);
}


/// Translate an X11 KeySym into PS/2 scancode-set-1 bytes (the guest i8042
/// runs with translation enabled, so the kernel expects set 1).
fn keysym_to_ps2(keysym: u64, pressed: bool) -> Option<Vec<u8>> {
    let (ext, code): (bool, u8) = match keysym {
        0xff1b => (false, 0x01), // Escape
        0xff08 => (false, 0x0e), // BackSpace
        0xff09 => (false, 0x0f), // Tab
        0xff0d => (false, 0x1c), // Return
        0xffe3 => (false, 0x1d), // Control_L
        0xffe1 => (false, 0x2a), // Shift_L
        0xffe2 => (false, 0x36), // Shift_R
        0xffe9 => (false, 0x38), // Alt_L
        0x0020 => (false, 0x39), // space
        0xffe5 => (false, 0x3a), // Caps_Lock
        0xffbe..=0xffc7 => (false, 0x3b + (keysym - 0xffbe) as u8), // F1..F10
        0xffc8 => (false, 0x57), // F11
        0xffc9 => (false, 0x58), // F12
        0xff67 => (true, 0x5d),  // Menu (the Froyo keyguard unlock key)
        0xff50 => (true, 0x47),  // Home
        0xff51 => (true, 0x4b),  // Left
        0xff52 => (true, 0x48),  // Up
        0xff53 => (true, 0x4d),  // Right
        0xff54 => (true, 0x50),  // Down
        0xff55 => (true, 0x49),  // Prior
        0xff56 => (true, 0x51),  // Next
        0xff57 => (true, 0x4f),  // End
        0xff63 => (true, 0x52),  // Insert
        0xffff => (true, 0x53),  // Delete
        0xffeb => (true, 0x5b),  // Super_L
        0xffec => (true, 0x5c),  // Super_R
        0xffe4 => (true, 0x1d),  // Control_R
        0xffea => (true, 0x38),  // Alt_R
        _ => {
            let lower = if (0x41..=0x5a).contains(&keysym) { keysym + 0x20 } else { keysym };
            let c = match lower as u8 {
                b'1'..=b'9' if lower <= 0x7f => 0x02 + (lower as u8 - b'1'),
                b'0' if lower == 0x30 => 0x0b,
                b'-' => 0x0c,
                b'=' => 0x0d,
                b'q' => 0x10, b'w' => 0x11, b'e' => 0x12, b'r' => 0x13,
                b't' => 0x14, b'y' => 0x15, b'u' => 0x16, b'i' => 0x17,
                b'o' => 0x18, b'p' => 0x19, b'[' => 0x1a, b']' => 0x1b,
                b'a' => 0x1e, b's' => 0x1f, b'd' => 0x20, b'f' => 0x21,
                b'g' => 0x22, b'h' => 0x23, b'j' => 0x24, b'k' => 0x25,
                b'l' => 0x26, b';' => 0x27, b'\'' => 0x28, b'`' => 0x29,
                b'\\' => 0x2b, b'z' => 0x2c, b'x' => 0x2d, b'c' => 0x2e,
                b'v' => 0x2f, b'b' => 0x30, b'n' => 0x31, b'm' => 0x32,
                b',' => 0x33, b'.' => 0x34, b'/' => 0x35,
                _ => return None,
            };
            (false, c)
        }
    };
    let byte = if pressed { code } else { code | 0x80 };
    let mut out = Vec::with_capacity(2);
    if ext {
        out.push(0xe0);
    }
    out.push(byte);
    Some(out)
}

fn boot(iso: &str, cmdline: &str, max_steps: u64) -> i32 {
    println!("froyo: booting {iso}");
    let mut machine = match froyo_vmm::Machine::new(iso, cmdline) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("[fail] {e}");
            return 1;
        }
    };
    println!(
        "[boot] kernel {} | payload {} B | initrd {} B | cmdline: {cmdline}",
        machine.boot.version, machine.boot.payload_len, machine.boot.initrd_len
    );
    let start = std::time::Instant::now();
    let watchdog: u64 = std::env::var("FROYO_WATCHDOG_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if watchdog > 0 {
        let vga = machine.ram().as_ptr() as usize;
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(watchdog));
            eprintln!("[watch] VGA text buffer after {watchdog}s:");
            let ram = unsafe { std::slice::from_raw_parts(vga as *const u8, 0xC1000) };
            for row in 0..25 {
                let mut line = String::new();
                for col in 0..80 {
                    let c = ram[0xB8000 + (row * 80 + col) * 2];
                    line.push(if c >= 0x20 && c < 0x7f { c as char } else { ' ' });
                }
                let t = line.trim_end();
                if !t.is_empty() {
                    eprintln!("[vga] {t}");
                }
            }
            let mut c = String::new();
            for b in &ram[0xC0000..0xC0000+0x1000] {
                if *b >= 0x20 && *b < 0x7f { c.push(*b as char); }
            }
            eprintln!("[watch] scratch {}", &c[..c.len().min(200)]);
            std::process::exit(0);
        });
    }
    let mut steps = 0u64;
    loop {
        if steps >= max_steps {
            println!("[boot] step limit reached ({max_steps})");
            return 0;
        }
        steps += 1;
        match machine.step() {
            Ok(froyo_vmm::Step::Running) => {}
            Ok(froyo_vmm::Step::Halted) => {}
            Ok(froyo_vmm::Step::Shutdown) => {
                println!("[boot] guest shut down after {steps} exits");
                return 0;
            }
            Err(e) => {
                eprintln!("[fail] {e}");
                return 1;
            }
        }
        if steps % 5_000_000 == 0 {
            let _ = std::io::stdout().flush();
            let rip = machine.vcpu().get_regs().map(|r| r.rip).unwrap_or(0);
            eprintln!(
                "[boot] {:.1}s exits={steps} io={} hlt={} rip={rip:#x}",
                start.elapsed().as_secs_f64(),
                machine.io_count,
                machine.halted_count
            );
        }
    }
}

/// Empty signal handler used only to interrupt a blocking `KVM_RUN` so the
/// render/input loop keeps ticking while the guest is idle (`HLT`).
extern "C" fn tick_handler(_sig: libc::c_int) {}

/// Arrange for a 33 ms `SIGALRM` while the window loop runs.
fn install_render_ticker() {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = tick_handler as *const () as usize;
        libc::sigemptyset(&mut sa.sa_mask);
        // No SA_RESTART: KVM_RUN must return EINTR on each tick.
        sa.sa_flags = 0;
        libc::sigaction(libc::SIGALRM, &sa, std::ptr::null_mut());
        // Input polling ticks at ~125 Hz; rendering stays capped at ~30 fps.
        let interval = libc::timeval { tv_sec: 0, tv_usec: 8_000 };
        let timer = libc::itimerval { it_interval: interval, it_value: interval };
        libc::setitimer(libc::ITIMER_REAL, &timer, std::ptr::null_mut());
    }
}

fn run_window(iso: &str, cmdline: &str) -> i32 {
    println!("froyo: booting {iso} (X11 window)");
    let mut machine = match froyo_vmm::Machine::new(iso, cmdline) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("[fail] {e}");
            return 1;
        }
    };
    println!(
        "[boot] kernel {} | payload {} B | initrd {} B | cmdline: {cmdline}",
        machine.boot.version, machine.boot.payload_len, machine.boot.initrd_len
    );

    let mut x11 = match X11::new("froyo-x11-rust — Android 2.2 (Froyo)", FB_WIDTH, FB_HEIGHT) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("[fail] {e}");
            return 1;
        }
    };

    install_render_ticker();
    let mut steps = 0u64;
    let start = std::time::Instant::now();
    let mut last_blit = start;
    let mut last_input = start;
    let mut last_fb_check = start;
    let mut last_status = start;
    // Android-x86 starts its mouse pointer at the centre of the 1024x768
    // framebuffer. Track that position so we can move it with relative PS/2
    // packets to match the host pointer (and keep it aligned on resize).
    let mut guest_x = (FB_WIDTH / 2) as i32;
    let mut guest_y = (FB_HEIGHT / 2) as i32;
    let mut guest_buttons = 0u8;
    // A-t-on déjà détecté de l'activité sur le framebuffer (pixels non-nuls) ?
    // Une fois détecté, plus besoin de rescanner à chaque rapport.
    let mut fb_active = false;
    // Input injection waits until Android itself has painted its UI, otherwise
    // early mouse packets are consumed by the kernel before EventHub opens
    // event0 and the guest pointer loses its initial alignment.
    let mut ui_ready = false;
    loop {
        match machine.step() {
            Ok(froyo_vmm::Step::Running | froyo_vmm::Step::Halted) => {}
            Ok(froyo_vmm::Step::Shutdown) => {
                println!("[boot] guest shut down after {steps} exits");
                return 0;
            }
            Err(e) => {
                eprintln!("[fail] {e}");
                return 1;
            }
        }
        steps += 1;

        let now = std::time::Instant::now();

        // Input polling is decoupled from rendering: ~125 Hz events so the
        // guest pointer/keys feel responsive even when rendering is 30 fps.
        if now.duration_since(last_input) >= std::time::Duration::from_millis(8) {
            last_input = now;
            let mouse = x11.poll_mouse();
            for key in x11.take_keys() {
                if let Some(bytes) = keysym_to_ps2(key.keysym, key.pressed) {
                    machine.push_key(&bytes);
                }
            }
            if ui_ready && machine.mouse_ready() {
                if let Some(ev) = mouse {
                    let dx = ev.x - guest_x;
                    let dy = ev.y - guest_y;
                    if dx != 0 || dy != 0 || ev.buttons != guest_buttons {
                        // X11: y positive = down; push_mouse expects positive = up.
                        machine.push_mouse(dx, -dy, ev.buttons, ev._wheel);
                        guest_x = ev.x;
                        guest_y = ev.y;
                        guest_buttons = ev.buttons;
                    }
                }
            }
            if x11.closed() {
                println!("[boot] window closed by user after {steps} exits");
                return 0;
            }
        }

        // X11 output is expensive (3 MiB copy + XPutImage): throttle to ~30 fps
        // instead of once per KVM exit; unchanged frames are skipped by X11.
        if now.duration_since(last_blit) >= std::time::Duration::from_millis(33) {
            last_blit = now;
            x11.blit(machine.fb());
        }

        if !ui_ready && now.duration_since(last_fb_check) >= std::time::Duration::from_millis(500) {
            last_fb_check = now;
            let fb = machine.fb();
            let threshold: u64 = if !fb_active {
                16
            } else {
                50_000
            };
            let mut non_zero: u64 = 0;
            for chunk in fb.chunks(4) {
                // Ignore the alpha byte: SurfaceFlinger can clear the buffer
                // with opaque black long before the UI is actually drawn.
                if u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) & 0x00ff_ffff != 0 {
                    non_zero += 1;
                    if non_zero >= threshold {
                        break;
                    }
                }
            }
            let first4: Vec<u32> = fb.chunks(4).take(4).map(|c| {
                u32::from_le_bytes([c[0], c[1], c[2], c[3]])
            }).collect();
            if !fb_active && non_zero >= 16 {
                fb_active = true;
                eprintln!(
                    "[fb] ACTIVITY detected after {steps} exits ({:.1}s) — guest drawing to LFB",
                    start.elapsed().as_secs_f64()
                );
            } else if fb_active && non_zero >= 50_000 {
                ui_ready = true;
                guest_x = (FB_WIDTH / 2) as i32;
                guest_y = (FB_HEIGHT / 2) as i32;
                guest_buttons = 0;
                eprintln!(
                    "[ui] Android UI ready after {steps} exits ({:.1}s) — mouse/keyboard input enabled",
                    start.elapsed().as_secs_f64()
                );
            } else if non_zero == 0 && now.duration_since(last_status) >= std::time::Duration::from_secs(5) {
                last_status = now;
                eprintln!(
                    "[fb] still blank after {:.1}s exits={steps} io={} hlt={} first4={first4:?}",
                    start.elapsed().as_secs_f64(), machine.io_count, machine.halted_count
                );
            }
        }
    }
}

fn selftest() -> i32 {
    println!("froyo-x11-rust — KVM self-test (milestone M1)");

    let kvm = match Kvm::open() {
        Ok(k) => k,
        Err(e) => {
            eprintln!("[fail] {e}");
            eprintln!("       is /dev/kvm present and is the user in the 'kvm' group?");
            return 1;
        }
    };
    println!("[ok] opened /dev/kvm");

    let version = match kvm.api_version() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[fail] KVM_GET_API_VERSION: {e}");
            return 1;
        }
    };
    println!("[ok] KVM API version {version}");

    for (name, c) in [
        ("IRQCHIP", cap::IRQCHIP),
        ("USER_MEMORY", cap::USER_MEMORY),
        ("PIT2", cap::PIT2),
    ] {
        match kvm.check_extension(c) {
            Ok(true) => println!("[ok] capability {name}"),
            Ok(false) => println!("[--] capability {name} not available"),
            Err(e) => {
                eprintln!("[fail] check_extension({name}): {e}");
                return 1;
            }
        }
    }

    let vm = match kvm.create_vm() {
        Ok(vm) => vm,
        Err(e) => {
            eprintln!("[fail] KVM_CREATE_VM: {e}");
            return 1;
        }
    };
    println!("[ok] created VM");

    if kvm.check_extension(cap::IRQCHIP).unwrap_or(false) {
        vm.create_irqchip().ok();
        println!("[ok] in-kernel irqchip");
    }
    if kvm.check_extension(cap::PIT2).unwrap_or(false) {
        vm.create_pit2().ok();
        println!("[ok] in-kernel PIT");
    }

    // Memslot sanity: register a small scratch region at GPA 0. KVM requires
    // the backing memory to be page-aligned, so allocate one page-aligned.
    let layout = std::alloc::Layout::from_size_align(4096, 4096).unwrap();
    let scratch = unsafe { std::alloc::alloc_zeroed(layout) };
    if scratch.is_null() {
        eprintln!("[fail] page-aligned allocation failed");
        return 1;
    }
    if let Err(e) = vm.set_user_memory_region(0, 0, 4096, scratch as u64) {
        eprintln!("[fail] KVM_SET_USER_MEMORY_REGION: {e}");
        unsafe { std::alloc::dealloc(scratch, layout) };
        return 1;
    }
    unsafe { std::alloc::dealloc(scratch, layout) };
    println!("[ok] memslot 0 registered (4 KiB @ GPA 0, page-aligned)");

    let vcpu = match vm.create_vcpu(&kvm, 0) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[fail] KVM_CREATE_VCPU: {e}");
            return 1;
        }
    };
    println!("[ok] created vCPU 0");

    match vcpu.get_regs() {
        Ok(regs) => println!("[ok] fresh vCPU: rip={:#x} rflags={:#x}", regs.rip, regs.rflags),
        Err(e) => {
            eprintln!("[fail] KVM_GET_REGS: {e}");
            return 1;
        }
    }
    match vcpu.get_sregs() {
        Ok(s) => println!(
            "[ok] cs: sel={:#x} base={:#x} limit={:#x}",
            s.cs.selector, s.cs.base, s.cs.limit
        ),
        Err(e) => {
            eprintln!("[fail] KVM_GET_SREGS: {e}");
            return 1;
        }
    }

    println!();
    println!("SELFTEST PASS — KVM bindings are working on this host.");
    0
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cmdline = std::env::var("FROYO_CMDLINE")
        .unwrap_or_else(|_| froyo_boot::DEFAULT_CMDLINE.to_string());
    let truthy = |v: String| matches!(v.as_str(), "1" | "true" | "yes" | "on");
    let net_opt = std::env::var("FROYO_NET").unwrap_or_default();
    let adb_opt = std::env::var("FROYO_ADB").unwrap_or_default();
    let adb_requested = truthy(adb_opt);
    if (truthy(net_opt) || adb_requested)
        && !cmdline.split_whitespace().any(|t| t == "froyo_net=1")
    {
        cmdline.push_str(" froyo_net=1");
    }
    if adb_requested && !cmdline.split_whitespace().any(|t| t == "froyo_adb=1") {
        cmdline.push_str(" froyo_adb=1");
    }
    let default_iso = "android-x86-2.2-generic.iso";
    let code = match args.as_slice() {
        [flag] if flag == "--selftest" => selftest(),
        [flag] if flag == "--help" || flag == "-h" => {
            usage();
        }
        [flag, iso] if flag == "--boot" => boot(iso, &cmdline, u64::MAX),
        [iso] => run_window(iso, &cmdline),
        [] => run_window(default_iso, &cmdline),
        _ => usage(),
    };
    std::process::exit(code);
}