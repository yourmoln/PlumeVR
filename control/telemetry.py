"""Connect the encoder and sender actually in use to the pull-based panel."""
from pathlib import Path

from overlay import once


def apply(root: Path, stock_transport: bool):
    native = root / "alvr/server_openvr"
    core = root / "alvr/server_core/src"
    win = native / "cpp/platform/win32"
    paths = [native / "src/lib.rs", core / "lib.rs", win / "PlumeNvenc.inc",
             win / "VideoEncoderNVENC.cpp"]
    provider, lib, encoder, source = [p.read_text(encoding="utf8") for p in paths]
    # Called only on encoder initialization, fallback or shutdown. This does
    # not poll the GPU or add a query, a fence or a log call per frame.
    provider += """
#[no_mangle]
pub extern "C" fn plume_nvenc_mode(mode: u32) {
    alvr_server_core::plume_set_input(mode);
}
"""
    lib += """
pub fn plume_set_input(mode: u32) {
    plume::NVENC.store(mode as u8, std::sync::atomic::Ordering::Relaxed);
}
"""
    encoder = 'extern "C" void plume_nvenc_mode(unsigned int mode);\n' + encoder
    encoder = once(encoder, "    m_NvNecoder->CreateEncoder(&p);",
                   """    m_NvNecoder->CreateEncoder(&p);
    plume_nvenc_mode(source ? 2u : 1u);""")
    encoder = encoder.replace("m_NvNecoder.reset();", "plume_nvenc_mode(0); m_NvNecoder.reset();")
    source = once(source, "void VideoEncoderNVENC::Shutdown() {",
                  "void VideoEncoderNVENC::Shutdown() {\n    plume_nvenc_mode(0);")
    changes = dict(zip(paths, (provider, lib, encoder, source)))
    if not stock_transport:
        transport = root / "alvr/sockets/src/plume_video.rs"
        connection = core / "connection.rs"
        changes[transport] = transport.read_text(encoding="utf8") + """
impl<H> VideoSender<H> {
    pub fn plume_group_limit(&self) -> u8 {
        self.udp.as_ref().map_or(0, |udp| udp.limit as u8)
    }
}
"""
        anchor = '                    warn!("Dropping video packet after send failure: {error}");\n                }'
        changes[connection] = once(connection.read_text(encoding="utf8"), anchor, anchor + """
                crate::plume::note_transport(video_sender.plume_group_limit());""")
    for path, text in changes.items():
        path.write_text(text, encoding="utf8", newline="\n")
