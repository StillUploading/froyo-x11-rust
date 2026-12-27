# TODO — Android 2.2 x86 sous KVM/X11

> Document de suivi en français. Interface en anglais : [README.md](README.md) · Interface en français : [README-fr.md](README-fr.md)

## État actuel — M0 à M6 terminés
- ✅ M0 : reconnaissance de l'environnement, config noyau, protocole de boot, stratégie d'affichage
- ✅ M1 : workspace Rust + bindings KVM écrits à la main (`/dev/kvm`, VM/vCPU, irqchip, PIT)
- ✅ M2 : lecteur ISO 9660 + boot noyau direct (protocole 2.10), mini BIOS temps réel, console série, CMOS/RTC, i8042 clavier
- ✅ M3 : contrôleur PIIX IDE + CD-ROM ATAPI (`/dev/sr0`), émulation `READ(10)` découpée en blocs de 31 secteurs avec CHECK CONDITION au-delà
- ✅ M4 : framebuffer VESA partagé (memslot 1 @ `0x30000000`) + fenêtre X11
- ✅ M5 : entrées PS/2 clavier + souris, pointeur invité aligné sur la souris hôte, clic/glisser et touche **Menu** fonctionnels
- ✅ M6 : intégration complète, réseau et ADB optionnels, docs et captures

## Détails validés
- ✅ `switch_root /android /init` démarre Android 2.2 avec l'initrd généré (`scripts/make-initrd.sh` : initrd d'origine + `system.img` frais + `scripts/initrd-init`)
- ✅ `vesafb` intégré au noyau s'attache au LFB via le mode VESA 0x118 demandé par `vid_mode=0x0318` (setup remplit `screen_info` en `VIDEO_TYPE_VLFB`, vgacon reste en console factice)
- ✅ `snd-dummy` fournit la carte son (AudioFlinger/mediaserver)
- ✅ SurfaceFlinger, zygote et system_server démarrent ; l'écran de verrouillage Android s'affiche dans la fenêtre X11 (activité LFB détectée)
- ✅ Ticker `SIGALRM` 33 ms pour interrompre `KVM_RUN` et garder la boucle rendu/entrées active
- ✅ i8042 : loopback AUX `0xD3`, IRQ12 par octet, `psmouse` lié à `serio1`, `/dev/input/event0` créé
- ✅ Entrée X11 : clavier (touches PS/2 set 1) + souris relative
- ✅ Pointeur Android aligné sur le pointeur hôte (correction absolue depuis le centre du framebuffer, sans écrêtage des grands déplacements)
- ✅ Fenêtre X11 démarrée maximisée (EWMH) et framebuffer 1024×768 mis à l'échelle de la zone cliente
- ✅ Écran de verrouillage déverrouillé par glissement du cadenas vert vers le haut **ou** touche **Menu** → Launcher affiché
- ✅ Réseau optionnel (`./start.sh --network`) : NIC PCI RTL8029/NE2000 (`ne2k-pci`/`8390`) → `eth0`, backend `slirp4netns` sur socketpair `tapfd`, DHCP 10.0.2.15 / gw 10.0.2.2 / DNS 10.0.2.3, service `dhcpcd` + `net.dns1` auto, ping/DNS/HTTP TCP validés — **désactivé par défaut**
- ✅ ADB optionnel (`./start.sh --adb`, implique le réseau) : `adbd` TCP invité:5555 + `slirp4netns` hostfwd `127.0.0.1:5555` → `adb connect && adb shell` root validé

## Fichiers concernés
- `crates/froyo-boot/src/lib.rs` — `vid_mode=0x0318`, `DEFAULT_CMDLINE`
- `crates/froyo-boot/bios/vendor.S` — stub VBE (info mode, set_mode)
- `crates/froyo-vmm/src/ide.rs` — émulation IDE/ATAPI
- `crates/froyo-vmm/src/hdd.rs` — émulation IDE hard disk secondaire
- `crates/froyo-vmm/src/lib.rs` — dispatch ports, initrd local `initrd.img`, IRQ, réseau
- `crates/froyo-vmm/src/i8042.rs` — contrôleur 8042, boucle AUX/IRQ12, paquets souris, touches
- `crates/froyo-vmm/src/nic.rs` — NE2000/RTL8029 PCI (registres DP8390, DMA distant, ring RX/TX, IRQ11)
- `crates/froyo-vmm/src/net.rs` — backend `slirp4netns` sur socketpair (frames Ethernet + hostfwd ADB)
- `crates/froyo-vmm/src/pci.rs` — fonction NIC 00:03.0 (10ec:8029)
- `crates/froyo-x11/src/lib.rs` — fenêtre X11 maximisée, scaling du framebuffer, pointeur absolu, événements clavier, focus au clic
- `crates/froyo/src/main.rs` — blit X11 throttlé ~30 fps, ticker SIGALRM, mapping X11→PS/2, suivi du pointeur invité, détection d'activité FB/UI prête
- `scripts/make-initrd.sh`, `scripts/initrd-init` — initrd local rapide, chargement conditionnel réseau/ADB
- `start.sh` — lanceur (`--network`, `--adb`, `--boot`, `--selftest`)
- `README.md`, `README-fr.md`, `docs/ARCHITECTURE.md`, `images/` — documentation et captures

## Validation M6
1. `switch_root /android /init` démarre l'init d'Android
2. `fb0: VESA VGA frame buffer device` ; `03c0-03df : vesafb`
3. Pixels non-nuls détectés sur le FB (`[fb] ACTIVITY detected`)
4. SurfaceFlinger / zygote / system_server actifs ; écran de verrouillage Android visible dans X11
5. `./start.sh` construit `initrd.img` depuis l'ISO au premier lancement puis démarre Android
6. Glisser le cadenas vert vers le haut (ou touche **Menu**) déverrouille vers le Launcher
7. Le pointeur Android coïncide avec le pointeur X11 et la fenêtre est maximisée
8. `cargo test --offline --release` et `cargo build --offline --release` passent
9. Avec `--network`, `eth0` obtient 10.0.2.15 par DHCP ; DNS et HTTP fonctionnent vers Internet (désactivé par défaut)
10. Avec `--adb`, `adb connect 127.0.0.1:5555` puis `adb shell` donne un shell root dans Android
