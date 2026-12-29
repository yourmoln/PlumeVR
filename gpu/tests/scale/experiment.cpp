// Off-screen, fixed-size NVENC comparison. Only run via the gated Python controller.
#include "fixture.h"
#include "usage.h"
#include <bcrypt.h>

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
        // Confirm the D3D11 device and the DXGI samples refer to the same adapter.
        ComPtr<IDXGIDevice> device;
        ComPtr<IDXGIAdapter> actual;
        DXGI_ADAPTER_DESC active{};
        REQUIRE(SUCCEEDED(renderer->GetDevice()->QueryInterface(IID_PPV_ARGS(&device))));
        REQUIRE(SUCCEEDED(device->GetAdapter(&actual)));
        REQUIRE(SUCCEEDED(actual->GetDesc(&active)));
        REQUIRE(active.AdapterLuid.LowPart == desc.AdapterLuid.LowPart
                && active.AdapterLuid.HighPart == desc.AdapterLuid.HighPart);
        memory("device");
        return renderer;
    }
    throw std::runtime_error("The short hardware fixture requires an RTX 3080");
}

static void digest(const char* kind, int index, std::vector<uint32_t>& pixels) {
    BCRYPT_ALG_HANDLE provider{};
    UCHAR hash[32]{};
    REQUIRE(BCryptOpenAlgorithmProvider(&provider, BCRYPT_SHA256_ALGORITHM, nullptr, 0) == 0);
    REQUIRE(BCryptHash(provider, nullptr, 0, reinterpret_cast<PUCHAR>(pixels.data()),
                       static_cast<ULONG>(pixels.size() * 4), hash, sizeof(hash)) == 0);
    REQUIRE(BCryptCloseAlgorithmProvider(provider, 0) == 0);
    std::cout << "SHA " << kind << " " << index << " ";
    for (auto byte : hash) std::printf("%02x", unsigned(byte));
    std::cout << "\n";
}

// Integer ramps, edges and small moving details. No captured desktop or HMD input.
static std::vector<uint32_t> pattern(UINT w, UINT h, unsigned step) {
    std::vector<uint32_t> pixels(w * h);
    for (UINT y = 0; y < h; ++y) {
        for (UINT x = 0; x < w; ++x) {
            const UINT u = x + 11 * step, v = y + 3 * step;
            const UINT edge = (u / 79 ^ v / 57) & 1;
            const UINT r = (u / 4 + 49 * edge) & 255;
            const UINT g = (v / 3 + 17 * step) & 255;
            const UINT b = ((u ^ v) / 8 + (u % 43 < 2 ? 113 : 0)) & 255;
            pixels[y * w + x] = 0xff000000u | (b << 16) | (g << 8) | r;
        }
    }
    return pixels;
}

static Texture eyeTexture(ID3D11Device* dev, UINT side, int eye) {
    auto pixels = pattern(side, side, eye);
    digest("eye", eye, pixels);
    D3D11_SUBRESOURCE_DATA data{pixels.data(), side * 4, 0};
    return makeTexture(dev, side, side, &data);
}

// Extra verification processes only. No readback during the residency comparisons.
static void verifyInput(ID3D11Device* dev, ID3D11DeviceContext* ctx,
                        ID3D11Texture2D* input, Texture& staging) {
    D3D11_TEXTURE2D_DESC d{};
    input->GetDesc(&d);
    if (!staging) {
        d.Usage = D3D11_USAGE_STAGING;
        d.BindFlags = d.MiscFlags = 0;
        d.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        REQUIRE(SUCCEEDED(dev->CreateTexture2D(&d, nullptr, &staging)));
    }
    ctx->CopyResource(staging.Get(), input);
    std::vector<uint32_t> pixels(d.Width * d.Height);
    D3D11_MAPPED_SUBRESOURCE m{};
    REQUIRE(SUCCEEDED(ctx->Map(staging.Get(), 0, D3D11_MAP_READ, 0, &m)));
    for (UINT y = 0; y < d.Height; ++y)
        memcpy(pixels.data() + y * d.Width, static_cast<BYTE*>(m.pData) + y * m.RowPitch, d.Width * 4);
    ctx->Unmap(staging.Get(), 0);
    digest("ffr", frame, pixels);
}

static void runScale(const std::shared_ptr<CD3DRender>& render, const std::string& stage, bool enable) {
    const bool pilot = stage == "pilot", verify = stage == "verify";
    const bool extended = stage == "stability";
    const bool stereo = stage == "stereo" || verify || extended;
    const UINT w = pilot ? 1536 : test_profile::width, h = pilot ? 672 : test_profile::height;
    constexpr UINT side = test_profile::eye;
    configure(stereo ? 2 * side : w, stereo ? side : h, stereo);
    auto& s = Settings::Instance();
    setRoot(enable);
    REQUIRE(plume_gpu::requested(g_driverRootDir) == enable);
    REQUIRE(plume_gpu::supportedSettings(s));
    auto dev = render->GetDevice();
    auto ctx = render->GetContext();
    std::unique_ptr<FrameRender> fr;
    Texture surface, left, right, staging;
    if (stereo) {
        fr = std::make_unique<FrameRender>(render);
        REQUIRE(fr->Startup());
        UINT actualW, actualH;
        fr->GetEncodingResolution(&actualW, &actualH);
        REQUIRE(actualW == w && actualH == h);
        surface = fr->GetTexture();
    } else {
        surface = makeTexture(dev, w, h);
    }
    REQUIRE(plume_gpu::compatibleSurface(dev, surface.Get(), w, h, true));
    memory("surface");
    VideoEncoderNVENC encoder(render, w, h);
    encoder.Initialize(surface.Get());
    REQUIRE(direct == enable && !fallbackCount);
    std::cout << "MODE " << GetCurrentProcessId() << " " << stage << " "
              << (direct ? "direct" : "copy") << " " << w << " " << h << "\n";
    memory("init");
    if (stereo) {
        REQUIRE(peak.load() < 128 * MiB);
        left = eyeTexture(dev, side, 0);
        right = eyeTexture(dev, side, 1);
        memory("eyes");
    }
    IDRScheduler scheduler;
    scheduler.OnStreamStart();
    std::vector<Packet> out;
    const int count = pilot ? 3 : (extended ? 96 : 8);
    for (frame = 0; frame < count; ++frame) {
        if (frame) Sleep(16);
        if (stereo) {
            ID3D11Texture2D* eyes[1][2] = {{left.Get(), right.Get()}};
            // Preserve the exact first eight frames. Vary the vertical crop on
            // subsequent passes without sampling beyond either eye.
            const float dx = float((frame % 8) * 7) / side;
            const float dy = float((frame / 8) * 4) / side;
            const float span = 1.f - 56.f / side;
            vr::VRTextureBounds_t bounds[1][2] = {{{dx, dy, dx + span, 1}, {dx, dy, dx + span, 1}}};
            vr::HmdMatrix34_t poses[1]{};
            poses[0].m[0][0] = poses[0].m[1][1] = poses[0].m[2][2] = 1;
            REQUIRE(fr->RenderFrame(eyes, bounds, poses, 1, false, "", ""));
            checkBindings(ctx);
            if (verify) verifyInput(dev, ctx, surface.Get(), staging);
        } else {
            auto pixels = pattern(w, h, frame);
            digest("upload", frame, pixels);
            ctx->UpdateSubresource(surface.Get(), 0, nullptr, pixels.data(), w * 4, 0);
        }
        memory("before");
        if (frame == 4) scheduler.OnPacketLoss();
        const bool request = scheduler.CheckIDRInsertion();
        REQUIRE(request == (frame == 0 || frame == 4));
        const uint64_t timestamp = (frame + 1) * 1'000'000'000ULL / test_profile::hz;
        outputs = 0;
        packet = {};
        encoder.Transmit(surface.Get(), 0, timestamp, request);
        memory("after");
        REQUIRE(calls == frame + 1 && outputs == 1 && packet.timestamp == timestamp);
        REQUIRE(packet.idr == request && hasIdr(packet.video) == request);
        REQUIRE(!packet.headers.empty() == request && direct == enable && !fallbackCount);
        out.push_back(std::move(packet));
    }
    REQUIRE(out.at(0).video != out.at(1).video);
    if (!pilot) REQUIRE(out.at(1).video != out.at(3).video);
    fr.reset();
    encoder.Shutdown();
    memory("shutdown");
    staging.Reset();
    left.Reset();
    right.Reset();
    ctx->ClearState();
    ctx->Flush();
    REQUIRE(surface.Reset() == 0);
    memory("released");
    std::ofstream capture("capture.bin", std::ios::binary | std::ios::trunc);
    writeCapture(capture, out);
    capture.close();
    REQUIRE(capture.good());
}

int main(int argc, char** argv) try {
    std::cout << std::unitbuf;
    REQUIRE(argc == 3 && (std::string(argv[2]) == "copy" || std::string(argv[2]) == "direct"));
    const std::string stage = argv[1];
    REQUIRE(stage == "pilot" || stage == "encoded" || stage == "stereo" || stage == "verify"
            || stage == "stability");
    if (stage == "stability") localLimit = test_profile::stability_limit * MiB;
    auto render = createRenderer();
    {
        Watch watch;
        runScale(render, stage, std::string(argv[2]) == "direct");
        render->Shutdown();
        memory("closed");
    }
    std::cout << "PEAK " << peak.load() << " " << samples.load() << "\n";
    return 0;
} catch (const std::exception& e) {
    std::cerr << e.what() << "\n";
    return 1;
}
