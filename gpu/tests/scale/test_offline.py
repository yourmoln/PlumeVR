"""CPU-only tests. Synthetic counters and packets never become measurement files."""
from contextlib import nullcontext, redirect_stderr, redirect_stdout
import io
import json
import struct
import subprocess
import sys
import unittest
from unittest.mock import MagicMock, patch

sys.dont_write_bytecode = True
import run  # noqa: E402


def fixture(n):
    data = bytearray()
    for i in range(n):
        idr = i in (0, 4)
        header = b"test" if idr else b""
        video = bytes([i, 0xff])
        data += struct.pack("<QBI", (i + 1) * 1_000_000_000 // 90, idr, len(header))
        data += header + struct.pack("<I", len(video)) + video
    return bytes(data)


class Offline(unittest.TestCase):
    cli = ["--source", "../ALVR", "--work-dir", "../gpu-scale-build"]
    idle = "NVIDIA GeForce RTX 3080, test, 10240, 4096, 10, 10, 0, 0, 60"

    def setUp(self):
        # A test must fail closed even if the controller grows a new subprocess call.
        no_process = patch.object(subprocess, "Popen", side_effect=AssertionError("Process launch"))
        no_process.start()
        self.addCleanup(no_process.stop)

    def test_default_only_builds(self):
        for flags in ([], ["--through", "build"]):
            with patch.object(run, "paths", return_value=("src", "work", None)), \
                    patch.object(run, "scratch_directory", return_value=nullcontext("root")), \
                    patch.object(run, "build") as build, patch.object(run, "verify") as verify, \
                    patch.object(run, "preflight") as preflight:
                run.main(self.cli + flags)
                build.assert_called_once_with("root", "src", None)
                verify.assert_not_called()
                preflight.assert_not_called()

    def test_requires_explicit_hardware_flags(self):
        for flags in (["--save"], ["--through", "verify"], ["--through", "build", "--save"],
                      ["--through", "verify", "--sav"], ["--through", "pilot"]):
            with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                run.options(self.cli + flags)
        args = run.options(self.cli + ["--through", "verify", "--save"])
        self.assertTrue(args.save and args.through == "verify")

    def test_forbid_work_in_inputs(self):
        args = run.options(self.cli + ["--sdk", "../tools"])
        for root in (run.base.PC, args.source, args.sdk):
            for candidate in (root, root / "nested" / ".." / "output"):
                args.work_dir = candidate
                with self.assertRaisesRegex(RuntimeError, "outside"):
                    run.paths(args)

    def test_preflight_limits_and_missing_data(self):
        with patch.object(subprocess, "check_output", return_value=self.idle):
            self.assertEqual(run.preflight()["free_mib"], 4096)
        cases = ["", self.idle + "\n" + self.idle]
        for field, value in ((0, "Other"), (1, ""), (2, "9999"), (3, "4095"), (4, "11"),
                             (5, "11"), (6, "1"), (7, "1"), (8, "61"), (5, "N/A"), (4, "-1")):
            parts = self.idle.split(", ")
            parts[field] = value
            cases.append(", ".join(parts))
        for line in cases:
            with self.subTest(counter=line), patch.object(subprocess, "check_output", return_value=line), \
                    patch.object(subprocess, "run") as child, self.assertRaises(RuntimeError):
                run.measure(MagicMock(), {}, "pilot", "copy")
            child.assert_not_called()

    def test_busy_before_build_saves_incomplete_report(self):
        root = MagicMock()
        report_file = root / "report.json"
        with patch.object(run, "preflight", side_effect=RuntimeError("STOP busy")), \
                patch.object(run, "build") as build, self.assertRaisesRegex(RuntimeError, "busy"):
            run.verify(root, "src", None)
        build.assert_not_called()
        result = json.loads(report_file.write_text.call_args.args[0])
        self.assertFalse(result["complete"])
        self.assertEqual(result["runs"], [])
        report_file.replace.assert_called_once_with(root.parent / "latest.json")

    def test_packets(self):
        data = fixture(8)
        packets = run.unpack(data, 8)
        self.assertEqual([i for i, p in enumerate(packets) if p["idr"]], [0, 4])
        for bad in (b"", data[:9], data[:-1], data + b"\x00", data[:8] + b"\x00" + data[9:]):
            with self.assertRaises(RuntimeError):
                run.unpack(bad, 8)

    def test_margins(self):
        for stage, limit in (("encoded", 90), ("balanced", 100), ("verify", 160)):
            with self.subTest(stage=stage), self.assertRaisesRegex(RuntimeError, "STOP"):
                run.check_margin(stage, [{"peak_local": limit * run.MIB}])

    def exercise(self, fault=None):
        tree = MagicMock()
        capture = tree / "capture.bin"
        counter = 0

        def stub(args, **kwargs):
            nonlocal counter
            counter += 1
            _, stage, mode = args
            n = 3 if stage == "pilot" else 8
            size = "1536 672" if n == 3 else "2176 960"
            local = 20480 if mode == "copy" else 16384
            baseline = 8192 if mode == "copy" else 4096
            high = 184 * run.MIB if fault == "high" else local
            lines = [f"MODE {counter} {stage} {mode} {size}", f"MEM device 0 {baseline} 0",
                     "MEM surface 0 8192 0", "MEM init 0 8192 0"]
            groups = {"upload": n} if stage in ("pilot", "encoded") else {"eye": 2}
            if "eye" in groups:
                lines.append("MEM eyes 0 8192 0")
            if stage == "verify":
                groups["ffr"] = n
            for key, count in groups.items():
                for i in range(count):
                    val = i + 100 if key == "ffr" and mode == "copy" and fault == "pixel" else i
                    lines.append(f"SHA {key} {i} {val:064x}")
            for i in range(n):
                lines.append(f"MEM before {i} {local} 0")
                if fault != "missing":
                    lines.append(f"MEM after {i} {local if i >= 2 else 8192} 0")
            lines.extend(f"MEM {tag} {n} 4096 0" for tag in ("shutdown", "released", "closed"))
            lines.append(f"PEAK {high} 42")
            blob = fixture(n)
            if fault == "bytes" and mode == "direct":
                blob = blob[:-1] + b"\xaa"
            capture.read_bytes.return_value = blob
            return subprocess.CompletedProcess(args, 0, "\n".join(lines).encode(), b"")

        report = dict(runs=[], packets={}, comparisons=[])
        with patch.object(run, "preflight", return_value={}) as gate, \
                patch.object(subprocess, "run", side_effect=stub), \
                patch.object(run.time, "sleep"), redirect_stdout(io.StringIO()):
            run.sequence(report, tree, {})
        self.assertEqual(gate.call_count, 9)
        return report

    def test_order_deltas_and_readback_exclusion(self):
        report = self.exercise()
        self.assertEqual(len(report["runs"]), 9)
        pairs = report["comparisons"]
        self.assertEqual([c["stage"] for c in pairs], ["encoded", "balanced", "balanced"])
        self.assertEqual([c["delta_local"] for c in pairs], [4096] * 3)
        self.assertEqual([c["delta_above_device"] for c in pairs], [0] * 3)
        self.assertEqual([c["copy"] for c in pairs], [2, 4, 7])

    def test_abort(self):
        for fault, message in (("bytes", "Byte mismatch"), ("pixel", "Input mismatch"),
                               ("high", "Memory sample"), ("missing", "frame data")):
            with self.subTest(fault=fault), self.assertRaisesRegex(RuntimeError, message):
                self.exercise(fault)


if __name__ == "__main__":
    unittest.main()
