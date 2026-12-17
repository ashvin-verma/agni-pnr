/* Vortex kernel image for vx_soc: the CTA entry window at the ROM base. */
ENTRY(_start)
SECTIONS {
  . = 0x80000000;
  .text : { *(.text.start) *(.text*) }
  .rodata : { *(.rodata*) }
  /DISCARD/ : { *(.eh_frame*) *(.comment*) *(.riscv.attributes) }
}
