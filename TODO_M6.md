# TODO — M6 : `switch_root` + UI Android dans la fenêtre X11

## État actuel
- ✅ M4 (X11 + framebuffer partagé memslot 1 @ `0x30000000`) fonctionnel
- ✅ Émulation IDE/ATAPI CD-ROM (`/dev/sr0`) : `READ(10)` capé à 31 secteurs avec CHECK CONDITION pour les requêtes plus grandes
- ✅ `switch_root /android /init` démarre Android 2.2
- ✅ `vesafb` intégré au noyau s'attache au LFB via VESA mode 0x118 demandé par `vid_mode=0x0318` (setup remplit `screen_info` en `VIDEO_TYPE_VLFB`, vgacon reste en console factice)
- ✅ `snd-dummy` fournit la carte son (AudioFlinger/mediaserver)
- ✅ SurfaceFlinger, zygote et system_server démarrent ; l'écran de verrouillage Android s'affiche dans la fenêtre X11 (activité LFB détectée)
- ✅ i8042 : loopback AUX `0xD3`, IRQ12 par octet, `psmouse` lié à `serio1`, `/dev/input/event0` créé
- ✅ Entrée X11 : clavier (touches PS/2 set 1) + souris relative
- ✅ Pointeur Android aligné sur le pointeur hôte (correction absolue depuis le centre du framebuffer, sans clamp des grands déplacements)
- ✅ Fenêtre X11 démarrée maximisée (EWMH) et framebuffer 1024×768 mis à l'échelle de la zone cliente
- ✅ Écran de verrouillage déverrouillé par glissement du cadenas vert vers le haut **ou** touche **Menu** → Launcher affiché
- ✅ ADB optionnel (`./start.sh --adb`) : `adbd` TCP invité:5555 + `slirp4netns` hostfwd 127.0.0.1:5555 → `adb connect && adb shell` root validé
- ✅ Réseau optionnel (`./start.sh --network`) : NIC PCI RTL8029/NE2000 (`ne2k-pci`/`8390`) → `eth0`, backend `slirp4netns` sur socketpair `tapfd`, DHCP 10.0.2.15 / gw 10.0.2.2 / DNS 10.0.2.3, service `dhcpcd` + `net.dns1` auto, ping/DNS/HTTP TCP validés

## Fichiers concernés
- `crates/froyo-boot/src/lib.rs` — `vid_mode=0x0318`, `DEFAULT_CMDLINE`
- `crates/froyo-boot/bios/vendor.S` — stub VBE (info mode, set_mode)
- `crates/froyo-vmm/src/ide.rs` — émulation IDE/ATAPI
- `crates/froyo-vmm/src/hdd.rs` — émulation IDE hard disk secondaire
- `crates/froyo-vmm/src/lib.rs` — dispatch ports, initrd local `initrd.img`
- `crates/froyo-vmm/src/i8042.rs` — contrôleur 8042, boucle AUX/IRQ12, paquets souris, touches
- `crates/froyo-vmm/src/nic.rs` — NE2000/RTL8029 PCI (registres DP8390, DMA distant, ring RX/TX, IRQ11)
- `crates/froyo-vmm/src/net.rs` — backend `slirp4netns` sur socketpair (frames Ethernet)
- `crates/froyo-vmm/src/pci.rs` — fonction NIC 00:03.0 (10ec:8029)
- `crates/froyo-x11/src/lib.rs` — fenêtre X11 maximisée, scaling du framebuffer, pointeur absolu, événements clavier, focus au clic
- `crates/froyo/src/main.rs` — blit X11 throttlé ~30 fps, ticker SIGALRM, mapping X11→PS/2, suivi du pointeur invité, détection d'activité FB/UI prête
- `scripts/make-initrd.sh`, `scripts/initrd-init` — initrd local rapide

## Validation M6
1. `switch_root /android /init` démarre l'init d'Android
2. `fb0: VESA VGA frame buffer device` ; `03c0-03df : vesafb`
3. Pixels non-nuls détectés sur le FB (`[fb] ACTIVITY detected`)
4. SurfaceFlinger / zygote / system_server actifs ; écran de verrouillage Android visible dans X11
5. `./start.sh` construit `initrd.img` depuis l'ISO au premier lancement puis démarre Android
6. Glisser le cadenas vert vers le haut (ou touche **Menu**) déverrouille vers le Launcher
7. Le pointeur Android coïncide avec le pointeur X11 et la fenêtre est maximisée
8. Avec `--network`, `eth0` obtient 10.0.2.15 par DHCP ; DNS et HTTP fonctionnent vers Internet (désactivé par défaut)
9. Avec `--adb`, `adb connect 127.0.0.1:5555` puis `adb shell` donne un shell root dans Android
