/* Boot header, stack initialization and instruction cache setup adapted
 * from pvvx/TLSRPGM UART2SWire cstartup_825x_floader.S. */
    .code 16
    .section .vectors,"ax"
    .global __start
    .global __reset
    .global __RAM_START_ADDR
    .global __RAM_SIZE_MAX
    .equ __RAM_START_ADDR, 0x00840000
    .equ __RAM_SIZE_MAX, 60 * 1024
    .equ IRQ_STK_SIZE, 0x200

__start:
    tj      __reset
    .short  0x1234
    .org    0x04
    .word   0
    .word   0x544c4e4b
    .word   0x00880000 + _ramcode_size_div_16_
    .org    0x10
    tj      __reset
    .org    0x18
    .word   _bin_size_
    .word   0
    .org    0x20
__reset:
    tmovs   r0, #0x12
    tmcsr   r0
    tloadr  r0, irq_stack
    tmov    r13, r0

    tmovs   r0, #0x13
    tmcsr   r0
    tloadr  r0, svc_stack
    tmov    r13, r0

    tmov    r0, #0
    tloadr  r1, bss_start
    tloadr  r2, bss_end
zero_bss:
    tcmp    r1, r2
    tjge    bss_done
    tstorer r0, [r1, #0]
    tadd    r1, #4
    tj      zero_bss
bss_done:
    tloadr  r1, cache_tag_start
    tloadr  r2, cache_tag_end
zero_tags:
    tcmp    r1, r2
    tjge    tags_done
    tstorer r0, [r1, #0]
    tadd    r1, #4
    tj      zero_tags
tags_done:
    tloadr  r1, cache_config_register
    tloadr  r0, cache_start_block
    tstorerb r0, [r1, #0]
    tadd    r0, #1
    tstorerb r0, [r1, #1]

    tjl     main
halt:
    tj      halt

    .balign 4
irq_stack:             .word __RAM_START_ADDR + __RAM_SIZE_MAX
svc_stack:             .word __RAM_START_ADDR + __RAM_SIZE_MAX - IRQ_STK_SIZE
bss_start:             .word _start_bss_
bss_end:               .word _end_bss_
cache_tag_start:       .word _ictag_start_
cache_tag_end:         .word _ictag_end_
cache_config_register: .word 0x0080060c
cache_start_block:     .word _ramcode_size_div_256_
    .end
