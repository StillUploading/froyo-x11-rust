# TODO — M6 : `switch_root` + UI Android dans la fenêtre X11

## Objectif
L'init d'origine d'Android (`/init` dans `system.sfs`) démarre via `switch_root` et affiche l'UI dans la fenêtre X11 (via `/dev/fb0` → `vesafb` → blit X11).

## État actuel
- ✅ M4 (X11 + framebuffer partagé memslot 1 @ `0x30000000`) fonctionnel
- ✅ M5 (i8042 AUX port 0xA8/0xA9) implémenté et réverti (cassait le boot)
- ✅ Émulation IDE/ATAPI CD-ROM (`/dev/sr0`) : `libata` détecte le périphérique, `READ(10)` fournit tous les secteurs demandés (corruption squashfs corrigée)
- ⚠️ Lecture de gros fichiers depuis le CD-ROM : corruption corrigée (READ(10) cap 32 secteurs), mais timeout sur >64 Ko (soft lockup après ~4 min)
- ⚠️ `switch_root /android /init` atteint l'init d'Android, mais le guest se fige avant l'UI (timeout ATAPI >64 Ko)
- ❌ Fenêtre X11 reste noire — Android ne dessine pas sur `/dev/fb0`

## Blocage actuel (option 3 : CD-ROM direct)

Le CD-ROM est monté, `ramdisk.img` et `system.sfs` sont trouvés, `system.img` se monte. `switch_root /android /init` exécute l'init d'Android. Mais :

1. Les lectures READ(10) >32 secteurs (65536 octets) timeoutent : le compteur d'octets ATAPI est sur 16 bits (0xFFFF). Libata s'arrête après ~32 secteurs, DRQ reste positionné, le guest fait un soft lockup CPU#0 après ~4 min.
2. Les binaires système (`/system/bin/sh`, `zygote`, `surfaceflinger`) ne sont pas lus → pas d'UI sur `/dev/fb0` → fenêtre X11 noire.

## Pistes restantes (ordre de préférence)

### A) Corriger l'émulation ATAPI READ(10) pour squashfs ✅ CORRIGÉ

READ(10) fournit maintenant tous les secteurs demandés, capé à 32 secteurs (65536 octets) pour respecter la limite 16-bit du compteur d'octets ATAPI. `libata` ré-émet READ(10) pour les secteurs restants. La corruption `SQUASHFS error: zlib_inflate` est résolue.

**Nouveau blocage :** timeout sur les transferts >64 Ko (soft lockup après ~4 min). Il faut soit :
- Faire ré-émettre READ(10) par libata après 32 secteurs (libata ne le fait pas nativement avec une réponse courte),
- Ou optimiser l'initrd pour lire les fichiers critiques en ≤32 secteurs avant le lockup.

### B) sd_mod dans l'initrd (option 2)
Nécessite `sd_mod.ko` compilé pour le noyau 2.6.35.7-android-x86+. Introuvable localement, pas dans `system.img`. Nécessite des sources + toolchain cross.

### C) Initrd autonome (option 1bis)
Mettre un système Android minimal directement dans l'initrd. Limité à ~32 MB par le kernel 2.6.35, insuffisant pour Android complet.

## Fichiers concernés
- `crates/froyo-vmm/src/ide.rs` — émulation IDE/ATAPI (READ(10), DRQ toggle)
- `crates/froyo-vmm/src/hdd.rs` — émulation IDE hard disk secondaire (0x170)
- `crates/froyo-vmm/src/lib.rs` — dispatch ports 0x170/0x376, IRQ15
- `crates/froyo/src/main.rs` — détection framebuffer, run_window
- `crates/froyo-boot/src/lib.rs` — boot_params, cmdline, DEFAULT_CMDLINE
- `/tmp/opencode/android_hdd.img` — disque dur ext2 (171 MB, extrait de system.sfs)

## Validation M6
1. `dd` depuis CD-ROM secteur par secteur fonctionne (`dd bs=2048` OK pour ramdisk.img)
2. `mount -o loop system.sfs /sfs` depuis RAM (pas ATAPI) — à tester avec dd bs=2048 puis loop
3. `switch_root /android /init` démarre l'init d'Android
4. Pixels non-nuls détectés sur le FB (log `[fb] activity detected`)
5. `surfaceflinger` / `zygote` démarrent (pas de `cannot find '/system/bin/...'`)

## Dépendances
- Aucune nouvelle dépendance externe

## État Git
- Dernier commit : `b51317a` fix: ATAPI READ(10) provide all requested sectors to fix squashfs corruption
- Tout est pushé sur `origin/main`
