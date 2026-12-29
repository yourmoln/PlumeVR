// Included in VideoEncoderNVENC.cpp. Keep the upstream FillEncodeConfig and packet parser.
#include <climits>

void VideoEncoderNVENC::Initialize() { Initialize(nullptr); }

void VideoEncoderNVENC::Initialize(ID3D11Texture2D* source) {
    m_forceNextIdr = false;
    m_recovered = false;
    const auto& s = Settings::Instance();
    m_inputFormat = s.m_enableHdr
        ? (s.m_use10bitEncoder ? NV_ENC_BUFFER_FORMAT_YUV420_10BIT : NV_ENC_BUFFER_FORMAT_NV12)
        : (s.m_use10bitEncoder ? NV_ENC_BUFFER_FORMAT_ABGR10 : NV_ENC_BUFFER_FORMAT_ABGR);

    if (plume_gpu::requested(g_driverRootDir)) {
        if (plume_gpu::supportedSettings(s)
            && plume_gpu::compatibleSurface(m_pD3DRender->GetDevice(), source,
                                            m_renderWidth, m_renderHeight, true)) {
            m_forceNextIdr = true;
            try {
                OpenEncoder(source);
                Info("Plume GPU: direct NVENC input active (%dx%d)", m_renderWidth, m_renderHeight);
                return;
            } catch (const NVENCException& e) {
                // Destroy registrations and events before opening the copy session.
                m_NvNecoder.reset();
                m_recovered = true;
                Warn("Plume GPU: direct initialization failed (%d), using copy", e.getErrorCode());
            }
        } else {
            Info("Plume GPU: direct NVENC input ineligible, using copy");
        }
    }

    try {
        OpenEncoder(nullptr);
    } catch (const NVENCException& e) {
        m_NvNecoder.reset();
        throw MakeException("NvEnc initialization failed. Code=%d %hs", e.getErrorCode(), e.what());
    }
}

void VideoEncoderNVENC::OpenEncoder(ID3D11Texture2D* source) {
    auto* device = m_pD3DRender->GetDevice();
    if (source) {
        m_NvNecoder = std::make_shared<plume_gpu::DirectEncoder>(
            device, m_renderWidth, m_renderHeight, source);
    } else {
        m_NvNecoder = std::make_shared<NvEncoderD3D11>(
            device, m_renderWidth, m_renderHeight, m_inputFormat, 0);
    }

    NV_ENC_INITIALIZE_PARAMS p = {NV_ENC_INITIALIZE_PARAMS_VER};
    NV_ENC_CONFIG c = {NV_ENC_CONFIG_VER};
    p.encodeConfig = &c;
    FillEncodeConfig(p, m_refreshRate, m_renderWidth, m_renderHeight, m_bitrateInMBits * 1'000'000ULL);
    // The pinned wrapper indexes its buffers modulo this sum (extra delay = 0).
    if (c.frameIntervalP <= 0 && c.rcParams.lookaheadDepth == 0)
        throw NVENCException("empty NVENC input queue", NV_ENC_ERR_INVALID_PARAM);
    if (source && !plume_gpu::supportedConfig(p, m_renderWidth, m_renderHeight))
        throw NVENCException("unsupported direct configuration", NV_ENC_ERR_INVALID_PARAM);
    m_NvNecoder->CreateEncoder(&p);
}

void VideoEncoderNVENC::EncodeOne(ID3D11Texture2D* texture, bool update, bool& idr,
                                  std::vector<std::vector<uint8_t>>& packets) {
    const bool direct = m_NvNecoder->PlumeDirectInput();
    if (update) {
        NV_ENC_RECONFIGURE_PARAMS change = {NV_ENC_RECONFIGURE_PARAMS_VER};
        auto& p = change.reInitEncodeParams;
        NV_ENC_CONFIG c = {NV_ENC_CONFIG_VER};
        p.version = NV_ENC_INITIALIZE_PARAMS_VER;
        p.encodeConfig = &c;
        FillEncodeConfig(p, m_refreshRate, m_renderWidth, m_renderHeight, m_bitrateInMBits * 1'000'000ULL);
        if (direct && (!plume_gpu::supportedSettings(Settings::Instance())
                       || !plume_gpu::supportedConfig(p, m_renderWidth, m_renderHeight)))
            throw NVENCException("ineligible reconfiguration", NV_ENC_ERR_INVALID_PARAM);
        m_NvNecoder->Reconfigure(&change);
    }

    const auto* slot = m_NvNecoder->GetNextInputFrame();
    auto* input = static_cast<ID3D11Texture2D*>(slot->inputPtr);
    if (direct) {
        if (texture != input || !input || m_NvNecoder->GetEncoderBufferCount() != 1)
            throw NVENCException("direct surface changed", NV_ENC_ERR_INVALID_PARAM);
    } else {
        // A changed surface on the fallback path might not even be legal for CopyResource.
        if (m_recovered && (!plume_gpu::compatibleSurface(m_pD3DRender->GetDevice(), texture,
                                                          m_renderWidth, m_renderHeight, false)
                            || input == texture)) {
            m_forceNextIdr = true;
            return;
        }
        m_pD3DRender->GetContext()->CopyResource(input, texture);
    }

    idr = idr || m_forceNextIdr;
    NV_ENC_PIC_PARAMS pic = {};
    if (idr) pic.encodePicFlags = NV_ENC_PIC_FLAG_FORCEIDR;
    m_NvNecoder->EncodeFrame(packets, &pic);
    if (direct && (packets.size() != 1 || packets.front().empty()))
        throw NVENCException("missing direct packet", NV_ENC_ERR_GENERIC);
    if (!packets.empty() && !packets.front().empty()) m_forceNextIdr = false;
}

bool VideoEncoderNVENC::EncodeWithFallback(ID3D11Texture2D* texture, bool& idr,
                                            std::vector<std::vector<uint8_t>>& packets) {
    if (!m_NvNecoder) return false;
    // This callback consumes an update. Read exactly once and cache both fields before
    // any operation that might require a fresh encoder, including the very first frame.
    const auto params = GetDynamicEncoderParams();
    if (params.updated) {
        m_bitrateInMBits = static_cast<int>(params.bitrate_bps / 1'000'000);
        if (params.framerate >= 1.0f && params.framerate < static_cast<float>(INT_MAX))
            m_refreshRate = static_cast<int>(params.framerate);
    }
    const auto before = m_NvNecoder->PlumeSubmissions();
    try {
        EncodeOne(texture, params.updated != 0, idr, packets);
        return true;
    } catch (const NVENCException& e) {
        if (!m_NvNecoder->PlumeDirectInput()) {
            if (!m_recovered) throw;
            Error("Plume GPU: copy encoder failed after fallback (%d)", e.getErrorCode());
            m_NvNecoder.reset();
            return false;
        }

        // SUCCESS and NEED_MORE_INPUT both mean the old session accepted this frame.
        // Never replay accepted input, even if locking or unmapping later failed.
        const bool accepted = m_NvNecoder->PlumeSubmissions() != before;
        packets.clear();
        m_forceNextIdr = true;
        m_recovered = true;
        Warn("Plume GPU: NVENC fallback (%d, accepted=%d)", e.getErrorCode(), int(accepted));
        m_NvNecoder.reset(); // SDK drains, unmaps and unregisters before releasing its reference.
        if (FAILED(m_pD3DRender->GetDevice()->GetDeviceRemovedReason())) {
            Error("Plume GPU: D3D11 device lost, cannot recover on this device");
            return false;
        }
        try {
            OpenEncoder(nullptr);
            if (accepted) return false;
            // The new session was opened with the latest rate, so do not consume or apply it twice.
            EncodeOne(texture, false, idr, packets);
            return true;
        } catch (const NVENCException& failure) {
            Error("Plume GPU: copy recovery failed (%d)", failure.getErrorCode());
            m_NvNecoder.reset();
            return false;
        }
    }
}
