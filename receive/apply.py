"""Install the optional PlumeVR receiver in a temporary ALVR 20.14.1 tree."""

import argparse
from hashlib import sha256
from pathlib import Path
import re
import tempfile


HERE = Path(__file__).resolve().parent
SOCKETS = Path("alvr/sockets/src")
TARGET = SOCKETS / "stream_socket.rs"
MODULE = SOCKETS / "plume_receive.rs"
DECLARATION = '#[path = "plume_receive.rs"]\nmod plume_receive;'


def replace(source, old, new, count=1):
    if source.count(old) != count:
        raise ValueError(f"unexpected ALVR source near {old.splitlines()[0]!r}")
    return source.replace(old, new)


def bound_queues(source):
    # Each queue can hold at most the N buffers already owned by the
    # subscription. A fixed ring avoids the linked channel's periodic blocks.
    if source.count("mpsc::sync_channel(max_concurrent_buffers)") == 2:
        return source
    source = replace(source, "mpsc::Sender<Vec<u8>>", "mpsc::SyncSender<Vec<u8>>", 3)
    source = replace(source, "mpsc::Sender<ReconstructedPacket>",
                     "mpsc::SyncSender<ReconstructedPacket>")
    source = replace(source, "mpsc::channel();", "mpsc::sync_channel(max_concurrent_buffers);", 2)
    source = replace(source, ".send(self.buffer.take().unwrap())",
                     ".try_send(self.buffer.take().unwrap())")
    source = replace(source, "self.used_buffer_queue.send(packet.buffer)",
                     "self.used_buffer_queue.try_send(packet.buffer)")
    return replace(source, "used_buffer_sender.send(vec![])", "used_buffer_sender.try_send(vec![])")


def rewrite(source):
    if DECLARATION in source:
        if (source.count("plume_receive::Reader::new(") != 2 or
                "assembly: plume_receive::Assembly" not in source or
                "shard_recv_state" in source):
            raise ValueError("incomplete receiver overlay")
        return bound_queues(source)

    # Pin just the two sections removed from the 20.14.1 source. Leave
    # unrelated changes, the public API and the entire sender untouched.
    begin = source.index("    pub fn recv(&mut self) -> ConResult {")
    if sha256(source[begin:].encode()).hexdigest() != (
        "137be8ecf5be87097e33ce7a29f9e7ba17bfd16e0c815473221e1b189430a43b"
    ):
        raise ValueError("unexpected ALVR receiver body")
    source = source[:begin].rstrip() + "\n}\n"
    begin = source.index("struct RecvState {")
    end = source.index("struct StreamRecvComponents {", begin)
    if sha256(source[begin:end].encode()).hexdigest() != (
        "a0418bfcd88d0afcd7f402a564af7045c4d06e7aa72a25fbf114e51a3c18cb37"
    ):
        raise ValueError("unexpected ALVR reconstruction state")
    source = source[:begin] + DECLARATION + "\n\n" + source[end:]
    source = replace(source, "    collections::{HashMap, HashSet},", "    collections::HashMap,")
    source = replace(source, "anyhow::Result, debug, parking_lot::Mutex,",
                     "anyhow::Result, parking_lot::Mutex,")
    source = replace(source, """    in_progress_packets: HashMap<u32, InProgressPacket>,
    discarded_shards_sink: InProgressPacket,""", "    assembly: plume_receive::Assembly,")
    source = replace(source, """                in_progress_packets: HashMap::new(),
                discarded_shards_sink: InProgressPacket {
                    buffer: vec![],
                    buffer_length: 0,
                    received_shard_indices: HashSet::new(),
                },""", "                assembly: plume_receive::Assembly::default(),")
    source = replace(source, "    shard_recv_state: Option<RecvState>,",
                     "    reader: plume_receive::Reader,")
    source = replace(source, "            shard_recv_state: None,", "            reader,", 2)
    anchor = "        let (send_socket, receive_socket): (Box<dyn SocketWriter>, Box<dyn SocketReader>) =\n"
    for arm, variant in [("self", "StreamSocketBuilder::Udp(_)"), ("protocol", "SocketProtocol::Udp")]:
        before = anchor + f"            match {arm} {{"
        source = replace(source, before, (
            f"        let datagram = matches!(&{arm}, {variant});\n"
            "        let reader = plume_receive::Reader::new(datagram, max_packet_size)?;\n"
            + before
        ))
    return bound_queues(source)


def install(path, data):
    if path.exists() and path.read_bytes() == data:
        return
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as file:
        temporary = Path(file.name)
        file.write(data)
    try:
        temporary.replace(path)
    finally:
        temporary.unlink(missing_ok=True)


def apply(root: Path) -> None:
    root = root.resolve(strict=True)
    for name in ("ALVR", "ALVRbuild", "lab"):
        if root.is_relative_to((HERE.parents[1] / name).resolve()):
            raise ValueError("expected a temporary copy, not a reference tree")
    if not re.search(r'(?m)^version\s*=\s*"20\.14\.1"\s*$',
                     (root / "Cargo.toml").read_text(encoding="utf-8")):
        raise ValueError("expected ALVR v20.14.1")
    target, module = root / TARGET, root / MODULE
    if target.resolve(strict=True) != target or module.resolve() != module:
        raise ValueError("linked receiver target")
    original = target.read_bytes()
    result = rewrite(original.replace(b"\r\n", b"\n").decode("utf-8")).encode()
    if b"\r\n" in original:
        result = result.replace(b"\n", b"\r\n")
    if module.exists() and not module.read_bytes().startswith(b"//! PlumeVR client receive path"):
        raise ValueError(f"unrelated module at {MODULE}")
    install(module, (HERE / MODULE.name).read_bytes())
    install(target, result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="disposable ALVR v20.14.1 source copy")
    args = parser.parse_args()
    try:
        apply(args.root)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print("PlumeVR receive optimization applied (ALVR 20.14.1)")
