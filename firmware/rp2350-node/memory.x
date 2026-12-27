/* Raspberry Pi Pico 2 W: 4 MiB QSPI flash, 520 KiB SRAM.
 *
 * This image runs in ACTIVE of the rp2350-boot bootloader (M13-028; the
 * whole layout is in rp2350-boot/memory.x and src/ota.rs). The last 64 KiB of
 * flash hold the persistent state (two 32 KiB slots,
 * rhizo_node_app::flash_store) and the 8 KiB below them the update record
 * (manage.rs). Both are outside every image slot, so neither a new image nor
 * a swap erases the node's provisioning or ledger. */
MEMORY {
    FLASH : ORIGIN = 0x10012000, LENGTH = 1536K
    RAM   : ORIGIN = 0x20000000, LENGTH = 512K
    SRAM4 : ORIGIN = 0x20080000, LENGTH = 4K
    SRAM5 : ORIGIN = 0x20081000, LENGTH = 4K
}

SECTIONS {
    /* The RP2350 boot ROM looks for an IMAGE_DEF block near the start. */
    .start_block : ALIGN(4)
    {
        __start_block_addr = .;
        KEEP(*(.start_block));
        KEEP(*(.boot_info));
    } > FLASH
} INSERT AFTER .vector_table;

/* Move .text to start after the boot block. */
_stext = ALIGN(ADDR(.start_block) + SIZEOF(.start_block), 8);

SECTIONS {
    /* picotool `info` reads these. */
    .bi_entries : ALIGN(4)
    {
        __bi_entries_start = .;
        KEEP(*(.bi_entries));
        . = ALIGN(4);
        __bi_entries_end = .;
    } > FLASH
} INSERT AFTER .text;

SECTIONS {
    .end_block : ALIGN(4)
    {
        __end_block_addr = .;
        KEEP(*(.end_block));
    } > FLASH
} INSERT AFTER .uninit;

PROVIDE(start_to_end = __end_block_addr - __start_block_addr);
PROVIDE(end_to_start = __start_block_addr - __end_block_addr);
