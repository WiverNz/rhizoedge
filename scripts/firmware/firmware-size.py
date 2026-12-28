#!/usr/bin/env python3
"""Checks that an ESP32 image leaves room in its firmware slot (M13-026).

Usage: firmware-size.py ELF [--min-free 5]

Uses the esptool that the firmware build installed, so CI needs nothing else.
"""
import argparse
import glob
import os
import subprocess
import sys
import tempfile

ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "firmware", "esp32-node")
CHIPS = {"riscv32imc-esp-espidf": "esp32c3", "riscv32imac-esp-espidf": "esp32c6"}


def slots(table):
    """The sizes of the app partitions in a partition CSV."""
    rows = [line.split("#")[0].split(",") for line in table.splitlines()]
    return [int(row[4], 0) for row in rows if len(row) >= 5 and row[1].strip() == "app"]


def free_percent(size, slot):
    return 100 * (slot - size) / slot


def image_size(elf):
    chip = next((c for t, c in CHIPS.items() if t in os.path.abspath(elf)), None)
    if chip is None:
        sys.exit("cannot tell the chip: the path must contain the Rust target")
    if os.name == "nt":
        # esp-flash.py builds on Windows with ESP_IDF_TOOLS_INSTALL_DIR=global.
        homes = [os.path.join(os.path.expanduser("~"), ".espressif"), os.path.join(ROOT, ".embuild/espressif")]
        pythons = [p for home in homes for p in glob.glob(os.path.join(home, "python_env/*/Scripts/python.exe"))]
    else:
        pythons = glob.glob(os.path.join(ROOT, ".embuild/espressif/python_env/*/bin/python"))
    if not pythons:
        sys.exit("no esptool found: build the firmware first")
    with tempfile.TemporaryDirectory() as folder:
        image = os.path.join(folder, "image.bin")
        subprocess.run(
            [pythons[0], "-m", "esptool", "--chip", chip, "elf2image", "--output", image, elf],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        return os.path.getsize(image)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("elf")
    parser.add_argument("--min-free", type=float, default=5)
    args = parser.parse_args()
    with open(os.path.join(ROOT, "partitions.csv"), encoding="utf-8") as table:
        slot = min(slots(table.read()))
    size = image_size(args.elf)
    free = free_percent(size, slot)
    print(f"image {size} bytes, slot {slot} bytes, free {slot - size} bytes ({free:.1f} %)")
    if free < args.min_free:
        sys.exit(f"less than {args.min_free} % of the slot is free")


if __name__ == "__main__":
    main()
