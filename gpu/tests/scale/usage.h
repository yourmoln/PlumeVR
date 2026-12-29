#pragma once
#include "test_profile.h"
#include <atomic>
#include <thread>

// No reservation or priority changes. DXGI counters are observations, not a hard quota.
static ComPtr<IDXGIAdapter3> adapter;
constexpr uint64_t MiB = 1024ULL * 1024;
static std::atomic_uint64_t peak{0}, samples{0};
// Selected before device creation or starting the sampling thread.
static uint64_t localLimit = test_profile::limit * MiB;

static uint64_t sampleLocal() {
    DXGI_QUERY_VIDEO_MEMORY_INFO info{};
    if (FAILED(adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &info))
        || info.CurrentUsage >= localLimit || info.Budget < 512 * MiB || info.Budget < 2 * localLimit) {
        std::fprintf(stderr, "STOP DXGI usage=%llu budget=%llu\n", info.CurrentUsage, info.Budget);
        std::fflush(stderr);
        std::_Exit(22);
    }
    auto old = peak.load();
    while (info.CurrentUsage > old && !peak.compare_exchange_weak(old, info.CurrentUsage)) {}
    ++samples;
    return info.CurrentUsage;
}

struct Watch {
    std::atomic_bool stop{false};
    std::thread worker{[this] {
        while (!stop.load()) {
            sampleLocal();
            Sleep(1); // Leave Windows timer resolution alone.
        }
    }};
    ~Watch() { stop = true; worker.join(); }
};

static void memory(const char* tag) {
    const auto local = sampleLocal();
    DXGI_QUERY_VIDEO_MEMORY_INFO other{};
    REQUIRE(SUCCEEDED(adapter->QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_NON_LOCAL, &other)));
    std::cout << "MEM " << tag << " " << frame << " " << local << " " << other.CurrentUsage << "\n";
}
