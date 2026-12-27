/* Pico 2 W flash layout with two image slots (M13-028). Offsets from 0x10000000:
 *
 *   0x000000  64 KiB   this bootloader (the boot ROM starts it)
 *   0x010000   8 KiB   BOOTLOADER_STATE (embassy-boot: swap magic and progress)
 *   0x012000  1536 KiB ACTIVE: the running image, linked here (rp2350-node)
 *   0x192000  1540 KiB DFU: the next image, or the previous one after a swap
 *   0x313000   876 KiB free
 *   0x3ee000   8 KiB   update record (rp2350-node manage.rs)
 *   0x3f0000  64 KiB   Node state (node-app flash_store)
 *
 * The same numbers are in rp2350-node/memory.x and src/hw.rs; a test there
 * checks them. */
MEMORY {
  FLASH            : ORIGIN = 0x10000000, LENGTH = 64K
  BOOTLOADER_STATE : ORIGIN = 0x10010000, LENGTH = 8K
  ACTIVE           : ORIGIN = 0x10012000, LENGTH = 1536K
  DFU              : ORIGIN = ORIGIN(ACTIVE) + LENGTH(ACTIVE), LENGTH = LENGTH(ACTIVE) + 4K
  RAM              : ORIGIN = 0x20000000, LENGTH = 512K
}

SECTIONS {
    /* The boot ROM looks for the IMAGE_DEF in the first 4 KiB. */
    .start_block : ALIGN(4)
    {
        __start_block_addr = .;
        KEEP(*(.start_block));
        KEEP(*(.boot_info));
    } > FLASH
} INSERT AFTER .vector_table;

_stext = ALIGN(ADDR(.start_block) + SIZEOF(.start_block), ALIGNOF(.text));

SECTIONS {
    .end_block : ALIGN(4)
    {
        __end_block_addr = .;
        KEEP(*(.end_block));
    } > FLASH
} INSERT AFTER .uninit;

PROVIDE(start_to_end = __end_block_addr - __start_block_addr);
PROVIDE(end_to_start = __start_block_addr - __end_block_addr);

__bootloader_state_start = ORIGIN(BOOTLOADER_STATE) - ORIGIN(FLASH);
__bootloader_state_end = ORIGIN(BOOTLOADER_STATE) + LENGTH(BOOTLOADER_STATE) - ORIGIN(FLASH);
__bootloader_active_start = ORIGIN(ACTIVE) - ORIGIN(FLASH);
__bootloader_active_end = ORIGIN(ACTIVE) + LENGTH(ACTIVE) - ORIGIN(FLASH);
__bootloader_dfu_start = ORIGIN(DFU) - ORIGIN(FLASH);
__bootloader_dfu_end = ORIGIN(DFU) + LENGTH(DFU) - ORIGIN(FLASH);
