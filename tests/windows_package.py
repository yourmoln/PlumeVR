"""Exercise a trusted local PlumeVR ZIP in a fresh Windows directory.

No registration, SteamVR launch, restart, network pairing or hardware required.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]


def check(ok, detail):
    if not ok:
        raise ValueError(detail)


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def run(archive, work):
    work.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(prefix="风羽 テスト ", dir=work) as tmp:
        dest = Path(tmp)
        with zipfile.ZipFile(archive) as z:
            names = set(z.namelist())
            check(len(names) == len(z.namelist()) and all(
                name.startswith("PlumeVR/") and ".." not in name and ":" not in name
                and "\\" not in name for name in names), "Unexpected archive paths")
            z.extractall(dest)
        root = dest / "PlumeVR"
        sums = (root / "SHA256SUMS.txt").read_text(encoding="utf-8")
        expected = {"PlumeVR/SHA256SUMS.txt"}
        for line in sums.splitlines():
            digest, name = line.split("  ", 1)
            check("PlumeVR/" + name in names, "Missing archive entry")
            check(hashlib.sha256((root / name).read_bytes()).hexdigest() == digest, name)
            expected.add("PlumeVR/" + name)
        check(names == expected, "Unexpected ZIP entry")
        check(not any(p.suffix in {".json", ".log", ".bak", ".pdb", ".apk"}
                      for p in root.rglob("*") if p.name != "runtime-manifest.json"),
              "Package contains unexpected data")

        def cli(*args, reject=False):
            proc = subprocess.run([root / "plume.exe", *args], cwd=dest, capture_output=True, timeout=30)
            check((proc.returncode == 0) != reject,
                  f"Unexpected status {proc.returncode} for {args}: {proc.stderr!r}")
            return proc.stdout

        cli("verify")
        initial = json.loads(cli())
        check(initial["installed"] and not initial["registered"] and not initial["online"]
              and not initial["devices"], "Unexpected installation status")
        cli("check-ui")
        check(not (root / "session.json").exists(), "Read-only actions created a session")
        check(not (root / "plume-ui.json").exists(), "Read-only actions changed preferences")
        for lang in ["ja", "zh", "en", "auto"]:
            cli("language", lang)
            check(read(root / "plume-ui.json") == {"language": lang}, "Locale not saved")
        cli("language", "invalid", reject=True)
        check(read(root / "plume-ui.json")["language"] == "auto", "Invalid locale persisted")
        cli("profile", "lite", "--width", "961", reject=True)
        cli("record", "0", reject=True)
        cli("record", "91", reject=True)
        cli("record", "1", reject=True)
        cli("profile", "original", "--codec", "hevc", reject=True)
        check(not (root / "session.json").exists(), "Invalid options changed session")
        print("PASS: clean archive, read-only status, hidden Win32 panel, language, invalid inputs")

        if not initial["running"]:
            for cmd, flag, enabled, disabled in [
                ("udp", "plain_udp", "plain", "auto"),
                ("nvenc", "direct_nvenc", "direct", "standard"),
            ]:
                check(initial[flag] is False, "Unexpected non-default data path")
                check(json.loads(cli(cmd, enabled))[flag] is True, "Option not enabled")
                check(json.loads(cli(cmd, disabled))[flag] is False, "Option not disabled")
            check(not (root / "session.json").exists(), "Data path options changed video settings")
            print("PASS: UDP and encoder flags leave session settings untouched")
            original = read(ROOT / "profiles/session-v20.14.1.json")
            base = original["session_settings"]["video"]
            for choice in ["lite", "balanced", "quality"]:
                state = json.loads(cli("profile", choice))
                check(state["video"]["choice"].lower() == choice, "Wrong profile")
                check(read(root / "plume-original-video.json") == base, "Wrong baseline")
            edited = json.loads(cli("profile", "quality", "--hz", "80", "--codec", "h264",
                                    "--width", "1984", "--mbps", "75"))
            video = edited["video"]
            check([video[k] for k in ("choice", "hz", "codec", "width", "mbps")]
                  == ["Custom", 80, "H.264", 1984, 75], "Wrong custom settings")
            check(json.loads(cli("status"))["video"] == video, "Profile changed on reload")
            before = read(root / "session.json")
            cli("profile", "original")
            check(read(root / "session.plume-backup.json") == before, "Missing backup")
            check(read(root / "session.json") == original, "Original session was not fully restored")
            print("PASS: three profiles, custom overrides, backup, complete session round trip")
        else:
            print("SKIP: SteamVR active, omitting offline profile writes")

        extra = root / "bin/win64/unexpected.dll"
        extra.write_bytes(b"test")
        cli("verify", reject=True)
        extra.unlink()
        item = root / "resources/ALVR-Icon.svg"
        data = item.read_bytes()
        item.write_bytes(data + b" ")
        cli("verify", reject=True)
        item.write_bytes(data)
        cli("verify")
        inventory = root / "runtime-manifest.json"
        inventory.write_bytes(inventory.read_bytes() + b" ")
        cli("verify", reject=True)
        print("PASS: foreign DLL, damaged resource and replaced runtime manifest rejected")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("zip", type=Path)
    parser.add_argument("--work-dir", type=Path, required=True)
    args = parser.parse_args()
    run(args.zip.resolve(strict=True), args.work_dir.resolve())
