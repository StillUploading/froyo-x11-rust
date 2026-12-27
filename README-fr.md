# froyo-x11-rust

Démarrer **Android 2.2 « Froyo » x86** en virtualisation matérielle **Linux/KVM**
native et l'afficher dans une **fenêtre X11** — écrit en **Rust**.

Pas de QEMU. Pas d'émulation CPU logicielle (TCG). Pas de Wine. Pas de couche de
compatibilité. Juste un petit VMM (Virtual Machine Monitor) modulaire qui parle
directement à `/dev/kvm` et affiche le framebuffer de l'invité dans une fenêtre
X11.

> Version anglaise : [README.md](README.md)

> **Statut :** Android 2.2 démarre sous KVM natif avec une interface vivante et
> interactive dans la fenêtre X11 maximisée : l'écran de verrouillage est rendu
> sur le framebuffer partagé, le pointeur de l'invité est aligné sur celui de
> l'hôte, et glisser le cadenas vert vers le haut (ou appuyer sur **Menu**)
> déverrouille vers le Launcher. Les mouvements/clics de souris et les touches
> du clavier X11 sont injectés via le contrôleur PS/2 émulé ; l'accès Internet
> optionnel s'active avec `./start.sh --network` (NIC NE2000 émulée +
> `slirp4netns`), et `./start.sh --adb` expose en plus un `adb shell` root sur
> `127.0.0.1:5555`. Voir la [feuille de route](#feuille-de-route) et
> [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Captures d'écran

![Écran d'accueil Android 2.2 Froyo dans la fenêtre X11](images/screen_shot_main.png)

![Tiroir d'applications Android 2.2](images/screenshoot_app_menu.png)

![Écran À propos du téléphone Android 2.2](images/about.png)

---

## C'est quoi ce projet ?

`android-x86-2.2-generic.iso` est une ancienne image **x86 32 bits** d'Android 2.2
(Froyo) de 2011. Ce projet l'exécute **sans modification** comme invité KVM sur
un hôte Linux moderne et affiche l'interface Android dans une fenêtre de bureau,
avec interaction souris/clavier.

L'invité est un vrai noyau Linux 32 bits (`2.6.35.7-android-x86+`) sous KVM avec
**zéro émulation CPU logicielle**. Tout ce que « voit » l'invité est soit du
matériel émulé au niveau périphérique (contrôleur IDE, contrôleur PS/2, port
série), soit une surface paravirtualisée minimale (le framebuffer en mémoire
partagée).

## Fonctionnement (vue d'ensemble)

```
        ┌────────────────────────────── host (Linux x86_64) ───────────────────────────────┐
        │                                                                                   │
        │   ┌────────────┐   KVM ioctl   ┌──────────────────────────────────────────────┐   │
        │   │  froyo CLI │──────────────▶│                 VMM (Rust)                   │   │
        │   └────────────┘               │                                              │   │
        │        │                       │  ┌─────────┐  ┌──────────┐  ┌─────────────┐  │   │
        │        │ ISO9660               │  │ direct  │  │ PIIX IDE │  │  i8042      │  │   │
        │        ▼                       │  │ kernel  │  │ + ATAPI  │  │  PS/2 mouse │  │   │
        │   android-x86-2.2-generic.iso  │  │ boot    │  │ CD-ROM   │  │  + kbd      │  │   │
        │   (kernel, initrd, system.sfs) │  └─────────┘  └──────────┘  └─────────────┘  │   │
        │                               │  ┌──────────────────────────────────────────┐ │   │
        │                               │  │ shared-memory framebuffer  ◀── vesafb    │ │   │
        │                               │  │ (guest /dev/fb0)        mini VESA BIOS   │ │   │
        │                               │  └───────────────────┬──────────────────────┘ │   │
        │                               └──────────────────────┼───────────────────────┘   │
        │                                                      │ pixels (shared RAM)       │
        │                                              ┌───────▼────────┐                  │
        │                                              │  X11 window    │  ◀── mouse X11   │
        │                                              │  (froyo-x11)   │                  │
        │                                              └────────────────┘                  │
        └───────────────────────────────────────────────────────────────────────────────────┘
```

1. **Boot** — l'ISO n'est pas amorçable El Torito/hybride comme on le voudrait :
   on contourne le bootloader en lisant l'ISO directement, en chargeant le noyau
   + l'initrd et en entrant dans le noyau via le **protocole de boot Linux x86
   2.10** (le même qu'un bootloader).
2. **Affichage** — le noyau invité a `CONFIG_FB_VESA=y` (vesafb intégré). On
   fournit un minuscule **stub BIOS VESA** (gestionnaire `int 10h`) plus un
   **framebuffer en mémoire partagée** possédé par l'hôte. vesafb s'y attache,
   le HAL Android `gralloc.default.so` ouvre `/dev/fb0`, et l'hôte recopie ces
   pixels dans une fenêtre X11. Pas d'émulation VGA complète, pas de modèle GPU.
3. **Stockage** — on émule un contrôleur **Intel PIIX IDE** minimal avec un
   **CD-ROM ATAPI** qui sert le contenu de l'ISO, afin que le script d'init de
   l'invité trouve `/dev/sr0` et démarre le système live **sans modification**.
4. **Entrées** — on émule le contrôleur **Intel 8042** (PS/2) et on injecte les
   événements clavier/souris X11 ; la pile `i8042`/`serio`/`evdev` de l'invité
   crée `/dev/input/event*`, consommé par `EventHub` d'Android 2.2. L'hôte suit
   le pointeur de l'invité depuis sa position initiale (centre du framebuffer)
   et envoie des deltas PS/2 relatifs pour le garder aligné sur le pointeur hôte
   (y compris quand la fenêtre est redimensionnée/mise à l'échelle). La touche
   **Menu** déverrouille aussi l'écran de verrouillage.
5. **Réseau (optionnel, `--network`)** — une NIC PCI **RTL8029/NE2000** est
   exposée en `00:03.0` ; l'invité charge `ne2k-pci.ko` (`8390.ko`) et obtient
   `eth0`. Le VMM échange les trames Ethernet via une socketpair `SOCK_DGRAM`
   avec un processus enfant `slirp4netns` (`--netns-type=tapfd`), donnant à
   l'invité DHCP/NAT/DNS/Internet (`10.0.2.15`, passerelle `10.0.2.2`, DNS
   `10.0.2.3`) sans root ni configuration TAP. L'initrd démarre le service
   `dhcpcd` désactivé par défaut dans Android et publie le serveur DNS dans
   `net.dns1`/`net.dns2`.

## Faits clés sur l'invité (vérifiés depuis l'ISO)

| Propriété | Valeur |
|---|---|
| Noyau | `2.6.35.7-android-x86+`, **32 bits (i386)**, bzImage |
| Protocole de boot | **2.10** (boot noyau direct supporté) |
| Framebuffer | `CONFIG_FB_VESA=y` (vesafb intégré), `CONFIG_FB_VIRTUAL` (`vfb.ko`) |
| HAL d'affichage Android | `gralloc.default.so` → ouvre `/dev/fb%u` |
| Stockage | `CONFIG_ATA_PIIX=y`, `CONFIG_BLK_DEV_SR=y`, `CONFIG_SCSI=y`, `CONFIG_BLK_DEV_SD=y` |
| Entrées | `CONFIG_INPUT_EVDEV=y`, `CONFIG_INPUT_MOUSE=y`, `CONFIG_SERIO_I8042=y` |
| Console/série | `CONFIG_VT=y`, `CONFIG_SERIAL_8250=y` (+ console) |
| Flux d'init | l'initrd scanne `/dev/sr*` et `/dev/sd*`, monte `system.sfs`, puis `switch_root` vers `/init` Android |

Ces informations ont été extraites en parsant l'ISO et en décompressant la config
noyau `IKCONFIG` intégrée — voir [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Prérequis

- Hôte **Linux x86_64** avec **KVM** disponible (`/dev/kvm`, utilisateur dans le groupe `kvm`).
- **X11** (`DISPLAY` défini) pour la fenêtre.
- **Rust** (stable, testé avec 1.100).
- **`slirp4netns`** (paquet `slirp4netns`) uniquement pour `./start.sh --network`
  ou `--adb` (réseau utilisateur ; le boot par défaut n'utilise pas le réseau).
- **`adb`** (Android platform-tools) sur l'hôte uniquement pour `./start.sh --adb`.
- L'image de référence `android-x86-2.2-generic.iso` à la racine du dépôt
  (non commitée — 86 Mo ; à télécharger depuis
  <https://archive.org/details/sjarb_android_2.2>, SHA-1
  `22ecdb3582397e3ea9f251aff2a6e0cc97a78e98`).

### Aucun téléchargement au build

Ce projet n'a volontairement **aucun téléchargement réseau au build**. Toutes
les dépendances Cargo (`libc`, `bitflags`, `thiserror`) sont résolues depuis le
cache Cargo local, et les bindings KVM sont **écrits à la main** contre les
en-têtes UAPI locaux (`/usr/include/linux/kvm.h`, `asm/kvm.h`) au lieu de tirer
une crate. Compiler avec :

```sh
cargo build --offline        # ou : cargo build (une fois les deps en cache)
```

## Compiler et lancer

```sh
# Tout compiler (hors ligne ; deps depuis le cache Cargo local)
cargo build --release --offline

# Auto-test : ouvre /dev/kvm, crée une VM + vCPU, active irqchip/PIT
./target/release/froyo --selftest

# Démarre l'ISO (attend android-x86-2.2-generic.iso dans le dossier courant)
./target/release/froyo
./target/release/froyo --boot /chemin/vers/android-x86-2.2-generic.iso

# Lanceur pratique : construit initrd.img depuis l'ISO au premier lancement, puis démarre
./start.sh

# Idem avec accès Internet (NIC NE2000 + slirp4netns)
./start.sh --network

# Réseau + adb shell root redirigé sur 127.0.0.1:5555
./start.sh --adb
```

`scripts/make-initrd.sh` construit un `initrd.img` local à partir de l'ISO
(extraction de l'initrd d'origine, de `system.img` depuis `system.sfs`, et de
`scripts/initrd-init`). Cela évite de lire le squashfs via le CD-ROM PIO émulé
pendant le démarrage d'Android. L'image générée est ignorée par git ; à
n'utiliser qu'avec une ISO obtenue légalement. Requiert `isoinfo`, `cpio`, `gzip`,
`unsquashfs`.

La console de l'invité est recopiée sur la **sortie standard** de l'hôte (la
ligne de commande noyau sélectionne `console=ttyS0,115200`). Un démarrage
fenêtré réussi atteint l'espace utilisateur, bascule la racine vers Android et
signale l'activité du framebuffer :

```
=== switch_root /android /init ===
[fb] ACTIVITY detected after ... exits — guest drawing to LFB
```

La fenêtre démarre maximisée et met à l'échelle le framebuffer invité 1024×768
sur la zone cliente. Cliquez dans la fenêtre pour lui donner le focus clavier.
Glissez le cadenas vert vers le haut ou appuyez sur **Menu** sur l'écran de
verrouillage pour déverrouiller vers le Launcher.

### ADB shell

Démarre la VM avec ADB activé (cela implique `--network`) :

```sh
./start.sh --adb
```

Puis dans un autre terminal :

```sh
adb connect 127.0.0.1:5555
adb shell
# ou directement : adb -s 127.0.0.1:5555 shell
```

`adbd` tourne en root en mode TCP sur le port invité 5555 ; `slirp4netns` le
redirige vers `127.0.0.1:5555` sur l'hôte (localhost uniquement). Pour
déconnecter : `adb disconnect 127.0.0.1:5555`.

### Contrôles clavier et souris

| Entrée | Action |
|---|---|
| **Échap / Esc** | Retour — ferme l'application courante |
| **Début / Home** | Retour à l'écran d'accueil (Launcher) |
| **Menu** | Déverrouille l'écran de verrouillage ; sur les autres écrans ouvre le menu |
| **Flèches** | Déplacent le focus / naviguent |
| **Entrée** | Valide / clique l'élément focus |
| Clic gauche + glisser | Tactile / glisser (ex. faire glisser le cadenas vers le haut) |
| **Alt+F4** | Ferme la fenêtre de l'émulateur |

### Variables d'environnement (débogage)

| Variable | Effet |
|---|---|
| `FROYO_INITRD=<chemin>` | Remplace l'initrd de l'ISO par un initrd personnalisé (ex. init de debug) |
| `FROYO_CMDLINE=<str>` | Remplace la ligne de commande noyau |
| `FROYO_WATCHDOG_SECS=<n>` | Après *n* secondes, dumpe le tampon texte VGA de l'invité sur stderr |
| `FROYO_PCI_TRACE=1` | Trace les accès config PCI (port, registre, valeur, RIP invité) |
| `FROYO_IDE_TRACE=1` | Trace les accès registres IDE |
| `FROYO_I8042_TRACE=1` | Trace les commandes PS/2, loopback AUX, IRQ et paquets souris |
| `FROYO_NIC_TRACE=1` | Trace l'activité registres/DMA/TX/RX de la NE2000 |
| `FROYO_NET=1` | Active le réseau (équivalent à `./start.sh --network`) |
| `FROYO_ADB=1` | Active réseau + `adbd` TCP 5555 (équivalent à `./start.sh --adb`) |
| `FROYO_NO_NET=1` | Force la désactivation du réseau même si demandé |
| `FROYO_SERIAL_TRACE=1` | Trace les écritures registres UART |

## Organisation du projet

```
crates/
  froyo/        # binaire : CLI + orchestration (le « launcher »)
  froyo-kvm/    # bindings Rust écrits à la main vers l'ABI KVM (/dev/kvm)
  froyo-iso/    # lecteur ISO 9660 / El Torito (extrait kernel, initrd, system.sfs)
  froyo-boot/   # protocole de boot Linux x86 2.10, zero page, mini BIOS VESA
  froyo-vmm/    # la machine : carte mémoire + périphériques (IDE, 8042, FB, série, NE2000)
  froyo-x11/    # fenêtre X11 + entrées clavier/souris (FFI libX11)
docs/
  ARCHITECTURE.md   # conception technique détaillée et découvertes
```

## Feuille de route

- [x] **M0 — Reconnaissance et conception** (config noyau, protocole de boot, stratégie d'affichage)
- [x] **M1 — Workspace + bindings KVM** : ouverture `/dev/kvm`, VM/vCPU, irqchip/PIT
- [x] **M2 — Lecteur ISO + boot noyau direct** : lecteur ISO 9660, protocole Linux 2.10,
      mini BIOS temps réel, boot jusqu'à l'espace utilisateur, console série,
      CMOS/rtc, i8042 (clavier), support initrd de debug personnalisé
- [x] **M3 — Stockage** : PIIX IDE + CD-ROM ATAPI ; énumération PCI et pile
      `ata_piix`/`sr0` de l'invité fonctionnant sans modification
- [x] **M4 — Framebuffer + X11** (mini BIOS VESA `int 10h`, LFB partagé,
      vesafb `/dev/fb0`, fenêtre X11 affichant les pixels de l'invité)
- [x] **M5 — Entrées** (i8042 AUX/souris + clavier → serio → evdev → EventHub :
      loopback AUX/IRQ12 et livraison IRQ par octet corrigés ; `psmouse` lie
      `serio1` et crée `/dev/input/event0` ; touches et souris X11 injectées ;
      pointeur aligné sur le curseur hôte ; déverrouillage par glissement et par Menu)
- [x] **M6 — Intégration de bout en bout** (Android `/init` → `switch_root`, UI en
      fenêtre) :
      - `switch_root /android /init` fonctionne avec l'initrd généré (initrd
        d'origine + `system.img` frais + `scripts/initrd-init`) ; Android `init`
        démarre en espace utilisateur et atteint l'écran de verrouillage.
      - Le bootloader écrit `vid_mode=0x0318` dans l'en-tête `boot_params`, donc
        setup sélectionne le mode VESA `0x118` et remplit `screen_info` avec
        `VIDEO_TYPE_VLFB` ; `vesafb` intégré se lie au LFB partagé à
        `0x30000000` et fournit `/dev/fb0`. Un `SIGALRM` périodique interrompt
        `KVM_RUN` pour garder la boucle rendu/entrées X11 active (~30 fps).
      - `snd-dummy` fournit une carte son pour AudioFlinger/mediaserver.
      - `--network` optionnel : `ne2k-pci` fournit `eth0` ; `slirp4netns` donne
        DHCP/NAT/DNS, et l'initrd démarre `dhcpcd` + règle `net.dns1/2` (ping et
        HTTP/TCP vérifiés). Réseau désactivé par défaut.
      - `--adb` optionnel : démarre `adbd` Android en TCP sur le port invité 5555
        et ajoute une redirection `slirp4netns` `127.0.0.1:5555` ; `adb connect
        127.0.0.1:5555 && adb shell` confirmé (`uid=0(root)`, `adbd` Android 2.2
        sans auth RSA — lié à localhost uniquement).
      - Souris et clavier PS/2 fonctionnent (`psmouse` sur `serio1`, `event0`).
        Android-x86 dessine un pointeur invité ; l'hôte le garde aligné sur le
        pointeur hôte via des deltas PS/2 relatifs une fois l'UI Android peinte,
        et met à l'échelle la sortie framebuffer quand la fenêtre est maximisée.
        Glisser le cadenas vert vers le haut ou appuyer sur **Menu** déverrouille
        vers le Launcher.
      - L'émulation disque dur IDE (canal secondaire `0x170`, IRQ15) fonctionne
        mais `sd_mod` n'est pas intégré/chargé et `/dev/sda` n'est pas utilisé
        (Android démarre depuis le CD-ROM/initrd).

Chaque jalon correspond à un commit séparé.

## Crédits et licence

- Projet Android-x86 (Chih-Wei Huang et al.) pour l'image et le noyau invités.
- ISO de référence (`android-x86-2.2-generic.iso`) depuis l'item Internet Archive
  [`sjarb_android_2.2`](https://archive.org/details/sjarb_android_2.2).
- Ce projet : **MIT** — voir [LICENSE](LICENSE).

Android est une marque de Google LLC. Ce projet n'est ni affilié ni approuvé par
Google ou l'Android Open Source Project.
