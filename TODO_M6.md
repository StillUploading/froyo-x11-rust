# TODO — M6 : `switch_root` + UI Android dans la fenêtre X11

## Objectif
L'init d'origine d'Android (`/init` dans `system.sfs`) démarre via `switch_root` et affiche l'UI dans la fenêtre X11 (via `/dev/fb0` → `vesafb` → blit X11).

## État actuel
- ✅ `switch_root /android /init` est appelé (confirmé dans les logs : `=== calling switch_root /android /init ===`)
- ✅ L'init d'Android démarre (affiche `init: cannot find '/system/bin/sh'`, désactive console/servicemanager/etc.)
- ❌ `system.sfs` (squashfs) est illisible via loop côté guest : erreurs `zlib_inflate error`, `Buffer I/O error` sur `loop1`
- ❌ `/system/bin/*` inexistant ou illisible → `surfaceflinger`, `zygote`, etc. ne démarrent pas
- ❌ Rien ne dessine sur `/dev/fb0` → fenêtre X11 reste noire

## Blocage identifié
Le double loop (`mount -o loop system.sfs /sfs` puis `mount -o loop /sfs/system.img /android`) génère des erreurs de lecture squashfs (`zlib_inflate error`) quand le guest lit les binaires de `/system/bin`. Le système de fichiers Android n'est pas utilisable.

## Pistes de résolution (M6)

### Option A : Extraire `system.img` (ext2) dans l'initrd directement
1. Extraire `system.img` de `system.sfs` côté host (`unsquashfs` fonctionne, déjà fait : `/tmp/opencode/squashfs_root/system.img`)
2. Inclure `system.img` dans l'initrd ramdisk (actuellement ~82MB, trop gros pour le kernel → `No init found`)
   - Problème : le kernel 2.6.35 refuse les initrd > ~32MB (`ramdisk_size` limité)
   - Contournement possible : fournir `system.img` comme un second initrd, ou comme une partition montée par le kernel (`root=/dev/ram1`), ou en ext2 directement dans le ramdisk avec `root=/dev/ram0`

### Option B : Corriger l'émulation IDE/ATAPI côté guest
- Les erreurs `zlib_inflate` surviennent sur des lectures aléatoires/gros fichiers depuis le CD-ROM (ATAPI, PIO0)
- L'émulation IDE dans `crates/froyo-vmm/src/ide.rs` est basique (PIO0, pas de DMA)
- Améliorer la lecture de secteurs (multi-sector, DMA) pourrait corriger les corruptions squashfs

### Option C : Contourner system.sfs entirely
- Monter `system.img` (ext2 extrait) directement sur `/system` depuis le ramdisk
- Nécessite que le kernel voie `/system.img` comme un périphérique bloc

## Fichiers concernés
- `crates/froyo-vmm/src/ide.rs` — émulation IDE/ATAPI (Option B)
- `crates/froyo-vmm/src/lib.rs` — memslots, KVM_RUN, devices
- `crates/froyo-boot/src/lib.rs` — boot_params, cmdline, initrd addr
- `crates/froyo/src/main.rs` — CLI, `run_window`, détection FB
- `/tmp/opencode/froyo/initrd_dbg2.img` — initrd de debug qui marche jusqu'à `switch_root`
- `/tmp/opencode/squashfs_root/system.img` — ext2 extrait du squashfs (côté host)

## Tests de validation
1. `./start.sh` → fenêtre X11 ouverte, pixels non-nuls détectés sur le FB (log `[fb] activity detected`)
2. Logs série montrent `init: ...` sans erreurs `SQUASHFS error` / `Buffer I/O error`
3. `surfaceflinger` / `zygote` démarrent (pas de `cannot find '/system/bin/...'`)

## Dépendances
- Aucune nouvelle dépendance externe (tout en local)
- `unsquashfs` disponible côté host pour extraire `system.img`
