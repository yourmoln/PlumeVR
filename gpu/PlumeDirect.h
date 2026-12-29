#pragma once

#include "NvEncoderD3D11.h"
#include "alvr_server/Settings.h"
#include <filesystem>
#include <wrl/client.h>

namespace plume_gpu {

// Only consult the driver's UTF-8 root during initialization. Never fall back to the CWD.
inline bool requested(const char* root) noexcept {
    if (!root || !*root) return false;
    try {
        const auto dir = std::filesystem::u8path(root);
        if (!dir.is_absolute()) return false;
        const auto flag = dir / L"plume-direct-nvenc.flag";
        const DWORD attr = GetFileAttributesW(flag.c_str());
        return attr != INVALID_FILE_ATTRIBUTES
            && !(attr & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DEVICE));
    } catch (...) {
        return false;
    }
}

inline bool compatibleSurface(ID3D11Device* device, ID3D11Texture2D* texture,
                              UINT width, UINT height, bool direct) {
    if (!texture || !device || !width || !height) return false;
    Microsoft::WRL::ComPtr<ID3D11Device> owner;
    texture->GetDevice(owner.GetAddressOf());
    if (owner.Get() != device) return false;
    D3D11_TEXTURE2D_DESC d = {};
    texture->GetDesc(&d);
    if (d.Width != width || d.Height != height || d.ArraySize != 1 || d.MipLevels != 1
        || d.SampleDesc.Count != 1 || d.SampleDesc.Quality != 0 || d.Usage != D3D11_USAGE_DEFAULT
        || d.CPUAccessFlags != 0 || d.MiscFlags != 0) return false;
    if (!direct)
        return d.Format == DXGI_FORMAT_R8G8B8A8_UNORM_SRGB || d.Format == DXGI_FORMAT_R8G8B8A8_UNORM;
    return d.Format == DXGI_FORMAT_R8G8B8A8_UNORM_SRGB
        && d.BindFlags == (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET);
}

// Gate both the initial settings and the effective preset returned by the driver.
// No setting is overridden in order to qualify.
inline bool supportedSettings(const Settings& s) {
    return !s.m_enableHdr && !s.m_use10bitEncoder && !s.m_force_sw_encoding
        && ((s.m_codec == ALVR_CODEC_H264 && s.m_nvencQualityPreset == 1)
            || (s.m_codec == ALVR_CODEC_HEVC && s.m_nvencQualityPreset == 3))
        && s.m_nvencTuningPreset == NV_ENC_TUNING_INFO_LOW_LATENCY
        && (s.m_nvencMultiPass == NV_ENC_MULTI_PASS_DISABLED
            || s.m_nvencMultiPass == NV_ENC_TWO_PASS_QUARTER_RESOLUTION)
        && (s.m_nvencPFrameStrategy == -1 || s.m_nvencPFrameStrategy == 1)
        && !s.m_nvencEnableIntraRefresh && !s.m_nvencEnableWeightedPrediction
        && s.m_rateControlMode == ALVR_CBR && s.m_nvencRateControlMode == -1;
}

inline bool supportedConfig(const NV_ENC_INITIALIZE_PARAMS& p, UINT width, UINT height) {
    const auto* c = p.encodeConfig;
    if (!c || !p.enableEncodeAsync || !p.enablePTD || p.enableMEOnlyMode || p.enableOutputInVidmem
        || p.enableWeightedPrediction || p.enableSubFrameWrite || !p.frameRateNum || !p.frameRateDen
        || p.encodeWidth != width || p.encodeHeight != height
        || p.maxEncodeWidth != width || p.maxEncodeHeight != height
        || p.tuningInfo != NV_ENC_TUNING_INFO_LOW_LATENCY || c->frameIntervalP != 1
        || c->rcParams.enableLookahead || c->rcParams.lookaheadDepth
        || c->rcParams.rateControlMode != NV_ENC_PARAMS_RC_CBR
        || (c->rcParams.multiPass != NV_ENC_MULTI_PASS_DISABLED
            && c->rcParams.multiPass != NV_ENC_TWO_PASS_QUARTER_RESOLUTION)) return false;
    if (p.encodeGUID == NV_ENC_CODEC_H264_GUID && p.presetGUID == NV_ENC_PRESET_P1_GUID)
        return c->encodeCodecConfig.h264Config.repeatSPSPPS != 0;
    if (p.encodeGUID == NV_ENC_CODEC_HEVC_GUID && p.presetGUID == NV_ENC_PRESET_P3_GUID)
        return c->encodeCodecConfig.hevcConfig.repeatSPSPPS
            && !c->encodeCodecConfig.hevcConfig.pixelBitDepthMinus8;
    return false;
}

class DirectEncoder final : public NvEncoderD3D11 {
public:
    DirectEncoder(ID3D11Device* device, UINT width, UINT height, ID3D11Texture2D* source)
        : NvEncoderD3D11(device, width, height, NV_ENC_BUFFER_FORMAT_ABGR, 0), input(source) {
        m_plumeDirectInput = true;
    }

private:
    // Constructing from the borrowed FrameRender pointer acquires one independent reference.
    Microsoft::WRL::ComPtr<ID3D11Texture2D> input;

    void AllocateInputBuffers(int32_t count) override {
        if (count != 1 || m_nOutputDelay != 0 || m_bMotionEstimationOnly || m_bOutputInVideoMemory
            || m_bIsDX12Encode || !GetCompletionEvent(0) || GetPixelFormat() != NV_ENC_BUFFER_FORMAT_ABGR
            || !supportedConfig(m_initializeParams, GetMaxEncodeWidth(), GetMaxEncodeHeight())
            || !compatibleSurface(m_pD3D11Device, input.Get(), GetMaxEncodeWidth(), GetMaxEncodeHeight(), true)) {
            throw NVENCException("unsupported direct input", NV_ENC_ERR_INVALID_PARAM);
        }
        // Reserve before registering, so appending the slot cannot reallocate after registration.
        m_vRegisteredResources.reserve(1);
        m_vInputFrames.reserve(1);
        RegisterInputResources({input.Get()}, NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX,
                               GetMaxEncodeWidth(), GetMaxEncodeHeight(), 0, GetPixelFormat());
        // The SDK's ReleaseD3D11Resources owns the slot from this point. It unregisters
        // before Release. A registration exception above leaves the reference in input.
        (void)input.Detach();
    }
};

} // namespace plume_gpu
