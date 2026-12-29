// Standalone native comparison. ALVR provides the renderer, encoder and NAL parser.
// Only these FFI callbacks and logging are local. Never start SteamVR or load its runtime.
#include "FrameRender.h"
#include "VideoEncoderNVENC.h"
#include "alvr_server/IDRScheduler.h"
#include "alvr_server/Settings.h"
#include "alvr_server/bindings.h"
#include <dxgi1_4.h>
#include <array>
#include <cstdarg>
#include <filesystem>
#include <fstream>
#include <iostream>
#include <stdexcept>
#include <vector>
#ifndef STOCK
#include "PlumeDirect.h"
#endif

namespace fs = std::filesystem;
using Bytes = std::vector<unsigned char>;
using Microsoft::WRL::ComPtr;
using Texture = ComPtr<ID3D11Texture2D>;
#define REQUIRE(x) do { if (!(x)) throw std::runtime_error("failed: " #x); } while (0)

const char* g_sessionPath = nullptr;
const char* g_driverRootDir = nullptr;
uint64_t g_DriverTestMode = 0;
#ifdef CHECK_TELEMETRY
static unsigned currentMode = 0;
extern "C" void plume_nvenc_mode(unsigned int mode) { currentMode = mode; }
#endif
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
static int calls, outputs, frame, codec;
static bool hevc;
static std::string fault;
static bool injected;
static unsigned seenRate, seenHz;
static int directSubmits, copySubmits;
static ID3D11Texture2D* expectedInput;

// Only the separate fault executable calls these observers. No hooks go into the overlay.
bool Inject(const char* point) {
    if (injected || fault != point) return false;
    const int trigger = fault == "register" || fault == "first-map" || fault == "first-accepted"
        || fault == "event" ? 0 : fault == "late-map" ? 3 : 2;
    if (frame != trigger) return false;
    injected = true;
    return true;
}
void Observe(bool useDirect, void* texture, unsigned rate, unsigned hz) {
    REQUIRE((texture == expectedInput) == useDirect);
    ++(useDirect ? directSubmits : copySubmits);
    seenRate = rate;
    seenHz = hz;
}

FfiDynamicEncoderParams (*GetDynamicEncoderParams)() = []() -> FfiDynamicEncoderParams {
    ++calls;
    if (frame == 0) return {1, 4'000'000, hevc ? 90.f : 72.f};
    if (frame == 2) return {1, 3'000'000, 80.f};
    if (frame == 5) return {1, 5'000'000, 72.f};
    return {};
};
void (*SetVideoConfigNals)(const unsigned char*, int, int) = [](const unsigned char* data,
                                                               int len, int type) {
    REQUIRE(type == codec && data && len > 0);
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
            const int type = hevc ? (data[i + 3] >> 1) & 63 : data[i + 3] & 31;
            if (hevc ? (type == 19 || type == 20) : type == 5) return true;
        }
    }
    return false;
}

static ComPtr<IDXGIAdapter3> adapter;
static uint64_t highWater;
static void memory() {
    DXGI_QUERY_VIDEO_MEMORY_INFO usage = {};
    REQUIRE(SUCCEEDED(adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &usage)));
    highWater = std::max(highWater, usage.CurrentUsage);
    REQUIRE(highWater < 128ULL * 1024 * 1024);
}

static std::shared_ptr<CD3DRender> createRenderer() {
    ComPtr<IDXGIFactory1> factory;
    REQUIRE(SUCCEEDED(CreateDXGIFactory1(IID_PPV_ARGS(&factory))));
    for (UINT i = 0; i < 16; ++i) {
        ComPtr<IDXGIAdapter1> a;
        if (factory->EnumAdapters1(i, &a) != S_OK) break;
        DXGI_ADAPTER_DESC1 desc = {};
        REQUIRE(SUCCEEDED(a->GetDesc1(&desc)));
        if (wcscmp(desc.Description, L"NVIDIA GeForce RTX 3080") != 0) continue;
        REQUIRE(SUCCEEDED(a.As(&adapter)));
        auto renderer = std::make_shared<CD3DRender>();
        REQUIRE(renderer->Initialize(i));
        memory();
        return renderer;
    }
    throw std::runtime_error("The short hardware fixture requires an RTX 3080");
}

static Texture makeTexture(ID3D11Device* d, UINT w, UINT h, DXGI_FORMAT format = DXGI_FORMAT_R8G8B8A8_UNORM_SRGB) {
    D3D11_TEXTURE2D_DESC desc = {};
    desc.Width = w;
    desc.Height = h;
    desc.Format = format;
    desc.ArraySize = desc.MipLevels = desc.SampleDesc.Count = 1;
    desc.BindFlags = D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE;
    Texture t;
    REQUIRE(SUCCEEDED(d->CreateTexture2D(&desc, nullptr, &t)));
    return t;
}

static void configure(bool useHevc, bool quarter, bool ffr, bool color) {
    hevc = useHevc;
    auto& s = Settings::Instance();
    s.m_codec = codec = hevc ? ALVR_CODEC_HEVC : ALVR_CODEC_H264;
    s.m_renderWidth = ffr ? 640 : 320;
    s.m_renderHeight = ffr ? 384 : 192;
    s.m_refreshRate = hevc ? 90 : 72;
    s.m_enableFoveatedEncoding = ffr;
    s.m_foveationCenterSizeX = 0.45f;
    s.m_foveationCenterSizeY = 0.4f;
    s.m_foveationCenterShiftX = 0.4f;
    s.m_foveationCenterShiftY = 0.1f;
    s.m_foveationEdgeRatioX = 4;
    s.m_foveationEdgeRatioY = 5;
    s.m_enableColorCorrection = color;
    s.m_sharpening = .2f;
    s.m_encodingGamma = s.m_gamma = 1;
    s.m_useFullRangeEncoding = true;
    s.m_nvencQualityPreset = hevc ? 3 : 1;
    s.m_nvencMultiPass = quarter ? NV_ENC_TWO_PASS_QUARTER_RESOLUTION : NV_ENC_MULTI_PASS_DISABLED;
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

static std::vector<Packet> run(const std::shared_ptr<CD3DRender>& render, bool enable,
                               const std::string& failure = {}) {
    auto& s = Settings::Instance();
    setRoot(enable);
    fault = failure;
    frame = calls = fallbackCount = directSubmits = copySubmits = 0;
    direct = injected = false;
    auto* dev = render->GetDevice();
    auto* ctx = render->GetContext();
    auto fr = std::make_unique<FrameRender>(render);
    REQUIRE(fr->Startup());
    UINT w, h;
    fr->GetEncodingResolution(&w, &h);
    REQUIRE(w == (s.m_enableFoveatedEncoding ? 384 : 320) && h == 192);
    auto surface = fr->GetTexture();
    expectedInput = surface.Get();
    VideoEncoderNVENC encoder(render, w, h);
#ifdef STOCK
    encoder.Initialize();
#else
    encoder.Initialize(surface.Get());
    REQUIRE(direct == (enable && fault != "register" && fault != "event" && fault != "ineligible"));
#endif
#ifdef CHECK_TELEMETRY
    REQUIRE(currentMode == (direct ? 2u : 1u));
#endif
    memory();
    IDRScheduler scheduler;
    scheduler.OnStreamStart();
    const auto ew = s.m_renderWidth / 2, eh = s.m_renderHeight;
    auto left = makeTexture(dev, ew, eh), right = makeTexture(dev, ew, eh);
    ID3D11Texture2D* eyes[1][2] = {{left.Get(), right.Get()}};
    vr::VRTextureBounds_t bounds[1][2] = {{{0, 0, 1, 1}, {0, 0, 1, 1}}};
    vr::HmdMatrix34_t poses[1] = {};
    poses[0].m[0][0] = poses[0].m[1][1] = poses[0].m[2][2] = 1;
    std::vector<uint32_t> pixels(ew * eh);
    std::vector<Packet> out;
    int lost = -1, recovery = -1;
    if (fault == "first-accepted") {
        lost = 0;
        recovery = 1;
    } else if (fault == "accepted" || fault == "delay" || fault == "incompatible"
               || fault == "lock" || fault == "unmap") {
        lost = 2;
        recovery = 3;
    } else if (fault == "late-map") {
        recovery = 3;
    } else if (fault == "map" || fault == "format" || fault == "reconfigure"
               || fault == "surface" || fault == "reject-config") {
        recovery = 2;
    }
    for (frame = 0; frame < (failure.empty() ? 8 : 6); ++frame) {
        for (int eye = 0; eye < 2; ++eye) {
            for (UINT i = 0; i < pixels.size(); ++i)
                pixels[i] = 0xff000000u | ((i * 0x154135u) ^ (frame * 0x053211u) ^ (eye * 0x852001u));
            ctx->UpdateSubresource(eyes[0][eye], 0, nullptr, pixels.data(), ew * 4, 0);
        }
        REQUIRE(fr->RenderFrame(eyes, bounds, poses, 1, false, "", ""));
#ifndef STOCK
        checkBindings(ctx);
#endif
        Texture alternate;
        if (frame == 2 && (fault == "surface" || fault == "incompatible")) {
            alternate = makeTexture(dev, w + (fault == "surface" ? 0 : 32), h);
            if (fault == "surface") ctx->CopyResource(alternate.Get(), surface.Get());
        }
        if (fault == "reject-config" && frame == 2) s.m_nvencQualityPreset = 2;
        if (frame == 4) scheduler.OnPacketLoss();
        const bool request = scheduler.CheckIDRInsertion();
        REQUIRE(request == (frame == 0 || frame == 4));
        const uint64_t timestamp = (frame + 1) * 10'000'000ULL;
        outputs = 0;
        packet = {};
        // Exercise the local first-frame IDR guarantee without a scheduler request on faults.
        encoder.Transmit(alternate ? alternate.Get() : surface.Get(), 0, timestamp,
                         request && (failure.empty() || frame != 0 || fault == "ineligible"));
        memory();
        REQUIRE(calls == frame + 1);
#ifdef CHECK_TELEMETRY
        REQUIRE(currentMode == (direct ? 2u : 1u));
#endif
        if (frame == lost) {
            REQUIRE(!outputs);
            continue;
        }
        REQUIRE(outputs == 1 && packet.timestamp == timestamp);
        REQUIRE(packet.idr == (request || frame == recovery));
        REQUIRE(hasIdr(packet.video) == packet.idr);
        REQUIRE(!packet.headers.empty() == packet.idr);
#ifdef FAULTS
        REQUIRE(seenRate == (frame < 2 ? 4'000'000u : frame < 5 ? 3'000'000u : 5'000'000u));
        REQUIRE(seenHz == (frame < 2 ? (hevc ? 90u : 72u) : frame < 5 ? 80u : 72u));
#endif
        out.push_back(std::move(packet));
    }
    fr.reset(); // Mimic Stop() releasing FrameRender before the encoder destructor.
    encoder.Shutdown();
#ifdef CHECK_TELEMETRY
    REQUIRE(currentMode == 0);
#endif
    ctx->ClearState();
    ctx->Flush();
#ifndef STOCK
    D3D11_TEXTURE2D_DESC retained{};
    surface->GetDesc(&retained);
    REQUIRE(retained.Width == w && retained.Height == h);
    REQUIRE(surface.Reset() == 0);
#endif
    if (!fault.empty()) {
        REQUIRE(!direct && fallbackCount == (fault == "ineligible" ? 0 : 1));
        REQUIRE(injected || fault == "surface" || fault == "incompatible"
                || fault == "ineligible" || fault == "reject-config");
#ifdef FAULTS
        REQUIRE(directSubmits + copySubmits == (fault == "incompatible" ? 5 : 6));
        REQUIRE(copySubmits >= 3);
#endif
        std::cout << "PASS fallback " << fault << ", outputs=" << out.size()
                  << ", direct=" << directSubmits << ", copy=" << copySubmits << '\n';
    }
    return out;
}

#ifndef STOCK
static void guards() {
    configure(true, false, true, false);
    auto& s = Settings::Instance();
    setRoot(false);
    REQUIRE(!plume_gpu::requested(g_driverRootDir));
    REQUIRE(!plume_gpu::requested(nullptr) && !plume_gpu::requested("."));
    const auto folder = (fs::current_path() / "folder").u8string();
    REQUIRE(!plume_gpu::requested(folder.c_str()));
    setRoot(true);
    REQUIRE(plume_gpu::requested(g_driverRootDir));
    REQUIRE(plume_gpu::supportedSettings(s));
    for (auto* field : {&s.m_enableHdr, &s.m_use10bitEncoder, &s.m_force_sw_encoding,
                        &s.m_nvencEnableIntraRefresh, &s.m_nvencEnableWeightedPrediction}) {
        *field = true;
        REQUIRE(!plume_gpu::supportedSettings(s));
        *field = false;
    }
    s.m_codec = ALVR_CODEC_AV1;
    REQUIRE(!plume_gpu::supportedSettings(s));
    s.m_codec = ALVR_CODEC_HEVC;
    s.m_nvencPFrameStrategy = 3;
    REQUIRE(!plume_gpu::supportedSettings(s));
    s.m_nvencPFrameStrategy = -1;
    NV_ENC_CONFIG c = {};
    NV_ENC_INITIALIZE_PARAMS p = {};
    p.encodeConfig = &c;
    p.enableEncodeAsync = p.enablePTD = 1;
    p.encodeWidth = p.maxEncodeWidth = 320;
    p.encodeHeight = p.maxEncodeHeight = 192;
    p.frameRateNum = 90;
    p.frameRateDen = 1;
    p.encodeGUID = NV_ENC_CODEC_HEVC_GUID;
    p.presetGUID = NV_ENC_PRESET_P3_GUID;
    p.tuningInfo = NV_ENC_TUNING_INFO_LOW_LATENCY;
    c.frameIntervalP = 1;
    c.rcParams.rateControlMode = NV_ENC_PARAMS_RC_CBR;
    c.encodeCodecConfig.hevcConfig.repeatSPSPPS = 1;
    auto ok = [&] { return plume_gpu::supportedConfig(p, 320, 192); };
    REQUIRE(ok());
    c.rcParams.lookaheadDepth = 1;
    REQUIRE(!ok());
    c.rcParams.lookaheadDepth = 0;
    c.rcParams.enableLookahead = 1;
    REQUIRE(!ok());
    c.rcParams.enableLookahead = 0;
    c.frameIntervalP = 2;
    REQUIRE(!ok());
    c.frameIntervalP = 1;
    p.maxEncodeWidth = 384;
    REQUIRE(!ok());
    p.maxEncodeWidth = 320;
    p.enableEncodeAsync = 0;
    REQUIRE(!ok());
    p.enableEncodeAsync = 1;
    c.encodeCodecConfig.hevcConfig.pixelBitDepthMinus8 = 2;
    REQUIRE(!ok());
    std::cout << "PASS flag, Chinese path, directory and effective-config guards\n";
}
#endif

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

int main(int argc, char** argv) try {
    std::cout << std::unitbuf;
#ifndef STOCK
    guards();
#endif
    if (argc == 2 && std::string(argv[1]) == "--guards") return 0;
    REQUIRE(argc == 2 && std::string(argv[1]) == "--gpu");
    auto renderer = createRenderer();
#ifdef FAULTS
    for (auto failure : {"ineligible", "event", "register", "first-map", "map", "late-map",
                         "format", "reconfigure", "first-accepted", "accepted", "delay",
                         "surface", "incompatible", "reject-config", "lock", "unmap"}) {
        configure(true, false, true, false);
        if (std::string(failure) == "ineligible") Settings::Instance().m_nvencQualityPreset = 2;
        run(renderer, true, failure);
    }
#else
    std::ofstream capture("capture.bin", std::ios::binary);
    for (int pipeline = 0; pipeline != 4; ++pipeline) {
        const bool ffr = (pipeline & 1) != 0;
        const bool color = (pipeline & 2) != 0;
        for (bool useHevc : {false, true}) {
            for (bool quarter : {false, true}) {
                // Two additional cases exercise the color pass alone and before FFR.
                if (color && (!useHevc || quarter)) continue;
                configure(useHevc, quarter, ffr, color);
                auto copy = run(renderer, false);
                REQUIRE(copy.size() == 8 && copy.at(1).video != copy.at(3).video);
                writeCapture(capture, copy);
#ifndef STOCK
                auto fast = run(renderer, true);
                REQUIRE(direct && !fallbackCount && copy.size() == fast.size());
                for (size_t i = 0; i < fast.size(); ++i) {
                    REQUIRE(copy[i].video == fast[i].video && copy[i].headers == fast[i].headers
                            && copy[i].timestamp == fast[i].timestamp && copy[i].idr == fast[i].idr);
                }
#endif
                std::cout << "PASS " << (useHevc ? "HEVC P3" : "H264 P1") << " quarter="
                          << quarter << " ffr=" << ffr << " color=" << color << " packets=" << copy.size() << '\n';
            }
        }
    }
#endif
#ifdef CHECK_TELEMETRY
    std::cout << "PASS host mode callback on initialization, frames and shutdown\n";
#endif
    memory();
    renderer->Shutdown();
    std::cout << "PASS max sampled DXGI local bytes " << highWater << "\n";
    return 0;
} catch (const std::exception& e) {
    std::cerr << e.what() << "\n";
    return 1;
}
