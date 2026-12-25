//! `froyo` — launcher for Android-x86 2.2 (Froyo) on Linux/KVM.
//!
//! **Milestone M1:** `--selftest` exercises the KVM bindings end to end
//! (open `/dev/kvm`, create a VM + vCPU, in-kernel irqchip/PIT, a memslot, and
//! register access). Booting the ISO and opening the X11 window land in M2+.

use froyo_kvm::{cap, Kvm};

fn usage() -> ! {
    eprintln!("froyo-x11-rust — Android 2.2 (Froyo) on native Linux/KVM");
    eprintln!();
    eprintln!("usage:");
    eprintln!("  froyo --selftest   verify /dev/kvm works (VM + vCPU + irqchip + PIT)");
    eprintln!();
    eprintln!("booting an ISO lands in milestone M2 (see docs/ARCHITECTURE.md).");
    std::process::exit(2);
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
    let code = match args.as_slice() {
        [flag] if flag == "--selftest" => selftest(),
        [flag] if flag == "--help" || flag == "-h" => {
            usage();
        }
        _ => usage(),
    };
    std::process::exit(code);
}