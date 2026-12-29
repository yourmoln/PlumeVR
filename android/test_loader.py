"""Offline regression tests for the Android loader and ELF layout checks."""

import unittest

from openxr_loader import DEFAULT_LOADER, LOADERS
from verify_apk import check_segments


class SegmentChecks(unittest.TestCase):
    # Columns follow llvm-readelf -W -l. Addresses are from the pinned ARM64 DSOs.
    loader = """
    LOAD       0x17bca0 0x17fca0 0x17fca0 0x7f90 0x7f90 RW 0x4000
    LOAD       0x183c30 0x18bc30 0x18bc30 0x01b8 0x2a50 RW 0x4000
    GNU_RELRO  0x17bca0 0x17fca0 0x17fca0 0x7f90 0x8360 R  0x1
    """
    client = """
    LOAD       0x871620 0x879620 0x879620 0x491b8 0x499e0 RW 0x4000
    LOAD       0x8ba7d8 0x8c67d8 0x8c67d8 0x01880 0x022b8 RW 0x4000
    GNU_RELRO  0x871620 0x879620 0x879620 0x491b8 0x499e0 R  0x1
    """

    def test_zero_padding_after_loader_data(self):
        result = check_segments(self.loader, 16384, "loader")
        self.assertEqual(result["load_alignments"], [16384, 16384])

    def test_dedicated_client_relro(self):
        check_segments(self.client, 16384, "client")

    def test_writable_bytes_after_relro(self):
        with self.assertRaisesRegex(ValueError, "Writable data"):
            check_segments(self.client.replace("0x499e0 RW", "0x499f0 RW"), 16384, "client")

    def test_invalid_loads(self):
        for bad in ("0x1000", "0x5000"):
            with self.subTest(alignment=bad), self.assertRaisesRegex(ValueError, "LOAD alignment"):
                check_segments(self.loader.replace("0x4000", bad, 1), 16384, "loader")
        with self.assertRaisesRegex(ValueError, "LOAD alignment"):
            check_segments(self.loader.replace("0x17bca0", "0x17bc90", 1), 16384, "loader")

    def test_legacy_requires_explicit_selection(self):
        legacy = """
        LOAD      0x10d9d8 0x10e9d8 0x10e9d8 0x7780 0x9a48 RW 0x1000
        GNU_RELRO 0x10d9d8 0x10e9d8 0x10e9d8 0x7628 0x7628 R  0x1
        """
        with self.assertRaisesRegex(ValueError, "LOAD alignment"):
            check_segments(legacy, LOADERS[DEFAULT_LOADER].alignment, "legacy")
        check_segments(legacy, LOADERS["1.0.34"].alignment, "legacy")


if __name__ == "__main__":
    unittest.main()
