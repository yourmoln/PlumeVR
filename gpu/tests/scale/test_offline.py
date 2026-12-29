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
import sizes  # noqa: E402
import export_csv  # noqa: E402


def fixture(n, hz=90):
    data = bytearray()
    for i in range(n):
        idr = i in (0, 4)
        header = b"test" if idr else b""
        video = bytes([i, 0xff])
        data += struct.pack("<QBI", (i + 1) * 1_000_000_000 // hz, idr, len(header))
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
                build.assert_called_once_with("root", "src", None, run.DEFAULT)
                verify.assert_not_called()
                preflight.assert_not_called()

    def test_requires_explicit_hardware_flags(self):
        for flags in (["--save"], ["--through", "verify"], ["--through", "build", "--save"],
                      ["--through", "verify", "--sav"], ["--through", "pilot"], ["--desktop-load"],
                      ["--stability"], ["--through", "build", "--stability"]):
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

    def test_desktop_requires_extra_memory_thermal_and_power_headroom(self):
        line = "NVIDIA GeForce RTX 3080, test, 10240, 6144, 40, 10, 0, 0, 55, 115.00, 9501, P2"
        with patch.object(subprocess, "check_output", return_value=line):
            self.assertEqual(run.preflight(True)["power_w"], 115)
            with self.assertRaises(RuntimeError):
                run.preflight()
        for field, value in ((3, "6143"), (4, "41"), (5, "11"), (6, "1"),
                             (7, "1"), (8, "56"), (9, "115.01"), (9, "0"), (9, "N/A")):
            bad = line.split(", ")
            bad[field] = value
            with self.subTest(field=field), patch.object(subprocess, "check_output",
                                                         return_value=", ".join(bad)), \
                    patch.object(subprocess, "run") as child, self.assertRaises(RuntimeError):
                run.measure(MagicMock(), {}, "pilot", "copy", True)
            child.assert_not_called()

    @patch.object(run.time, "sleep")
    def test_low_clock_desktop_checks_multiple_counters(self, sleep):
        row = "NVIDIA GeForce RTX 3080, test, 10240, 7100, 22, 29, 0, 0, 41, 27.5, 405, P8"
        with patch.object(subprocess, "check_output", return_value=row):
            self.assertEqual(run.preflight(True)["mem_mhz"], 405)
        busy = row.replace(", 22, 29,", ", 46, 34,")
        with patch.object(subprocess, "check_output", side_effect=[busy, row]):
            self.assertEqual(run.preflight(True)["resamples"], 1)
            sleep.assert_called_once_with(0.5)
        with patch.object(subprocess, "check_output", return_value=busy) as check:
            with self.assertRaises(RuntimeError):
                run.preflight(True)
            self.assertEqual(check.call_count, 4)
        with patch.object(subprocess, "check_output", return_value=busy.replace("0, 0, 41", "1, 0, 41")) as check:
            with self.assertRaises(RuntimeError):
                run.preflight(True)
            self.assertEqual(check.call_count, 1)
        for index, value in ((5, "31"), (9, "46"), (10, "501"), (10, "0"),
                             (11, "P2"), (11, "N/A"), (7, "1"), (10, "N/A")):
            parts = row.split(", ")
            parts[index] = value
            with self.subTest(index=index), patch.object(subprocess, "check_output",
                                                         return_value=", ".join(parts)), \
                    self.assertRaises(RuntimeError):
                run.preflight(True)

    def test_packets(self):
        data = fixture(8)
        packets = run.unpack(data, 8)
        self.assertEqual([i for i, p in enumerate(packets) if p["idr"]], [0, 4])
        for bad in (b"", data[:9], data[:-1], data + b"\x00", data[:8] + b"\x00" + data[9:]):
            with self.assertRaises(RuntimeError):
                run.unpack(bad, 8)

    def test_margins(self):
        for stage, limit in (("encoded", 90), ("stereo", 100), ("verify", 160), ("stability", 152)):
            with self.subTest(stage=stage), self.assertRaisesRegex(RuntimeError, "STOP"):
                run.check_margin(stage, [{"peak_local": limit * run.MIB}])

    def exercise(self, fault=None, stability=False, name="balanced"):
        profile = run.PROFILES[name]
        tree = MagicMock()
        capture = tree / "capture.bin"
        counter = 0

        def stub(args, **kwargs):
            nonlocal counter
            counter += 1
            _, stage, mode = args
            n = 3 if stage == "pilot" else 96 if stage == "stability" else 8
            size = "1536 672" if n == 3 else f"{profile.width} {profile.height}"
            local = 20480 if mode == "copy" else 16384
            baseline = 8192 if mode == "copy" else 4096
            high = profile.limit * run.MIB if fault == "high" else local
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
                    lower = 32 if stage == "stability" else 2
                    lines.append(f"MEM after {i} {local if i >= lower else 8192} {i * 4096}")
            lines.extend(f"MEM {tag} {n} 4096 0" for tag in ("shutdown", "released", "closed"))
            lines.append(f"PEAK {high} {2 * n + 20}")
            blob = bytearray(fixture(n, profile.hz))
            if fault == "bytes" and mode == "direct":
                blob = blob[:-1] + b"\xaa"
            if stage == "stability" and fault == "prefix":
                blob[21] ^= 1
            if stage == "stability" and fault == "tail" and mode == "direct":
                blob[-1] ^= 1
            capture.read_bytes.return_value = blob
            return subprocess.CompletedProcess(args, 0, "\n".join(lines).encode(), b"")

        report = dict(runs=[], packets={}, comparisons=[], stability=stability, profile=name)
        with patch.object(run, "preflight", return_value={"free_mib": 6144}) as gate, \
                patch.object(subprocess, "run", side_effect=stub), \
                patch.object(run.time, "sleep"), redirect_stdout(io.StringIO()):
            run.sequence(report, tree, {})
        self.assertEqual(gate.call_count, 13 if stability else 9)
        return report

    def test_order_deltas_and_readback_exclusion(self):
        report = self.exercise()
        self.assertEqual(len(report["runs"]), 9)
        pairs = report["comparisons"]
        self.assertEqual([c["stage"] for c in pairs], ["encoded", "stereo", "stereo"])
        self.assertEqual([c["delta_local"] for c in pairs], [4096] * 3)
        self.assertEqual([c["delta_above_device"] for c in pairs], [0] * 3)
        self.assertEqual([c["copy"] for c in pairs], [2, 4, 7])

    def test_square_eye_profiles_and_timestamps(self):
        template = run.base.PC / "profiles/session-v20.14.1.json"
        video = json.loads(template.read_text(encoding="utf-8"))["session_settings"]["video"]
        ffr = video["foveated_encoding"]["content"]
        self.assertTrue(video["foveated_encoding"]["enabled"])
        original = run.PROFILES["original"]
        self.assertEqual(original.eye, video["transcoding_view_resolution"]["Absolute"]["width"])
        self.assertEqual(original.hz, video["preferred_fps"])
        self.assertEqual(original.describe()["mbps_by_frame"], {"0": video["bitrate"]["mode"]["ConstantMbps"]})
        self.assertEqual(original.describe()["codec"], video["preferred_codec"]["variant"])
        self.assertEqual(original.describe()["preset"], video["encoder_config"]["nvenc"]["quality_preset"]["variant"])
        with self.assertRaisesRegex(RuntimeError, "Timestamp"):
            run.unpack(fixture(8, 90), 8, 72)
        for name, profile in run.PROFILES.items():
            with self.subTest(name=name):
                expected = [sizes.dimension(profile.eye, ffr["center_size_" + a], ffr["edge_ratio_" + a])
                            for a in ("x", "y")]
                self.assertEqual([expected[0] * 2, expected[1]], profile.describe()["encoded"])
                self.assertEqual(run.options(self.cli + ["--profile", name]).profile, name)
                self.assertIn(f"limit = {profile.limit}", profile.header())
                report = self.exercise(stability=True, name=name)
                self.assertEqual(report["runs"][-1]["size"], (profile.width, profile.height))
                self.assertEqual(report["packets"]["stability"][95]["timestamp"], 96_000_000_000 // profile.hz)
                with self.assertRaisesRegex(RuntimeError, "Memory sample"):
                    self.exercise(fault="high", name=name)

    def test_abort(self):
        for fault, message in (("bytes", "Byte mismatch"), ("pixel", "Input mismatch"),
                               ("high", "Memory sample"), ("missing", "frame data")):
            with self.subTest(fault=fault), self.assertRaisesRegex(RuntimeError, message):
                self.exercise(fault)

    def test_extended_window_and_stream(self):
        report = self.exercise(stability=True)
        self.assertEqual([x["mode"] for x in report["runs"][9:]], ["copy", "direct", "direct", "copy"])
        self.assertEqual([c["copy"] for c in report["comparisons"][-2:]], [10, 13])
        self.assertEqual(len(report["packets"]["stability"]), 96)
        for case in report["runs"][9:]:
            self.assertEqual(case["window_start"], 32)
            self.assertEqual(case["range_local"], [case["median_local"]] * 2)
            self.assertEqual(case["range_nonlocal"], [32 * 4096, 95 * 4096])
            self.assertEqual(case["median_nonlocal"], 127 * 2048)
        for fault, message in (("prefix", "Extended prefix"), ("tail", "Byte mismatch.*95")):
            with self.subTest(fault=fault), self.assertRaisesRegex(RuntimeError, message):
                self.exercise(fault, stability=True)

    def test_larger_limit_restricted_to_original_stability(self):
        for name, profile in run.PROFILES.items():
            for stage, _ in run.STAGES + run.STABILITY:
                larger = name == "original" and stage == "stability"
                self.assertEqual(profile.limit_for(stage) > profile.limit, larger)
                self.assertLessEqual(profile.limit_for(stage), 248)
        original = run.PROFILES["original"]
        run.check_margin("stability", [{"peak_local": 179 * run.MIB}], original)
        with self.assertRaisesRegex(RuntimeError, "STOP"):
            run.check_margin("stability", [{"peak_local": 180 * run.MIB}], original)
        with patch.object(run, "preflight", return_value={"free_mib": 6143}), \
                patch.object(subprocess, "run") as child, self.assertRaisesRegex(RuntimeError, "6 GiB"):
            run.measure(MagicMock(), {}, "stability", "copy", False, run.PROFILES["original"])
        child.assert_not_called()

    def test_window_assessment_requires_flat_windows_and_equal_baselines(self):
        self.assertEqual(self.exercise()["local_result"]["status"], "short_only")
        report = self.exercise(stability=True)
        self.assertEqual(report["local_result"]["status"], "inconclusive")
        cases = report["runs"][-4:]
        for r in cases:
            r["device_local"] = 4096
        result = run.assess_local(cases)
        self.assertEqual(result["status"], "repeatable")
        self.assertEqual(result["paired_bytes"], [4096, 4096])
        with patch.dict(cases[1], range_local=[4096, 16384]):
            self.assertEqual(run.assess_local(cases)["status"], "inconclusive")
        with patch.dict(cases[2], median_local=24576, range_local=[24576, 24576]):
            self.assertEqual(run.assess_local(cases)["status"], "inconclusive")
        with self.assertRaisesRegex(RuntimeError, "Missing extended"):
            run.assess_local(cases[:2])

    def test_source_hashes_cover_profile_and_host_code(self):
        first = run.source_hashes(run.DEFAULT)
        self.assertEqual(first, run.source_hashes(run.DEFAULT))
        self.assertNotEqual(first["test_profile.h"], run.source_hashes(run.PROFILES["lite"])["test_profile.h"])
        self.assertIn("gpu/PlumeNvenc.inc", first)
        self.assertIn("gpu/tests/scale/experiment.cpp", first)
        for path, digest in first.items():
            self.assertNotIn(":", path)
            self.assertRegex(digest, r"^[a-f0-9]{64}$")

    def test_anonymous_export_rechecks_data(self):
        report = self.exercise(stability=True)
        report.update(alvr=run.base.ALVR, openvr=run.base.OPENVR, fixture=run.DEFAULT.describe(),
                      through="verify", complete=True)
        for data in report["runs"]:
            data["preflight"] = {"comment": "do-not-export"}
        rows = list(export_csv.rows(report, 1))
        self.assertEqual(len(rows), 13)
        self.assertTrue(all(len(row) == len(export_csv.HEADER) for row in rows))
        self.assertNotIn("do-not-export", str(rows))
        self.assertNotIn("pid", export_csv.HEADER)
        self.assertEqual(rows[-1][:7], [1, "balanced", "stability", 4, "copy", 96, 32])
        self.assertEqual(rows[-1][-1], "inconclusive")
        with patch.dict(report["fixture"], stability_limit_mib=1):
            with patch.dict(report["runs"][-1], peak_local=run.MIB), self.assertRaises(RuntimeError):
                list(export_csv.rows(report, 1))
        for where, key, value in [(report, "complete", False), (report["runs"][2], "mode", "copy"),
                                  (report["runs"][3], "median_local", 1), (report["runs"][-1], "capture_sha256", "x")]:
            with self.subTest(key=key), patch.dict(where, {key: value}), self.assertRaises(RuntimeError):
                list(export_csv.rows(report, 1))


if __name__ == "__main__":
    unittest.main()
