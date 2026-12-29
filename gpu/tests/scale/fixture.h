#pragma once

// Standalone NVENC fixture adapted from ../probe.cpp for a single fresh process.
#include "test_profile.h"
#include "FrameRender.h"
#include "VideoEncoderNVENC.h"
#include "alvr_server/IDRScheduler.h"
#include "alvr_server/Settings.h"
#include "alvr_server/bindings.h"
#include <dxgi1_4.h>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <cstdarg>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <stdexcept>
#include <vector>
#include "PlumeDirect.h"

namespace fs = std::filesystem;
using Bytes = std::vector<unsigned char>;
using Microsoft::WRL::ComPtr;
using Texture = ComPtr<ID3D11Texture2D>;
#define REQUIRE(x) do { if (!(x)) throw std::runtime_error("failed: " #x); } while (0)

const char* g_sessionPath = nullptr;
const char* g_driverRootDir = nullptr;
uint64_t g_DriverTestMode = 0;
static bool direct = false;
static int fallbackCount = 0;
static void report(const char* fmt, va_list ap) {
    char buf[1024] = {};
    vsnprintf(buf, sizeof(buf), fmt, ap);
    std::cout << buf << '\n';
    if (strstr(buf, "direct NVENC input active")) direct = true;
    if (strstr(buf, "NVENC fallback") || strstr(buf, "direct initialization failed")) {
        ++fallbackCount;
        direct = false;
    }
}
void Info(const char* fmt, ...) { va_list a; va_start(a, fmt); report(fmt, a); va_end(a); }
void Warn(const char* fmt, ...) { va_list a; va_start(a, fmt); report(fmt, a); va_end(a); }
void Error(const char* fmt, ...) { va_list a; va_start(a, fmt); report(fmt, a); va_end(a); }
void Debug(const char*, ...) {}
void LogPeriod(const char*, const char*, ...) {}
Exception MakeException(const char* fmt, ...) {
    char buf[1024] = {};
    va_list args;
    va_start(args, fmt);
    vsnprintf(buf, sizeof(buf), fmt, args);
    va_end(args);
    return Exception(buf);
}

static Bytes shader(const char* name) {
    std::ifstream in(fs::path("alvr/server_openvr/cpp/platform/win32") / name, std::ios::binary);
    REQUIRE(in.good());
    return Bytes(std::istreambuf_iterator<char>(in), {});
}
#define SHADER(tag, name) \
    static const Bytes tag##_DATA = shader(name ".cso"); \
    const unsigned char* tag##_PTR = tag##_DATA.data(); \
    unsigned int tag##_LEN = static_cast<unsigned>(tag##_DATA.size())
SHADER(FRAME_RENDER_VS_CSO, "FrameRenderVS");
SHADER(FRAME_RENDER_PS_CSO, "FrameRenderPS");
SHADER(QUAD_SHADER_CSO, "QuadVertexShader");
SHADER(COMPRESS_AXIS_ALIGNED_CSO, "CompressAxisAlignedPixelShader");
SHADER(COLOR_CORRECTION_CSO, "ColorCorrectionPixelShader");
SHADER(RGBTOYUV420_CSO, "rgbtoyuv420");

struct Packet {
    Bytes headers, video;
    bool idr = false;
    uint64_t timestamp = 0;
};
static Packet packet;
static int calls, outputs, frame;

FfiDynamicEncoderParams (*GetDynamicEncoderParams)() = []() -> FfiDynamicEncoderParams {
    ++calls;
    if (frame == 0 || (test_profile::variable && frame == 5))
        return {1, test_profile::mbps * 1'000'000ULL, float(test_profile::hz)};
    if (test_profile::variable && frame == 2)
        return {1, (test_profile::mbps - 10) * 1'000'000ULL, float(test_profile::hz)};
    return {};
};
void (*SetVideoConfigNals)(const unsigned char*, int, int) = [](const unsigned char* data,
                                                               int len, int type) {
    REQUIRE(type == (test_profile::hevc ? ALVR_CODEC_HEVC : ALVR_CODEC_H264)
            && data && len > 0 && packet.headers.empty());
    packet.headers.assign(data, data + len);
};
void (*VideoSend)(unsigned long long, unsigned char*, int, bool) =
    [](unsigned long long ts, unsigned char* data, int len, bool idr) {
        REQUIRE(++outputs == 1 && len > 0 && data);
        packet.video.assign(data, data + len);
        packet.idr = idr;
        packet.timestamp = ts;
    };

static bool hasIdr(const Bytes& data) {
    for (size_t i = 0; i + 3 < data.size(); ++i) {
        if (!data[i] && !data[i + 1] && data[i + 2] == 1) {
            const int type = test_profile::hevc ? (data[i + 3] >> 1) & 63 : data[i + 3] & 31;
            if (test_profile::hevc ? (type == 19 || type == 20) : type == 5) return true;
        }
    }
    return false;
}

static Texture makeTexture(ID3D11Device* d, UINT w, UINT h,
                           const D3D11_SUBRESOURCE_DATA* data = nullptr) {
    D3D11_TEXTURE2D_DESC desc = {};
    desc.Width = w;
    desc.Height = h;
    desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM_SRGB;
    desc.ArraySize = desc.MipLevels = desc.SampleDesc.Count = 1;
    desc.BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
    Texture t;
    REQUIRE(SUCCEEDED(d->CreateTexture2D(&desc, data, &t)));
    return t;
}

static void configure(UINT width, UINT height, bool ffr) {
    auto& s = Settings::Instance();
    s.m_codec = test_profile::hevc ? ALVR_CODEC_HEVC : ALVR_CODEC_H264;
    s.m_h264Profile = ALVR_H264_PROFILE_HIGH;
    s.m_entropyCoding = ALVR_CAVLC;
    s.m_renderWidth = width;
    s.m_renderHeight = height;
    s.m_refreshRate = test_profile::hz;
    s.m_rateControlMode = ALVR_CBR;
    s.m_enableHdr = false;
    s.m_use10bitEncoder = false;
    s.m_enableFoveatedEncoding = ffr;
    s.m_foveationCenterSizeX = 0.45f;
    s.m_foveationCenterSizeY = 0.4f;
    s.m_foveationCenterShiftX = 0.4f;
    s.m_foveationCenterShiftY = 0.1f;
    s.m_foveationEdgeRatioX = 4;
    s.m_foveationEdgeRatioY = 5;
    s.m_enableColorCorrection = false;
    s.m_sharpening = .2f;
    s.m_encodingGamma = s.m_gamma = 1;
    s.m_useFullRangeEncoding = true;
    s.m_nvencQualityPreset = test_profile::hevc ? 3 : 1;
    s.m_nvencMultiPass = test_profile::quarter ? NV_ENC_TWO_PASS_QUARTER_RESOLUTION
                                                : NV_ENC_MULTI_PASS_DISABLED;
    s.m_nvencTuningPreset = NV_ENC_TUNING_INFO_LOW_LATENCY;
    s.m_nvencAdaptiveQuantizationMode = SpatialAQ;
    s.m_nvencLowDelayKeyFrameScale = s.m_nvencRefreshRate = -1;
    s.m_nvencIntraRefreshPeriod = s.m_nvencIntraRefreshCount = -1;
    s.m_nvencMaxNumRefFrames = s.m_nvencGopLength = s.m_nvencPFrameStrategy = -1;
    s.m_nvencRateControlMode = s.m_nvencRcInitialDelay = s.m_nvencRcBufferSize = -1;
    s.m_nvencRcMaxBitrate = s.m_nvencRcAverageBitrate = -1;
    s.m_minimumIdrIntervalMs = 100;
}

static void checkBindings(ID3D11DeviceContext* ctx) {
    ID3D11ShaderResourceView* srvs[2] = {};
    ctx->PSGetShaderResources(0, 2, srvs);
    REQUIRE(!srvs[0] && !srvs[1]);
    ComPtr<ID3D11RenderTargetView> rtv;
    ctx->OMGetRenderTargets(1, &rtv, nullptr);
    REQUIRE(!rtv);
}

static void setRoot(bool enabled) {
    static const std::string on = (fs::current_path() / L"临时驱动 甲").u8string();
    static const std::string off = (fs::current_path() / L"临时驱动 乙").u8string();
    g_driverRootDir = (enabled ? on : off).c_str();
}

static void writeCapture(std::ofstream& stream, const std::vector<Packet>& packets) {
    for (const auto& p : packets) {
        stream.write(reinterpret_cast<const char*>(&p.timestamp), sizeof(p.timestamp));
        stream.put(p.idr);
        for (const auto* bytes : {&p.headers, &p.video}) {
            auto length = static_cast<uint32_t>(bytes->size());
            stream.write(reinterpret_cast<const char*>(&length), sizeof(length));
            stream.write(reinterpret_cast<const char*>(bytes->data()), length);
        }
    }
    REQUIRE(stream.good());
}
