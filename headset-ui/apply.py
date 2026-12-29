"""Install PlumeVR's multilingual Quest lobby in an unpacked ALVR v20.14.1 tree."""

import argparse
from pathlib import Path
import re
import tempfile


HERE = Path(__file__).resolve().parent
XR = Path("alvr/client_openxr/src")
CORE = Path("alvr/client_core/src/connection.rs")
GRAPHICS = Path("alvr/graphics/src/lobby.rs")
MODULES = ("plume_hud.rs", "plume_android.rs")

# The client core and its C API keep their original string events. Drain a
# batch before deciding whether the lobby will be displayed. In particular a
# disconnect message can arrive before StreamingStopped.
EDITS = {
    XR / "lib.rs": [
        ("mod passthrough;\nmod stream;", """mod passthrough;
#[cfg(target_os = "android")]
mod plume_android;
mod plume_hud;
mod stream;"""),
        ("let mut last_lobby_message = String::new();",
         "let mut hud = plume_hud::Hud::default();"),
        ("            &last_lobby_message,\n        );",
         '            "",\n        );'),
        ("                            core_context.resume();",
         """                            hud.ready();
                            core_context.resume();"""),
        ("""                    ClientCoreEvent::UpdateHudMessage(message) => {
                        last_lobby_message.clone_from(&message);
                        lobby.update_hud_message(&message);
                    }""",
         """                    ClientCoreEvent::UpdateHudMessage(message) => hud.queue(message),"""),
        ("                    ClientCoreEvent::StreamingStopped => {",
         """                    ClientCoreEvent::StreamingStopped => {
                        hud.stopped();"""),
        ("            let frame_state = match xr_frame_waiter.wait() {",
         """            if let Some(notice) = hud.take(stream_context.is_some()) {
                lobby.update_hud_message(notice);
            }

            let frame_state = match xr_frame_waiter.wait() {"""),
    ],
    XR / "lobby.rs": [
        ("""    pub fn update_hud_message(&self, message: &str) {
        self.renderer.update_hud_message(message);
    }""",
         """    pub fn update_hud_message(&self, notice: crate::plume_hud::Notice<'_>) {
        #[cfg(target_os = "android")]
        {
            if let Some(rgba) = crate::plume_android::rasterize(&alvr_system_info::vm(), &notice) {
                if self.renderer.upload_hud_rgba(&rgba) {
                    return;
                }
            }
            alvr_common::warn!("PlumeVR lobby using the built-in English font");
        }
        self.renderer.update_hud_message(&notice.fallback());
    }"""),
    ],
    GRAPHICS: [
        ("        this.update_hud_message(initial_hud_message);",
         """        if !initial_hud_message.is_empty() {
            this.update_hud_message(initial_hud_message);
        }"""),
        ("""        self.context.queue.write_texture(
            TexelCopyTextureInfo {
                texture: &self.hud_texture,""",
         """        self.upload_hud_rgba(&buffer);
    }

    /// Upload a tightly packed, straight-alpha RGBA8 lobby image.
    pub fn upload_hud_rgba(&self, buffer: &[u8]) -> bool {
        if buffer.len() != HUD_TEXTURE_SIDE * HUD_TEXTURE_SIDE * 4 {
            return false;
        }
        self.context.queue.write_texture(
            TexelCopyTextureInfo {
                texture: &self.hud_texture,"""),
        ("            &buffer,\n            TexelCopyBufferLayout {",
         "            buffer,\n            TexelCopyBufferLayout {"),
        ("""                height: HUD_TEXTURE_SIDE as u32,
                depth_or_array_layers: 1,
            },
        );
    }""",
         """                height: HUD_TEXTURE_SIDE as u32,
                depth_or_array_layers: 1,
            },
        );
        true
    }"""),
    ],
}


def rewrite(path, original):
    text = original.decode("utf-8").replace("\r\n", "\n")
    edits = EDITS[path]
    applied = [text.count(new) for _, new in edits]
    if all(count == 1 for count in applied):
        return original
    if any(applied):
        raise ValueError(f"incomplete PlumeVR lobby changes in {path}")
    for before, after in edits:
        if text.count(before) != 1:
            raise ValueError(f"unexpected source in {path} near {before.splitlines()[0].strip()!r}")
        text = text.replace(before, after)
    if b"\r\n" in original:
        text = text.replace("\n", "\r\n")
    return text.encode("utf-8")


def install(path, data):
    if path.is_file() and path.read_bytes() == data:
        return
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as file:
        temp = Path(file.name)
        file.write(data)
    try:
        # Replace the directory entry, never edit a shared hard link in place.
        temp.replace(path)
    finally:
        temp.unlink(missing_ok=True)


def apply(root: Path) -> None:
    root = root.resolve(strict=True)
    if (root / ".git").exists() or any(
        root.is_relative_to((HERE.parents[1] / name).resolve())
        for name in ("ALVR", "ALVRbuild", "lab")
    ):
        raise ValueError("expected a disposable source copy, not a checkout or reference tree")
    manifest = (root / "Cargo.toml").read_text(encoding="utf-8")
    if not re.search(r'(?m)^version\s*=\s*"20\.14\.1"\s*$', manifest):
        raise ValueError("expected ALVR v20.14.1")
    core = (root / CORE).read_text(encoding="utf-8")
    if not all(marker in core for marker in (
        r"\nhostname: {}\nIP: {}\n\n{message}",
        "Searching for streamer...",
        "ClientCoreEvent::UpdateHudMessage(message)",
    )):
        raise ValueError("unrecognized client core HUD messages")
    if "const HUD_TEXTURE_SIDE: usize = 1024;" not in (root / GRAPHICS).read_text(encoding="utf-8"):
        raise ValueError("unexpected ALVR lobby texture size")
    # Check every target and every replacement before writing any files.
    changes = {}
    for relative in (*EDITS, *(XR / name for name in MODULES)):
        path = root / relative
        if path.is_symlink() or path.resolve() != path:
            raise ValueError(f"linked lobby target at {relative}")
        if relative in EDITS:
            changes[path] = rewrite(relative, path.read_bytes())
        else:
            data = (HERE / path.name).read_bytes()
            if path.exists() and path.read_bytes().splitlines()[:1] != data.splitlines()[:1]:
                raise ValueError(f"unrelated module at {relative}")
            changes[path] = data
    for path, data in changes.items():
        install(path, data)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="disposable ALVR v20.14.1 source copy")
    args = parser.parse_args()
    try:
        apply(args.root)
    except (OSError, ValueError) as exc:
        parser.error(str(exc))
    print("PlumeVR multilingual Quest lobby applied (ALVR 20.14.1)")
