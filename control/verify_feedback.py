"""Check rate control against both original and modified ALVR code on Windows."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE.parent / "boot"))
from verify_persistence import copy_inputs, packages
from overlay import apply

# Test-only accessors. Force an update to exercise decisions without wall-clock
# differences between the two instances of the upstream bitrate controller.
ACCESS = """
impl BitrateManager {
    pub(super) fn decision(&mut self, config: &BitrateConfig) -> (u32, u32, u32, Duration, u32, usize) {
        self.update_needed = true;
        let (p, _) = self.get_encoder_params(config).unwrap();
        (p.bitrate_bps.to_bits(), p.framerate.to_bits(), self.packet_bytes_average.get_average().to_bits(),
         self.network_latency_average.get_average(), self.dynamic_decoder_max_bytes_per_frame.to_bits(),
         self.decoder_latency_overstep_count)
    }
    pub(super) fn pending(&self) -> (usize, usize) {
        (self.packet_bytes_history.len(), self.packet_bytes_history.capacity())
    }
}
"""


def run(source, work):
    if work.is_relative_to(source):
        raise ValueError("Choose a build directory outside the upstream checkout")
    work.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="feedback-", dir=work) as name:
        tree = Path(name)
        copy_inputs(source, tree)
        bitrate = tree / "alvr/server_core/src/bitrate.rs"
        original = bitrate.read_text(encoding="utf8")
        apply(tree)
        bitrate.with_name("plume_reference.rs").write_text(original + ACCESS, encoding="utf8")
        shutil.copyfile(HERE / "test_feedback.rs", bitrate.with_name("test_feedback.rs"))
        with bitrate.open("a", encoding="utf8") as out:
            out.write(ACCESS + '\n#[path="plume_reference.rs"] mod original;\n'
                      '#[path="test_feedback.rs"] mod plume_feedback;\n')
        env = dict(os.environ, CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(work / "target"),
                   TMP=name, TEMP=name, CARGO_PROFILE_TEST_DEBUG="0", CARGO_PROFILE_DEV_DEBUG="0")
        env.pop("ALVR_ROOT_DIR", None)
        subprocess.run(["cargo", "metadata", "--offline", "--format-version", "1",
                        "--filter-platform", "x86_64-pc-windows-msvc"], stdout=subprocess.DEVNULL,
                       cwd=tree, env=env, check=True)
        if not packages(tree / "Cargo.lock") <= packages(source / "Cargo.lock"):
            raise ValueError("Unexpected dependency outside pinned lockfile")
        subprocess.run(["cargo", "test", "--offline", "--locked", "--lib", "-j", "2",
                        "-p", "alvr_server_core", "--", "plume_feedback", "--test-threads=1",
                        "--nocapture"], cwd=tree, env=env, check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--work-dir", type=Path, required=True)
    args = parser.parse_args()
    run(args.source.resolve(strict=True), args.work_dir.resolve())
