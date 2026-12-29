"""Offline checks using a read-only ALVR v20.14.1 source and temporary files."""

import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

import apply as overlay


HERE = Path(__file__).resolve().parent
XR = overlay.XR
CORE = overlay.CORE
GRAPHICS = overlay.GRAPHICS
FILES = [Path("Cargo.toml"), Path("Cargo.lock"), CORE, *overlay.EDITS]
STATES = {
    "INITIAL_MESSAGE": "Searching",
    "NETWORK_UNREACHABLE_MESSAGE": "Network",
    "SUCCESS_CONNECT_MESSAGE": "Connected",
    "LOCAL_TRY_MESSAGE": "Local",
    "STREAM_STARTING_MESSAGE": "Starting",
    "SERVER_RESTART_MESSAGE": "Restarting",
    "SERVER_DISCONNECTED_MESSAGE": "Disconnected",
    "CONNECTION_TIMEOUT_MESSAGE": "Timeout",
    '"Unexpected packet"': "Unexpected",
    "&message": "Error",
}


def snapshot(root):
    return {f.relative_to(root): f.read_bytes() for f in root.rglob("*") if f.is_file()}


class LobbyTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name, "tree")
        for name in FILES:
            (self.root / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(args.source / name, self.root / name)

    def test_overlay_twice(self):
        before = snapshot(self.root)
        overlay.apply(self.root)
        first = snapshot(self.root)
        overlay.apply(self.root)
        self.assertEqual(first, snapshot(self.root))
        changed = {name for name in first if first[name] != before.get(name)}
        self.assertEqual(changed, {*overlay.EDITS, *(XR / name for name in overlay.MODULES)})
        lib = (self.root / XR / "lib.rs").read_text(encoding="utf-8")
        self.assertEqual(lib.count("lobby.update_hud_message("), 1)
        self.assertLess(lib.index("core_context.poll_event()"), lib.index("hud.take(stream_context.is_some())"))
        self.assertLess(lib.index("lobby.update_hud_message("), lib.index("xr_frame_waiter.wait()"))

    def test_crlf_and_branded_source(self):
        core = self.root / CORE
        s = core.read_text(encoding="utf-8").replace(r"ALVR v{}\nhostname:", r"PlumeVR (ALVR v{})\nhostname:")
        core.write_bytes(s.encode("utf-8"))
        for name in overlay.EDITS:
            f = self.root / name
            f.write_bytes(f.read_text(encoding="utf-8").replace("\n", "\r\n").encode("utf-8"))
        overlay.apply(self.root)
        for name in overlay.EDITS:
            self.assertNotIn(b"\n", (self.root / name).read_bytes().replace(b"\r\n", b""))
        self.assertEqual(core.read_bytes(), s.encode("utf-8"))

    def test_preflight_never_partially_edits_unknown_inputs(self):
        for name, content in [
            (Path(".git"), b"checkout marker"),
            (Path("Cargo.toml"), b'version = "20.14.2"'),
            (CORE, b"unknown message format"),
            (GRAPHICS, b"const HUD_TEXTURE_SIDE: usize = 1024;\n"),
            (XR / "plume_android.rs", b"unrelated file"),
        ]:
            with self.subTest(file=name):
                f = self.root / name
                saved = f.read_bytes() if f.exists() else None
                f.write_bytes(content)
                before = snapshot(self.root)
                with self.assertRaises(ValueError):
                    overlay.apply(self.root)
                self.assertEqual(snapshot(self.root), before)
                if saved is None:
                    f.unlink()
                else:
                    f.write_bytes(saved)

    def test_uses_private_copy_for_hard_links(self):
        file = self.root / GRAPHICS
        original = file.read_bytes()
        other = self.root.parent / "reference.rs"
        os.link(file, other)
        overlay.apply(self.root)
        self.assertNotEqual(file.read_bytes(), original)
        self.assertEqual(other.read_bytes(), original)

    def test_rust_and_every_upstream_notice(self):
        # Generate one extra test from the actual upstream constant values,
        # including the five disconnect sites and both restart sites.
        core = (self.root / CORE).read_text(encoding="utf-8")
        events = re.findall(r"set_hud_message\(&event_queue, ([^\n]+)\);", core)
        self.assertEqual(set(events), set(STATES))
        self.assertEqual(len(events), 16)
        test = (HERE / "tests.rs").read_text(encoding="utf-8")
        test += "\n#[test] fn upstream_messages() {\n"
        for token, state in STATES.items():
            if token == "&message":
                value = re.search(r'let message = format!\(("(?:[^"\\]|\\.)*")\);', core)[1]
                text = json.loads(value).replace("{e}", "example")
            elif token.startswith('"'):
                text = json.loads(token)
            else:
                value = re.search(rf"(?ms)^const {token}: &str = (.*?);", core)[1]
                text = "".join(json.loads(s) for s in re.findall(r'"(?:[^"\\]|\\.)*"', value))
            test += f"assert_eq!(Notice::parse(&event({json.dumps(text)})).status, Status::{state});\n"
        test += "}\n"
        overlay.apply(self.root)
        folder = self.root / XR
        (folder / "tests.rs").write_text(test, encoding="utf-8")
        executable = folder / ("hud-tests.exe" if os.name == "nt" else "hud-tests")
        subprocess.run(["rustc", "--edition", "2021", "--test", "-Dwarnings", "tests.rs",
                        "-o", executable], cwd=folder, check=True)
        subprocess.run([executable], cwd=folder, check=True)

    def test_android_sdk_signatures(self):
        if not args.android_jar:
            self.skipTest("pass --android-jar to check JNI signatures against the SDK")
        source = (HERE / "plume_android.rs").read_text(encoding="utf-8")
        classes = ["android.graphics.Bitmap", "android.graphics.Bitmap$Config",
                   "android.graphics.Paint", "android.graphics.Canvas", "java.util.Locale",
                   "android.content.res.Resources", "android.content.res.Configuration",
                   "android.os.LocaleList"]
        sdk = subprocess.check_output(["javap", "-classpath", args.android_jar, "-s", *classes],
                                      text=True, encoding="utf-8")
        methods = re.findall(r'"([\w/]+)",\s*"(\([^"]*)"', source)
        self.assertGreaterEqual(len(methods), 18)
        for name, signature in methods:
            method = name.rsplit("/", 1)[-1]
            self.assertRegex(sdk, rf"\b{method}\([^\n]*\);\s+descriptor: {re.escape(signature)}\s")
        for field in ("ARGB_8888", "SIMPLIFIED_CHINESE", "JAPANESE", "ENGLISH"):
            self.assertIn(f" {field};", sdk)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, help="read-only, unpatched ALVR v20.14.1 tree")
    parser.add_argument("--android-jar", type=Path, help="optional SDK platform android.jar")
    args = parser.parse_args()
    unittest.main(argv=sys.argv[:1], verbosity=2)
