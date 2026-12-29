"""Reproduce square-eye SDR payload estimates without starting D3D11."""
from ctypes import c_float
import json
from math import ceil
from pathlib import Path

HOST = Path(__file__).resolve().parents[2]


def f32(value):
    return c_float(value).value


def dimension(pixels, center, ratio):
    # FFR.cpp rounds the edge first, then aligns each optimized eye to 32 pixels.
    edge = f32(pixels - f32(f32(center) * pixels))
    aligned = f32(1 - ceil(edge / (ratio * 2)) * (ratio * 2) / pixels)
    optimized = f32(f32(aligned + (1 - aligned) / ratio) * pixels)
    return ceil(optimized / 32) * 32


def main():
    data = json.loads((HOST / "profiles/session-v20.14.1.json").read_text(encoding="utf-8"))
    ffr = data["session_settings"]["video"]["foveated_encoding"]["content"]
    print("Square eyes, SDR 8-bit, FFR on / off. MiB per surface and logical read+write GiB/s.")
    for name, eye, hz, expected in (("Lite", 1536, 72, (1856, 800)),
                                    ("Balanced", 1856, 90, (2176, 960)),
                                    ("Quality", 2144, 90, (2560, 1120))):
        w = 2 * dimension(eye, ffr["center_size_x"], ffr["edge_ratio_x"])
        h = dimension(eye, ffr["center_size_y"], ffr["edge_ratio_y"])
        if (w, h) != expected:
            raise ValueError("The profile fixture or FFR model has changed")
        on, off = w * h * 4 / 2**20, eye * eye * 8 / 2**20
        print(f"{name:8} {w}x{h}   {on:.2f} / {off:.2f} MiB   "
              f"{on * 2 * hz / 1024:.2f} / {off * 2 * hz / 1024:.2f} GiB/s")


if __name__ == "__main__":
    main()
