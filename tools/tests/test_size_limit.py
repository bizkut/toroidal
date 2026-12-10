#!/usr/bin/env python3
"""INST-3, UPD-1: host tests for the 948 KB Ferrite image limit (ferrite#523): `python3 -m unittest discover -s tools/tests`.

A 960 KB tx-bench image boot-looped on the black radio (Dec 9, 2026); 944.7 KB ran. Until a read-back explains it,
a Ferrite image stops below stock's marker sector at 0x080F0000 (948 KB): btf.py pack, flash.py and the .ffw check
refuse one past it. Stock images keep their own marker handling (BACKUP-12).
"""
import os
import struct
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..")
sys.path.insert(0, HERE)
import btf  # noqa: E402
import ffw  # noqa: E402

KB948 = 948 * 1024


def image(size, ferrite=True):
    """A synthetic image the bootloader would start: SP, reset vector, both model tags, padded with 0xFF to `size`;
    with the Ferrite mark when `ferrite`."""
    img = bytearray(b"\xFF" * size)
    struct.pack_into("<II", img, 0, 0x20018000, btf.APP_BASE + 0x801)
    img[btf.MODEL_OFF:btf.MODEL_OFF + len(btf.MODEL_TAG)] = btf.MODEL_TAG
    img[btf.MODEL_OFF_BOOT:btf.MODEL_OFF_BOOT + len(btf.MODEL_TAG)] = btf.MODEL_TAG
    body = (b"Ferrite terminal" if ferrite else b"stock firmware") + bytes(range(256)) * 4
    img[0x800:0x800 + len(body)] = body
    return bytes(img)


def run(*args):
    return subprocess.run([sys.executable, *args], capture_output=True, text=True, cwd=os.path.join(HERE, ".."))


class Limit(unittest.TestCase):
    def test_constant(self):
        self.assertEqual(btf.FERRITE_MAX, KB948)
        self.assertEqual(btf.APP_BASE + btf.FERRITE_MAX, btf.MARKER_ADDR)

    def test_ferrite_at_the_limit_passes(self):
        self.assertEqual(btf.ferrite_size_errors(image(KB948)), [])
        self.assertEqual(btf.check_image(image(KB948)), [])

    def test_ferrite_one_byte_over_is_refused(self):
        errs = btf.ferrite_size_errors(image(KB948 + 1))
        self.assertEqual(len(errs), 1)
        self.assertIn("948 KB", errs[0])
        self.assertIn(f"{KB948 + 1:,} bytes", errs[0])
        self.assertIn("ferrite#523", errs[0])

    def test_stock_past_the_limit_is_not_this_checks_business(self):
        self.assertEqual(btf.ferrite_size_errors(image(KB948 + 0x1000, ferrite=False)), [])

    def test_ffw_firmware_limit(self):
        self.assertEqual(ffw.BTF_MAX, btf.FERRITE_MAX + btf.BLOCK)


class Tools(unittest.TestCase):
    """btf.py pack and flash.py's dry run (what tools/mkbtf.sh runs, no port), on files."""

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)

    def file(self, name, data):
        p = os.path.join(self.dir.name, name)
        with open(p, "wb") as f:
            f.write(data)
        return p

    def test_pack(self):
        ok = self.file("ok.bin", image(KB948))
        r = run(os.path.join(HERE, "btf.py"), "pack", ok, ok + ".btf")
        self.assertEqual(r.returncode, 0, r.stderr)
        big = self.file("big.bin", image(KB948 + 1))
        r = run(os.path.join(HERE, "btf.py"), "pack", big, big + ".btf")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("948 KB", r.stderr)
        self.assertIn("ferrite#523", r.stderr)
        self.assertFalse(os.path.exists(big + ".btf"))

    def test_flash_dry_run_ferrite(self):
        # A packed file is padded to whole 1 KB blocks: 948 KB + 1 byte arrives as 949 KB.
        ok = self.file("ok.btf", btf.pack(image(KB948)))
        r = run(os.path.join(HERE, "flash.py"), "--dry-run", "-", ok)
        self.assertEqual(r.returncode, 0, r.stderr)
        big = self.file("big.btf", btf.pack(image(KB948 + 1)))
        r = run(os.path.join(HERE, "flash.py"), "--dry-run", "-", big)
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("refusing to flash", r.stderr)
        self.assertIn("948 KB", r.stderr)
        self.assertIn("ferrite#523", r.stderr)

    def test_flash_dry_run_stock_unchanged(self):
        # A stock image past 948 KB goes as it always has: as it is when it already covers the marker page.
        big = self.file("stock.btf", btf.pack(image(btf.MARKER_OFF + btf.MARKER_PAGE + 0x400, ferrite=False)))
        r = run(os.path.join(HERE, "flash.py"), "--dry-run", "-", big)
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertIn("stock image padded through 0x080F07FF", r.stdout)
        r = run(os.path.join(HERE, "flash.py"), "--dry-run", "--as-is", "-", big)
        self.assertEqual(r.returncode, 0, r.stderr)


if __name__ == "__main__":
    unittest.main()
