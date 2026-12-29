"""Produce deterministic stereo Annex B access units and check the client's output."""

from fractions import Fraction
from hashlib import sha256
from pathlib import Path
import re

import av


WIDTH, HEIGHT = 640, 192
COUNT, REJECT = 13, 6
IDRS = (0, REJECT + 1)


def require(condition: bool, message: str) -> None:
    if not condition:
        raise RuntimeError(message)


def image(index: int) -> av.VideoFrame:
    # Two moving, visibly different test patterns, with no captured imagery.
    frame = av.VideoFrame(WIDTH, HEIGHT, "yuv420p")
    for component, plane in enumerate(frame.planes):
        data = bytearray(plane.buffer_size)
        half = plane.width // 2
        for y in range(plane.height):
            start = y * plane.line_size
            if component:
                data[start:start + plane.width] = bytes([98]) * half + bytes([158]) * half
            else:
                row = bytes(
                    (x * 3 + y * 5 + index * 7 + ((x + index * 9) // 16 ^ y // 16) * 11) % 80
                    for x in range(half)
                )
                data[start:start + half] = row.translate(LIGHT)
                data[start + half:start + plane.width] = row.translate(BRIGHT)
        plane.update(data)
    frame.pts = index
    return frame


LIGHT = bytes(min(255, x + 20) for x in range(256))
BRIGHT = bytes(min(255, x + 145) for x in range(256))


def split_nals(data: bytes, codec: str) -> list[tuple[int, bytes]]:
    marks = list(re.finditer(b"\x00\x00(?:\x00)?\x01", data))
    require(bool(marks) and marks[0].start() == 0, "missing Annex B start code")
    units = []
    for i, mark in enumerate(marks):
        header = data[mark.end()]
        kind = header & 31 if codec == "h264" else (header >> 1) & 63
        end = marks[i + 1].start() if i + 1 < len(marks) else len(data)
        units.append((kind, data[mark.start():end]))
    return units


def decoder(codec: str):
    ctx = av.CodecContext.create(codec, "r")
    ctx.thread_count = 1
    ctx.options = {"err_detect": "explode"}
    return ctx


def decoded_hash(ctx, data: bytes) -> str:
    frames = ctx.decode(av.Packet(data))
    require(len(frames) == 1, "expected one decoded picture per access unit")
    frame = frames[0]
    require((frame.width, frame.height) == (WIDTH, HEIGHT) and not frame.is_corrupt,
            "bad dimensions or corrupted picture")
    require(frame.color_range == 2, "expected full-range video")
    digest = sha256()
    for plane in frame.planes:
        view = memoryview(plane)
        for y in range(plane.height):
            start = y * plane.line_size
            digest.update(view[start:start + plane.width])
    return digest.hexdigest()


class Video:
    def __init__(self, codec: str):
        require(codec in ("h264", "hevc"), "unsupported codec")
        self.codec = codec
        h264 = codec == "h264"
        config_types = (7, 8) if h264 else (32, 33, 34)
        idr_types = {5} if h264 else {19, 20}
        ctx = av.CodecContext.create("libx264" if h264 else "libx265", "w")
        ctx.width, ctx.height = WIDTH, HEIGHT
        ctx.pix_fmt = "yuv420p"
        ctx.color_range = 2
        ctx.time_base = Fraction(1, 90)
        ctx.framerate = Fraction(90, 1)
        ctx.thread_count = 1
        params = f"bframes=0:scenecut=0:keyint={REJECT + 1}:repeat-headers=1:annexb=1"
        options = {"preset": "veryfast", "tune": "zerolatency", "crf": "22"}
        if h264:
            options["x264-params"] = params + ":threads=1:fullrange=on"
        else:
            options["x265-params"] = (params + ":open-gop=0:frame-threads=1:wpp=0:pools=none"
                                      ":log-level=error:range=full")
        ctx.options = options
        self.config = b""
        self.frames = []
        self.pictures = []
        reference = decoder(codec)
        for index in range(COUNT):
            packets = ctx.encode(image(index))
            require(len(packets) == 1, "unexpected encoder buffering")
            raw = bytes(packets[0])
            units = split_nals(raw, codec)
            config = b"".join(data for kind, data in units if kind in config_types)
            payload = b"".join(data for kind, data in units if kind not in config_types)
            kinds = {kind for kind, _ in units}
            if index in IDRS:
                require(idr_types & kinds and tuple(k for k, _ in units[:len(config_types)])
                        == config_types, "expected parameter sets followed by an IDR")
                if index == 0:
                    self.config = config
                require(config == self.config, "unexpected SPS/PPS change")
            else:
                require(1 in kinds and not idr_types & kinds and not config, "expected non-IDR")
            self.frames.append(payload)
            self.pictures.append(decoded_hash(reference, raw))
        require(not ctx.encode(None) and not reference.decode(None), "unexpected delayed picture")
        require(len(set(self.pictures)) == COUNT, "test pattern is static")
        require(all(len(self.frames[i]) > 1404 for i in IDRS), "IDRs must span multiple shards")

    def write_input(self, directory: Path) -> None:
        (directory / "config").write_bytes(self.config)
        for i, data in enumerate(self.frames):
            (directory / f"frame-{i}").write_bytes(data)


class Receiver:
    def __init__(self, video: Video):
        self.video = video
        self.decoder = decoder(video.codec)
        self.config = None
        self.configs = 0
        self.received = 0
        self.decoded = 0
        self.digest = sha256()

    def verify(self, directory: Path, name: str) -> None:
        if name == f"config-{self.configs}":
            require(self.configs < 3, "extra decoder configuration")
            data = (directory / name).read_bytes()
            require(data == self.video.config, "configuration changed in transit")
            if self.configs == 0:
                self.config = data
            self.configs += 1
            return
        index = self.received
        require(name == f"frame-{index}" and index < COUNT, "unexpected output or frame order")
        expected_configs = 2 if index <= REJECT else 3
        require(self.configs >= expected_configs, "missing decoder configuration")
        data = (directory / name).read_bytes()
        require(data == self.video.frames[index], f"frame {index} changed in transit")
        self.received += 1
        if index == REJECT:
            return
        # Like the headset, ignore repeated DecoderConfig while connected.
        picture = decoded_hash(self.decoder, self.config + data if index == 0 else data)
        require(picture == self.video.pictures[index], f"decoded picture mismatch at {index}")
        self.digest.update(bytes.fromhex(picture))
        self.decoded += 1

    def finish(self) -> dict:
        require((self.configs, self.received, self.decoded) == (3, COUNT, COUNT - 1),
                "incomplete stream")
        require(not self.decoder.decode(None), "unexpected delayed frame")
        return {
            "codec": self.video.codec, "per_eye": [WIDTH // 2, HEIGHT], "negotiated_hz": 90,
            "bootstrap_idr": True,
            "config_events": self.configs, "access_units": self.received,
            "payload_bytes": sum(map(len, self.video.frames)),
            "idr_indices": list(IDRS), "rejected_index": REJECT,
            "matched_pictures": self.decoded, "yuv_digest": self.digest.hexdigest(),
        }
