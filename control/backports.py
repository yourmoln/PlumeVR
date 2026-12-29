"""Small Windows compatibility fixes aligned with upstream. See UPSTREAM.md."""
from pathlib import Path
from overlay import once


def apply(root: Path):
    win = root / "alvr/server_openvr/cpp/platform/win32"
    cpp = win / "OvrDirectModeComponent.cpp"
    header = win / "OvrDirectModeComponent.h"
    amd = win / "VideoEncoderAMF.cpp"
    audio = root / "alvr/audio/src/lib.rs"
    tracked = root / "alvr/server_openvr/cpp/alvr_server/TrackedDevice.cpp"
    settings = root / "alvr/server_openvr/cpp/alvr_server/Settings.cpp"
    files = [cpp, header, amd, audio, tracked, settings]
    direct, h, amf, sound, device, config = [p.read_text(encoding="utf8") for p in files]
    # Rust passes UTF-8. MSVC's narrow stream constructor uses the system code
    # page and can fail for a Windows username or installation path in another language.
    config = once(config, "std::ifstream(g_sessionPath)",
                  "std::ifstream(std::filesystem::u8path(g_sessionPath))")
    # #3315. Keep the index with its owning texture set, not in a second map.
    # A runtime may pass a null output pointer. Advance the internal index anyway.
    h = once(h, "        HANDLE sharedHandles[3];",
             "        HANDLE sharedHandles[3];\n        uint32_t nextIndex = 0;")
    direct = once(direct, """    (*pIndices)[0]++;
    (*pIndices)[0] %= 3;
    (*pIndices)[1]++;
    (*pIndices)[1] %= 3;""", """    if (!sharedTextureHandles) return;
    ProcessResource* previous = nullptr;
    for (int eye = 0; eye < 2; ++eye) {
        const auto found = m_handleMap.find((HANDLE)sharedTextureHandles[eye]);
        if (found == m_handleMap.end()) continue;
        ProcessResource* resource = found->second.first;
        if (resource != previous) {
            resource->nextIndex = (resource->nextIndex + 1) % 3;
        }
        if (pIndices) (*pIndices)[eye] = resource->nextIndex;
        previous = resource;
    }""")
    # #3334. AMFComponentPtr owns the reference.
    amf = once(amf, """        component->Release();
        delete component;
    }""", """        if (component) component->Terminate();
    }
    m_amfComponents.clear();""")
    # #3138 and #3401. Preserve the requested bitrate in the supported range.
    amf = once(amf, "        amf_int64 bitRateIn = params.bitrate_bps / params.framerate * m_refreshRate; // in bits",
               """        amf_int64 bitRateIn = params.bitrate_bps / params.framerate * m_refreshRate;
        if (bitRateIn > 1000000000LL) bitRateIn = 1000000000LL;""")
    amf = once(amf, """        } else {
            m_amfComponents.back()->SetProperty(AMF_VIDEO_ENCODER_HEVC_TARGET_BITRATE, bitRateIn);""",
               """        } else if (m_codec == ALVR_CODEC_HEVC) {
            m_amfComponents.back()->SetProperty(AMF_VIDEO_ENCODER_HEVC_TARGET_BITRATE, bitRateIn);""")
    anchor = "                AMF_VIDEO_ENCODER_HEVC_VBV_BUFFER_SIZE, bitRateIn / m_refreshRate * 1.1\n            );"
    amf = once(amf, anchor, anchor + """
        } else if (m_codec == ALVR_CODEC_AV1) {
            auto& encoder = m_amfComponents.back();
            encoder->SetProperty(AMF_VIDEO_ENCODER_AV1_TARGET_BITRATE, bitRateIn);
            encoder->SetProperty(AMF_VIDEO_ENCODER_AV1_PEAK_BITRATE, bitRateIn);
            encoder->SetProperty(AMF_VIDEO_ENCODER_AV1_VBV_BUFFER_SIZE, bitRateIn / m_refreshRate * 1.1);""")
    # #3403. Six input channels need six entries in the downmix map.
    sound = once(sound, "            6 => vec![\n                AudioChannel::FrontRight,",
                 "            6 => vec![\n                AudioChannel::FrontLeft,\n                AudioChannel::FrontRight,")
    # #3448. A condition variable releases as soon as activation succeeds.
    device = once(device, "this->activation_condvar.wait_for(lock, std::chrono::seconds(1),",
                  "this->activation_condvar.wait_for(lock, std::chrono::seconds(10),")
    for p, data in zip(files, (direct, h, amf, sound, device, config)):
        p.write_text(data, encoding="utf8", newline="\n")
