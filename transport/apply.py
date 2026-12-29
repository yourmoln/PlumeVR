"""Apply PlumeVR's video transport to a disposable ALVR v20.14.1 build tree."""

import argparse
from pathlib import Path
import re
import tempfile


HERE = Path(__file__).resolve().parent
SOCKETS = Path("alvr/sockets/src")
CONNECTION = Path("alvr/server_core/src/connection.rs")
MODULE = SOCKETS / "plume_video.rs"
STOCK_INIT = "    let mut video_sender = stream_socket.request_stream(VIDEO);"
PREVIOUS_INIT = """    let mut video_sender = stream_socket
        .request_stream::<VideoPacketHeader>(VIDEO)
        .into_video_sender();"""

EDITS = (
    (
        SOCKETS / "backend/mod.rs",
        "pub trait SocketWriter: Send {\n",
        """pub trait SocketWriter: Send {
    fn udp_socket(&self) -> Option<&std::net::UdpSocket> {
        None
    }

""",
    ),
    (
        SOCKETS / "backend/udp.rs",
        "impl SocketWriter for UdpSocket {\n",
        """impl SocketWriter for UdpSocket {
    fn udp_socket(&self) -> Option<&UdpSocket> {
        Some(self)
    }

""",
    ),
    (
        SOCKETS / "stream_socket.rs",
        "use crate::backend::{tcp, udp, SocketReader, SocketWriter};",
        """#[path = "plume_video.rs"]
mod plume_video;
pub use plume_video::VideoSender;

use crate::backend::{tcp, udp, SocketReader, SocketWriter};""",
    ),
    (
        CONNECTION,
        STOCK_INIT,
        """    let mut video_sender = stream_socket
        .request_stream::<VideoPacketHeader>(VIDEO)
        .into_video_sender_with_fallback(FILESYSTEM_LAYOUT.get().is_some_and(|layout| {
            layout
                .openvr_driver_root_dir
                .join("plume-plain-udp.flag")
                .try_exists()
                .unwrap_or(true)
        }));""",
    ),
    (
        CONNECTION,
        """                let mut buffer = video_sender.get_buffer(&header).unwrap();
                // todo: make encoder write to socket buffers directly to avoid copy
                buffer
                    .get_range_mut(0, payload.len())
                    .copy_from_slice(&payload);
                video_sender.send(buffer).ok();""",
        """                if let Err(error) = video_sender.send_video(&header, &payload) {
                    warn!("Dropping video packet after send failure: {error}");
                }""",
    ),
)


def apply(root: Path) -> None:
    root = root.resolve(strict=True)
    for name in ("ALVR", "ALVRbuild", "lab"):
        if root.is_relative_to((HERE.parents[1] / name).resolve()):
            raise ValueError("expected a temporary copy, not a reference tree")
    manifest = (root / "Cargo.toml").read_text(encoding="utf-8")
    if not re.search(r'(?m)^version\s*=\s*"20\.14\.1"\s*$', manifest):
        raise ValueError("expected the ALVR v20.14.1 workspace")

    # Validate every anchor before writing. Preserve local line endings and
    # unrelated overlays. Replace files rather than mutating hard-linked inputs.
    planned = {}
    for relative, old, new in EDITS:
        target = root / relative
        if target.resolve(strict=True) != target:
            raise ValueError(f"linked overlay target: {relative}")
        data = planned.get(target)
        if data is None:
            data = target.read_bytes()
        line_end = b"\r\n" if b"\r\n" in data else b"\n"
        before = old.encode().replace(b"\n", line_end)
        after = new.encode().replace(b"\n", line_end)
        if old == STOCK_INIT and before not in data:
            before = PREVIOUS_INIT.encode().replace(b"\n", line_end)
        if data.count(after) == 1:
            continue
        if data.count(before) != 1 or after in data:
            raise ValueError(f"unexpected ALVR source in {relative}: {old.splitlines()[0]}")
        planned[target] = data.replace(before, after, 1)

    module = root / MODULE
    if module.resolve() != module:
        raise ValueError("linked video module")
    source = (HERE / MODULE.name).read_bytes()
    if module.exists():
        previous = module.read_bytes()
        if previous != source and not previous.startswith(b"//! PlumeVR video egress"):
            raise ValueError(f"refusing to replace unrelated {MODULE}")
        if previous != source:
            planned[module] = source
    else:
        planned[module] = source
    for target, data in planned.items():
        with tempfile.NamedTemporaryFile(dir=target.parent, delete=False) as out:
            temporary = Path(out.name)
            out.write(data)
        try:
            temporary.replace(target)
        finally:
            temporary.unlink(missing_ok=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="temporary ALVR v20.14.1 source copy")
    args = parser.parse_args()
    try:
        apply(args.root)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print("PlumeVR video transport applied (ALVR 20.14.1)")
