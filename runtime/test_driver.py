"""Run offline corruption tests against a temporary copy of a built package."""

import argparse
import json
from pathlib import Path
import shutil
import tempfile

from verify_driver import BIN, DRIVER, INVENTORY, sha256, verify


def reject(root, reason):
    try:
        verify(root)
    except ValueError as error:
        if reason in str(error):
            return
        raise
    raise AssertionError(f"Expected failure: {reason}")


def run_checks(root, scratch):
    report = verify(root)
    with tempfile.TemporaryDirectory(dir=scratch) as temporary:
        test = Path(temporary)
        for rel in [*report["files"], INVENTORY]:
            (test / rel).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(root / rel, test / rel)

        def update():
            (test / INVENTORY).write_text(json.dumps(report), encoding="utf-8")

        (test / "session.json").write_text("{}", encoding="utf-8")
        verify(test)
        crt = f"{BIN}/vcruntime140.dll"
        digest = report["files"].pop(crt)
        update()
        (test / crt).unlink()
        reject(test, "requires missing app-local runtime")
        shutil.copyfile(root / crt, test / crt)
        report["files"][crt] = digest
        update()

        driver = test / DRIVER
        original = driver.read_bytes()
        driver.write_bytes(original.replace(b"HmdDriverFactory", b"BadDriverFactory"))
        reject(test, "SHA-256 mismatch")
        report["files"][DRIVER] = sha256(driver)
        update()
        reject(test, "Missing HmdDriverFactory")
        driver.write_bytes(b"XX" + original[2:])
        report["files"][DRIVER] = sha256(driver)
        update()
        reject(test, "Expected an AMD64 PE32+ DLL")
        print("PASS: session coexistence, missing CRT, modified file, missing export and invalid PE")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--work-dir", type=Path, required=True)
    args = parser.parse_args()
    run_checks(args.root, args.work_dir)
