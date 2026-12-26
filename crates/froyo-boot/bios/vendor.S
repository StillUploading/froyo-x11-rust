# froyo-boot mini BIOS stubs (16-bit real mode, runs at segment 0xE000).
#
# Assembled at development time with:
#   as --32 bios/vendor.S -o bios/vendor.o && objcopy -O binary -j .text bios/vendor.o bios/vendor.bin
# The resulting binary is committed; the build does not need an assembler.
#
# Register conventions: Linux's real-mode setup calls the BIOS through
# `intcall` (arch/x86/boot/bioscall.S), which saves/restores all registers on
# the stack around the `int` instruction and copies the final register image
# back out. A BIOS handler therefore has to modify the saved register frame
# to return values. After our prologue
#
#     pushfw; pushal; push %ds; push %es; (ds = cs); mov %sp, %bp
#
# the stack frame relative to BP is:
#   +0  saved ES          +20 saved EBX       +38 return IP
#   +2  saved DS          +24 saved EDX       +40 return CS
#   +4  saved EDI         +28 saved ECX       +42 EFLAGS (pushed by `int`)
#   +8  saved ESI         +32 saved EAX       +44 ...
#   +12 saved EBP         +36 saved EFLAGS
#   +16 saved ESP
#
# We write return values into the save slots and patch CF/ZF in the interrupt
# frame at [bp+42]. The epilogue pops everything back and does `iret`.

# ---- configuration (kept in sync with froyo-boot::layout) ----
.equ LFB_BASE,   0x30000000
.equ FB_WIDTH,   1024
.equ FB_HEIGHT,  768
.equ RAM_END,    0x20000000      # 512 MiB usable RAM

.equ FR_EAX, 32
.equ FR_EBX, 20
.equ FR_ECX, 28
.equ FR_EDX, 24
.equ FR_ESI, 8
.equ FR_EDI, 4
.equ FR_EFLAGS, 42

.section .text
.code16
.globl _start
_start:
    # Table consumed by the host: (vector, handler offset) pairs, 0xFF ends.
bios_vectors:
    .byte 0x10; .word int10_handler
    .byte 0x11; .word int11_handler
    .byte 0x12; .word int12_handler
    .byte 0x13; .word int13_handler
    .byte 0x15; .word int15_handler
    .byte 0x16; .word int16_handler
    .byte 0x1a; .word int1a_handler
    .byte 0x1c; .word int1c_handler
    .byte 0x42; .word int10_handler
    .byte 0xff

# Common prologue / epilogue.
.macro BIOS_PROLOGUE
    pushfw
    pushal
    push %ds
    push %es
    push %cs
    pop %ds
    movw %sp, %bp
.endm

.macro BIOS_EPILOGUE
    pop %es
    pop %ds
    popal
    popfw
    iret
.endm

# ============================ INT 10h ============================
# AH=0Eh teletype (mirrored to COM1 for bring-up), AH=00h/03h/0Fh/12h/1Ah
# misc, and VBE (AH=4Fh) functions 00/01/02/03/04/05.
int10_handler:
    BIOS_PROLOGUE
    cmpb $0x4f, %ah
    je .Lvesa
    cmpb $0x0e, %ah
    je .Lteletype
    cmpb $0x03, %ah
    je .Lget_cursor
    cmpb $0x0f, %ah
    je .Lget_mode
    cmpb $0x00, %ah
    je .Lset_mode
    cmpb $0x1a, %ah
    je .Ldisp_combo
    cmpb $0x12, %ah
    je .Lalt_select
    jmp .Ldone
.Lteletype:
    # AL = character; mirror to COM1 (0x3F8).
    push %dx
    movw $0x3f8, %dx
    outb %al, %dx
    pop %dx
    jmp .Ldone
.Lget_cursor:
    movl $0, FR_ECX(%bp)
    movl $0, FR_EDX(%bp)
    jmp .Ldone
.Lget_mode:
    movl FR_EAX(%bp), %eax
    andl $0xffff0000, %eax
    orl $0x8003, %eax
    movl %eax, FR_EAX(%bp)
    jmp .Ldone
.Lset_mode:
    movb $0x03, %al
    jmp .Ldone
.Ldisp_combo:
    movl FR_EAX(%bp), %eax
    andl $0xffffff00, %eax
    orl $0x1a, %eax
    movl %eax, FR_EAX(%bp)
    movl $0, FR_EBX(%bp)
    jmp .Ldone
.Lalt_select:
    movl FR_EBX(%bp), %eax
    andl $0xffffff00, %eax
    orl $0x10, %eax
    movl %eax, FR_EBX(%bp)
    jmp .Ldone
.Lvesa:
    cmpb $0x00, %al
    je .Lvesa_info
    cmpb $0x01, %al
    je .Lvesa_mode_info
    cmpb $0x02, %al
    je .Lvesa_set_mode
    cmpb $0x03, %al
    je .Lvesa_get_mode
    cmpb $0x04, %al
    je .Lvesa_ok
    cmpb $0x05, %al
    je .Lvesa_ok
    cmpb $0x0a, %al
    je .Lvesa_fail
    jmp .Lvesa_fail
.Lvesa_ok:
    movl $0x004f, FR_EAX(%bp)
    jmp .Ldone
.Lvesa_fail:
    movl $0x014f, FR_EAX(%bp)
    jmp .Ldone
.Lvesa_info:
    # copy 512-byte VbeInfoBlock to ES:DI
    push %cx
    push %si
    movw $vbe_info, %si
    movw $256, %cx
    cld
    rep movsw
    pop %si
    pop %cx
    movl $0x004f, FR_EAX(%bp)
    jmp .Ldone
.Lvesa_mode_info:
    cmpl $0x01ff, FR_ECX(%bp)
    jne .Lvesa_fail
    push %cx
    push %si
    movw $vbe_mode_info, %si
    movw $128, %cx
    cld
    rep movsw
    pop %si
    pop %cx
    movl $0x004f, FR_EAX(%bp)
    jmp .Ldone
.Lvesa_set_mode:
    movl FR_EBX(%bp), %eax
    andl $0x01ff, %eax
    # Accept any VBE mode number (vesafb may try several before settling).
    movw $0x01ff, current_mode
    movl $0x004f, FR_EAX(%bp)
    jmp .Ldone
.Lvesa_get_mode:
    movzwl current_mode, %eax
    movl %eax, FR_EBX(%bp)
    movl $0x004f, FR_EAX(%bp)
    jmp .Ldone
.Ldone:
    BIOS_EPILOGUE

# ============================ INT 15h ============================
int15_handler:
    BIOS_PROLOGUE
    cmpl $0xe820, FR_EAX(%bp)
    je .Le820
    cmpl $0xe801, FR_EAX(%bp)
    je .Le801
    cmpb $0x88, %ah
    je .L88
    cmpb $0x24, %ah
    je .La20
    cmpb $0xc0, %ah
    je .Lmca
    cmpb $0xe9, %ah
    je .List
    # unknown: CF=1
    orw $0x0001, FR_EFLAGS(%bp)
    BIOS_EPILOGUE
.Le820:
    cmpl $0x534d4150, FR_EDX(%bp)
    jne .L15_fail
    movl FR_EBX(%bp), %ebx
    cmpl $e820_count, %ebx
    jae .Le820_last
    # Copy entry EBX to the caller's buffer ES:DI (24 bytes).
    # ES is still the caller's segment; DS=CS (table lives in our segment).
    push %esi
    push %di
    movw $e820_table, %si
    movl %ebx, %eax
    shll $1, %eax
    leal (%eax,%eax,2), %eax
    shll $2, %eax
    addw %ax, %si
    # Linux 2.6.35 asks for a 20-byte buffer (struct e820entry); newer
    # callers may ask for 24 (with ACPI attributes). Never write more than
    # the caller's buffer size or we clobber the setup block's BSS.
    movl FR_ECX(%bp), %eax
    cmpl $24, %eax
    jae .Le820_24
    movl $5, %ecx
    jmp .Le820_copy
.Le820_24:
    movl $6, %ecx
.Le820_copy:
    cld
    rep movsl
    pop %di
    pop %esi
    incl %ebx
    movl %ebx, FR_EBX(%bp)
    movl $0x534d4150, FR_EAX(%bp)
    movl FR_ECX(%bp), %eax
    cmpl $24, %eax
    jae .Le820_ret24
    movl $20, FR_ECX(%bp)
    jmp .Le820_ret
.Le820_ret24:
    movl $24, FR_ECX(%bp)
.Le820_ret:
    andw $0xfffe, FR_EFLAGS(%bp)
    BIOS_EPILOGUE
.Le820_last:
    movl $0, FR_EBX(%bp)
    movl $0x534d4150, FR_EAX(%bp)
    orw $0x0001, FR_EFLAGS(%bp)
    BIOS_EPILOGUE
.Le801:
    movl FR_EAX(%bp), %eax
    andl $0xffff0000, %eax
    orl $0x00003c00, %eax
    movl %eax, FR_EAX(%bp)
    movl FR_EBX(%bp), %eax
    andl $0xffff0000, %eax
    movl %eax, FR_EBX(%bp)
    movl FR_ECX(%bp), %eax
    andl $0xffff0000, %eax
    orl $0x00001f00, %eax
    movl %eax, FR_ECX(%bp)
    movl FR_EDX(%bp), %eax
    andl $0xffff0000, %eax
    movl %eax, FR_EDX(%bp)
    andw $0xfffe, FR_EFLAGS(%bp)
    BIOS_EPILOGUE
.L88:
    movl FR_EAX(%bp), %eax
    andl $0xffff0000, %eax
    orl $0x0000fc00, %eax
    movl %eax, FR_EAX(%bp)
    andw $0xfffe, FR_EFLAGS(%bp)
    BIOS_EPILOGUE
.La20:
    movl FR_EAX(%bp), %eax
    andl $0xffff0000, %eax
    movl %eax, FR_EAX(%bp)
    andw $0xfffe, FR_EFLAGS(%bp)
    BIOS_EPILOGUE
.Lmca:
    # no MCA: leave AH=0, CF clear
    movl FR_EAX(%bp), %eax
    andl $0xffffff00, %eax
    movl %eax, FR_EAX(%bp)
    andw $0xfffe, FR_EFLAGS(%bp)
    BIOS_EPILOGUE
.List:
    # Intel SpeedStep query: signature 0x47534943 -> unsupported
    movl $0, FR_EAX(%bp)
    movl $0, FR_EBX(%bp)
    movl $0, FR_ECX(%bp)
    movl $0, FR_EDX(%bp)
    andw $0xfffe, FR_EFLAGS(%bp)
    BIOS_EPILOGUE
.L15_fail:
    orw $0x0001, FR_EFLAGS(%bp)
    BIOS_EPILOGUE

# ============================ INT 16h ============================
int16_handler:
    BIOS_PROLOGUE
    cmpb $0x02, %ah
    je .L16_shift
    cmpb $0x01, %ah
    je .L16_empty
    cmpb $0x11, %ah
    je .L16_empty
    # read key: nothing available -> AX=0
    movl FR_EAX(%bp), %eax
    andl $0xffff0000, %eax
    movl %eax, FR_EAX(%bp)
    BIOS_EPILOGUE
.L16_shift:
    movl FR_EAX(%bp), %eax
    andl $0xffff0000, %eax
    movl %eax, FR_EAX(%bp)
    BIOS_EPILOGUE
.L16_empty:
    # ZF=1: no keystroke available
    orw $0x0040, FR_EFLAGS(%bp)
    BIOS_EPILOGUE

# ============================ INT 11h/12h ============================
int11_handler:
    pushfw
    movw $0x0021, %ax
    popfw
    iret
int12_handler:
    pushfw
    movw $640, %ax
    popfw
    iret
int13_handler:
    pushfw
    movb $0x01, %ah     # invalid function
    popfw
    stc
    iret
int1a_handler:
    BIOS_PROLOGUE
    cmpb $0x00, %ah
    je .L1a_ticks
    cmpb $0x02, %ah
    je .L1a_rtc
    cmpb $0x04, %ah
    je .L1a_ticks
    orw $0x0001, FR_EFLAGS(%bp)
    BIOS_EPILOGUE
.L1a_ticks:
    movl $0, FR_ECX(%bp)
    movl $0, FR_EDX(%bp)
    andw $0xfffe, FR_EFLAGS(%bp)
    BIOS_EPILOGUE
.L1a_rtc:
    # 18:03:15 BCD, Thursday 2011-01-13.
    movl FR_ECX(%bp), %eax
    andl $0xffff0000, %eax
    orl $0x00001803, %eax
    movl %eax, FR_ECX(%bp)
    movl FR_EDX(%bp), %eax
    andl $0xffff0000, %eax
    orl $0x00001500, %eax
    movl %eax, FR_EDX(%bp)
    andw $0xfffe, FR_EFLAGS(%bp)
    BIOS_EPILOGUE
int1c_handler:
    iret

# ============================== data ==============================
current_mode:
    .word 0x01ff

e820_table:
    # base (u64), length (u64), type (u32), ACPI attributes (u32) = 24 bytes
    .long 0x00000000, 0x00000000; .long 0x0009fc00, 0x00000000; .long 1, 0
    .long 0x0009fc00, 0x00000000; .long 0x00000400, 0x00000000; .long 2, 0
    .long 0x000f0000, 0x00000000; .long 0x00010000, 0x00000000; .long 2, 0
    .long 0x00100000, 0x00000000; .long (RAM_END - 0x00100000), 0x00000000; .long 1, 0
    .long LFB_BASE,   0x00000000; .long 0x00800000, 0x00000000; .long 2, 0
e820_table_end:
.equ e820_count, (e820_table_end - e820_table) / 24

vbe_info:
    .ascii "VESA"
    .word 0x0200
    .long oem_string + 0xE0000000
    .long 0, 0, 0, 0          # capabilities
    .long vbe_modes + 0xE0000000
    .word 128                 # total video memory in 64 KiB units (8 MiB)
    .word 0x0100
    .long oem_vendor + 0xE0000000
    .long oem_product + 0xE0000000
    .long oem_revision + 0xE0000000
    .zero 222
    .zero 256

vbe_modes:
    .word 0x01ff, 0xffff

vbe_mode_info:
    .word 0x009b              # 0  mode attributes: supported|graphics|color|LFB
    .byte 0, 0                # 2  win A/B attributes
    .word 0                   # 4  win granularity
    .word 0                   # 6  win size
    .word 0                   # 8  win A segment
    .word 0                   # 10 win B segment
    .long 0                   # 12 win function pointer
    .word FB_WIDTH * 4        # 16 bytes per scanline
    .word FB_WIDTH, FB_HEIGHT # 18, 20
    .byte 8, 16               # 22, 23 char size
    .byte 1                   # 24 planes
    .byte 32                  # 25 bpp
    .byte 1                   # 26 number of banks
    .byte 6                   # 27 memory model: direct color
    .byte 0                   # 28 bank size
    .byte 1                   # 29 image pages
    .byte 0                   # 30 reserved
    .byte 8, 16               # 31, 32 red mask size/pos
    .byte 8, 8                # 33, 34 green
    .byte 8, 0                # 35, 36 blue
    .byte 8, 24               # 37, 38 reserved
    .byte 0                   # 39 direct color mode info
    .long LFB_BASE            # 40 physical framebuffer address
    .long 0                   # 44 offscreen memory offset
    .word 0                   # 48 offscreen memory size
    .zero 206                 # 50..255

oem_string:    .asciz "froyo-x11-rust VBE"
oem_vendor:    .asciz "froyo-x11-rust"
oem_product:   .asciz "shared-memory VESA framebuffer"
oem_revision:  .asciz "1.0"
