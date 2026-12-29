// Independent of ALVR and NVENC. Run once per size to isolate allocation samples.
#include <d3d11.h>
#include <dxgi1_4.h>
#include <wrl/client.h>
#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <stdexcept>
#include <vector>

#pragma comment(lib, "dxgi.lib")
#pragma comment(lib, "d3d11.lib")
using Microsoft::WRL::ComPtr;
#define CHECK(x) do { if (!(x)) throw std::runtime_error(#x); } while (0)
using Texture = ComPtr<ID3D11Texture2D>;
using Query = ComPtr<ID3D11Query>;
static ComPtr<ID3D11Device> device;
static ComPtr<ID3D11DeviceContext> context;
static ComPtr<IDXGIAdapter3> adapter;
static UINT64 peak;

static void sample() {
    DXGI_QUERY_VIDEO_MEMORY_INFO info{};
    CHECK(SUCCEEDED(adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &info)));
    peak = std::max(peak, info.CurrentUsage);
    CHECK(peak < 128ULL * 1024 * 1024);
}

static void initialize() {
    ComPtr<IDXGIFactory1> factory;
    CHECK(SUCCEEDED(CreateDXGIFactory1(IID_PPV_ARGS(&factory))));
    for (UINT i = 0; i < 16; ++i) {
        ComPtr<IDXGIAdapter1> a;
        if (factory->EnumAdapters1(i, &a) != S_OK) break;
        DXGI_ADAPTER_DESC1 desc{};
        CHECK(SUCCEEDED(a->GetDesc1(&desc)));
        if (wcscmp(desc.Description, L"NVIDIA GeForce RTX 3080") != 0) continue;
        CHECK(SUCCEEDED(a.As(&adapter)));
        CHECK(SUCCEEDED(D3D11CreateDevice(a.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr, 0, nullptr, 0,
                                         D3D11_SDK_VERSION, &device, nullptr, &context)));
        sample();
        return;
    }
    throw std::runtime_error("RTX 3080 required");
}

static Texture makeTexture(UINT w, UINT h, bool srgb) {
    D3D11_TEXTURE2D_DESC desc{};
    desc.Width = w;
    desc.Height = h;
    desc.MipLevels = desc.ArraySize = desc.SampleDesc.Count = 1;
    desc.Format = srgb ? DXGI_FORMAT_R8G8B8A8_UNORM_SRGB : DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.BindFlags = D3D11_BIND_RENDER_TARGET | (srgb ? D3D11_BIND_SHADER_RESOURCE : 0);
    Texture t;
    CHECK(SUCCEEDED(device->CreateTexture2D(&desc, nullptr, &t)));
    sample();
    return t;
}

static void ownership() {
    // Model the original raw creation result, then balance even the extra test reference.
    auto* raw = makeTexture(128, 128, true).Detach();
    Texture copied = raw;
    const auto extra = copied.Reset();
    CHECK(extra == 1);
    Texture adopted;
    adopted.Attach(raw);
    CHECK(adopted.Reset() == 0);

    auto t = makeTexture(128, 128, true);
    ComPtr<ID3D11ShaderResourceView> srv;
    CHECK(SUCCEEDED(device->CreateShaderResourceView(t.Get(), nullptr, &srv)));
    auto* created = srv.Detach();
    std::vector<ComPtr<ID3D11ShaderResourceView>> slots;
    slots.push_back(created);
    slots.clear();
    ComPtr<ID3D11Resource> stillAlive;
    created->GetResource(&stillAlive);
    CHECK(stillAlive.Get() == t.Get());
    stillAlive.Reset();
    srv.Attach(created);

    ID3D11ShaderResourceView* both[] = {srv.Get(), srv.Get()};
    context->PSSetShaderResources(0, 2, both);
    srv.Reset();
    t.Reset();
    ID3D11ShaderResourceView* empty[2] = {};
    context->PSSetShaderResources(0, 1, empty);
    ComPtr<ID3D11ShaderResourceView> right;
    context->PSGetShaderResources(1, 1, &right);
    CHECK(right.Get() == both[1]);
    context->PSSetShaderResources(0, 2, empty);
    right.Reset();
    context->PSGetShaderResources(1, 1, &right);
    CHECK(!right);
    context->Flush();
    sample();
    std::puts("PASS WRL copy vs adoption, retained input view and PS slot cleanup");
}

static Query makeQuery(D3D11_QUERY type) {
    Query query;
    D3D11_QUERY_DESC desc{type, 0};
    CHECK(SUCCEEDED(device->CreateQuery(&desc, &query)));
    return query;
}

template<class T> static T value(const Query& q) {
    T out{};
    const auto end = GetTickCount64() + 1500;
    for (;;) {
        const auto hr = context->GetData(q.Get(), &out, sizeof(out), D3D11_ASYNC_GETDATA_DONOTFLUSH);
        if (hr == S_OK) return out;
        CHECK(hr == S_FALSE && GetTickCount64() < end);
        Sleep(1);
    }
}

static void measure(UINT w, UINT h) {
    auto source = makeTexture(w, h, true);
    auto dest = makeTexture(w, h, false);
    std::vector<uint32_t> pixels(w * h);
    uint32_t seed = 72;
    for (auto& pixel : pixels) {
        seed = 1664525u * seed + 1013904223u;
        pixel = seed;
    }
    context->UpdateSubresource(source.Get(), 0, nullptr, pixels.data(), w * 4, 0);
    auto disjoint = makeQuery(D3D11_QUERY_TIMESTAMP_DISJOINT);
    std::array<Query, 18> stamps;
    for (auto& q : stamps) q = makeQuery(D3D11_QUERY_TIMESTAMP);
    context->CopyResource(dest.Get(), source.Get());
    context->Begin(disjoint.Get());
    for (size_t i = 0; i < stamps.size(); i += 2) {
        context->End(stamps[i].Get());
        context->CopyResource(dest.Get(), source.Get());
        context->End(stamps[i + 1].Get());
    }
    context->End(disjoint.Get());
    context->Flush();
    sample();
    const auto d = value<D3D11_QUERY_DATA_TIMESTAMP_DISJOINT>(disjoint);
    CHECK(!d.Disjoint && d.Frequency);
    std::array<double, 9> us;
    std::printf("%ux%u RGBA8, %u logical bytes, GPU us", w, h, w * h * 4);
    for (size_t i = 0; i < us.size(); ++i) {
        const auto a = value<UINT64>(stamps[2 * i]);
        const auto b = value<UINT64>(stamps[2 * i + 1]);
        CHECK(b >= a);
        us[i] = double(b - a) * 1e6 / double(d.Frequency);
        std::printf(" %.3f", us[i]);
    }
    std::sort(us.begin(), us.end());
    std::printf(", median %.3f\n", us[4]);
    sample();
}

int main(int argc, char** argv) try {
    CHECK(argc == 2);
    initialize();
    if (!strcmp(argv[1], "ownership")) ownership();
    else if (!strcmp(argv[1], "balanced")) measure(2176, 960);
    else if (!strcmp(argv[1], "quality")) measure(2560, 1120);
    else if (!strcmp(argv[1], "full")) measure(3712, 1856);
    else throw std::runtime_error("Expected ownership, balanced, quality or full");
    std::printf("PASS max sampled DXGI local bytes %llu\n", peak);
    return 0;
} catch (const std::exception& e) {
    std::fprintf(stderr, "Failed: %s\n", e.what());
    return 1;
}
