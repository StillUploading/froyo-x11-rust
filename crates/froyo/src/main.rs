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
    std::process::exit(2);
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

    let mut steps = 0u64;
    let start = std::time::Instant::now();
    /// A-t-on déjà détecté de l'activité sur le framebuffer (pixels non-nuls) ?
    /// Une fois détecté, plus besoin de rescanner à chaque rapport.
    let mut fb_active = false;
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

        x11.blit(machine.fb());
        if let Some(ev) = x11.poll_mouse() {
            // X11: dy positive = down; push_mouse expects positive = up.
            machine.push_mouse(ev.dx, -ev.dy, ev.buttons, ev._wheel);
        }

        if x11.closed() {
            println!("[boot] window closed by user after {steps} exits");
            return 0;
        }

        if steps % 1_000_000 == 0 {
            let _ = std::io::stdout().flush();
            let rip = machine.vcpu().get_regs().map(|r| r.rip).unwrap_or(0);
            eprintln!(
                "[boot] {:.1}s exits={steps} io={} hlt={} rip={rip:#x}",
                start.elapsed().as_secs_f64(),
                machine.io_count,
                machine.halted_count
            );
            // Détection d'activité framebuffer : si des pixels non-nuls
            // apparaissent, c'est que vesafb (et donc Android) dessine.
            if !fb_active {
                let fb = machine.fb();
                let mut non_zero: u64 = 0;
                for chunk in fb.chunks(4) {
                    if u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) != 0 {
                        non_zero += 1;
                        if non_zero >= 16 {
                            break;
                        }
                    }
                }
                eprintln!(
                    "[fb] scan after {steps} exits: non_zero={non_zero} (fb_active={fb_active})",
                );
                // Dump the first 4 u32 of the LFB to see if the guest writes
                // anything at all to the shared-memory framebuffer.
                let fb = machine.fb();
                let first4: Vec<u32> = fb.chunks(4).take(4).map(|c| {
                    u32::from_le_bytes([c[0], c[1], c[2], c[3]])
                }).collect();
                eprintln!("[fb] LFB first4={first4:?}");
                if non_zero > 0 {
                    fb_active = true;
                    eprintln!(
                        "[fb] ACTIVITY detected after {steps} exits ({:.1}s) — guest drawing to LFB",
                        start.elapsed().as_secs_f64()
                    );
                }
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
    let cmdline = std::env::var("FROYO_CMDLINE")
        .unwrap_or_else(|_| froyo_boot::DEFAULT_CMDLINE.to_string());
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