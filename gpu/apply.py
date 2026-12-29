"""Overlay the PlumeVR Windows GPU changes on an unpacked ALVR v20.14.1 tree."""

import argparse
import hashlib
from pathlib import Path
import stat
import tempfile
import tomllib

HERE = Path(__file__).resolve().parent
WIN = Path("alvr/server_openvr/cpp/platform/win32")
UTIL = "d3d-render-utils/"

# SHA-256 of LF-normalized inputs. No checkout or network access is needed.
BASE = {
    "CEncoder.cpp": "3221b81c236a9ef0d02102a952a968a25defcd3e33511e8309ae67f43e41bf8f",
    "FrameRender.cpp": "6387363a8a8d4a5b6509e79c12ea3bfee751762d7c589216bd342847c2bd12ef",
    "NvEncoder.h": "82794e69c39e0c5ab24effc82b89878064364fd0e8fef3ff8bccd0277af92405",
    "NvEncoder.cpp": "c5eeee39b1bfb0d18074d57f8fab14a5a083a420d4c0a726b1f2f795d09e8029",
    "NvEncoderD3D11.cpp": "32d8c0414dae2d163c88b776bf7e9d5fb74677e9e3cbd28ed876820fa44b4094",
    "NvEncoderD3D11.h": "4dad70dee0851138a5da7e61928c169c755a423cc23c749a91ddc3ef20ce3a40",
    "VideoEncoderNVENC.cpp": "596c5abc66d30c07045dd47fc96c2831dd0ff372fe8a5a9234b0b2e9b39d62b6",
    "VideoEncoderNVENC.h": "b0b7c7b0c1756d09444c5bcc8be38070bb233ddbb66a4b30c181050066fc21da",
    "d3d-render-utils/RenderUtils.h": "967ba5cddcf6d3c0043b2ae99e35217064f2edc6e7604ab3b8c074546c64a801",
    "d3d-render-utils/RenderUtils.cpp": "10d190f17261fba3e477266ca07fa80828f06af82b7a2042ac472f97308f4ebc",
    "d3d-render-utils/RenderPipeline.cpp": "9645728ac537e9d3b8e6271714a3e7cc4ecbf250750486eb734bffd1dd235e17",
    "d3d-render-utils/RenderPipelineYUV.cpp": "f8315c8c611babb3aeb04b6138f348f14454569d0d7a677a6d7a8f55b59004b7",
    "shared/d3drender.cpp": "28190964fa4163b6a6988d84745c93aa3d4fb75c98742da7e79818bf22ae144f",
    "shared/d3drender.h": "4ee83f76062bef63636d42ebd970317accf433680637e5ecf2ea339d7d7cc114",
}


def once(text, old, new):
    if text.count(old) != 1:
        raise ValueError(f"Expected exactly one occurrence of {old[:64]!r}")
    return text.replace(old, new)


def ownership(files):
    # Keep borrowed parameter and getter types untouched. Creation outputs are owners.
    for ext in ("h", "cpp"):
        key = UTIL + "RenderUtils." + ext
        text = files[key]
        for iface, signature in (
            ("ID3D11Texture2D", " CreateTexture("),
            ("ID3D11Texture2D", " GetTextureFromHandle("),
            ("ID3D11Buffer", "\n_CreateBuffer("),
            ("ID3D11VertexShader", (" " if ext == "h" else "\n") + "CreateVertexShader("),
            ("ID3D11PixelShader", " CreatePixelShader("),
        ):
            text = once(text, iface + "*" + signature,
                        f"Microsoft::WRL::ComPtr<{iface}>" + signature)
        if ext == "h":
            text = once(text, "ID3D11Buffer*\nCreateBuffer(",
                        "Microsoft::WRL::ComPtr<ID3D11Buffer>\nCreateBuffer(")
        else:
            for iface, var, count in (
                ("ID3D11Texture2D", "texture", 2), ("ID3D11Buffer", "buffer", 1),
                ("ID3D11VertexShader", "vertexShader", 1), ("ID3D11PixelShader", "pixelShader", 1),
            ):
                decl = f"    {iface}* {var};"
                if text.count(decl) != count:
                    raise ValueError(f"Unexpected creation output: {var}")
                text = text.replace(decl, f"    ComPtr<{iface}> {var};")
            text = once(text, "(void**)&texture", "reinterpret_cast<void**>(texture.GetAddressOf())")
        files[key] = text

    for name in ("RenderPipeline.cpp", "RenderPipelineYUV.cpp"):
        text = files[UTIL + name]
        text = once(text, "ID3D11ShaderResourceView* resourceView;",
                    "Microsoft::WRL::ComPtr<ID3D11ShaderResourceView> resourceView;")
        text = once(text, "mInputTextureViews.push_back(resourceView);",
                    "mInputTextureViews.push_back(std::move(resourceView));")
        arg = ", pixelShader," if "YUV" in name else "        pixelShader,"
        text = once(text, arg, arg.replace("pixelShader", "pixelShader.Get()"))
        files[UTIL + name] = "#include <utility>\n" + text

    # The cache owns OpenSharedResource's reference. Callers and shared handles are borrowed.
    key = "shared/d3drender.h"
    text = once(files[key], "#include <d3d11.h>", "#include <d3d11.h>\n#include <wrl/client.h>")
    files[key] = once(text, "ID3D11Texture2D *m_pTexture;",
                      "Microsoft::WRL::ComPtr<ID3D11Texture2D> m_pTexture;")
    key = "shared/d3drender.cpp"
    text = once(files[key], "return it->m_pTexture;", "return it->m_pTexture.Get();")
    text = once(text, "ID3D11Texture2D *pTexture;\n\tif ( SUCCEEDED",
                "Microsoft::WRL::ComPtr<ID3D11Texture2D> pTexture;\n\tif ( SUCCEEDED")
    text = once(text, "( void ** )&pTexture", "reinterpret_cast<void**>( pTexture.GetAddressOf() )")
    text = once(text, "return pTexture;", "return pTexture.Get();")
    files[key] = once(text, "void CD3DRender::Shutdown()\n{",
                      "void CD3DRender::Shutdown()\n{\n\tm_SharedTextureCache.clear();")

    # Do not clear unrelated context state. Include error exits and unbind before Flush.
    key = "FrameRender.cpp"
    text = once(files[key], "    // Set render target\n", """    struct FrameBindings {
        ID3D11DeviceContext* context;
        void Clear() {
            if (!context) return;
            ID3D11ShaderResourceView* empty[2] = {};
            context->PSSetShaderResources(0, 2, empty);
            context->OMSetRenderTargets(0, nullptr, nullptr);
            context = nullptr;
        }
        ~FrameBindings() { Clear(); }
    } bindings{m_pD3DRender->GetContext()};

    // Set render target
""")
    files[key] = once(text, "    m_pD3DRender->GetContext()->Flush();",
                      "    bindings.Clear();\n    m_pD3DRender->GetContext()->Flush();")


def nvenc(files):
    # Small hooks into the pinned wrapper. Keep the existing encode and unmap path.
    key = "NvEncoder.h"
    files[key] = once(files[key], "protected:\n    bool m_bMotionEstimationOnly", """public:
    bool PlumeDirectInput() const { return m_plumeDirectInput; }
    int32_t PlumeSubmissions() const { return m_iToSend; }

protected:
    bool m_plumeDirectInput = false;
    bool m_plumeOutputComplete = false;
    bool m_bMotionEstimationOnly""")
    key = "NvEncoder.cpp"
    text = once(files[key], "m_nvenc.nvEncRegisterAsyncEvent(m_hEncoder, &eventParams);",
                """const auto status = m_nvenc.nvEncRegisterAsyncEvent(m_hEncoder, &eventParams);
            if (m_plumeDirectInput && status != NV_ENC_SUCCESS)
            {
                if (m_vpCompletionEvent[i]) CloseHandle(m_vpCompletionEvent[i]);
                m_vpCompletionEvent[i] = nullptr;
                NVENC_THROW_ERROR("Direct completion event registration failed", status);
            }""")
    # A failed lock/unmap after the completion event must not cause the SDK destructor
    # to lock the same bitstream again. The normal unmap/unregister cleanup still runs.
    anchor = "    MapResources(bfrIdx);\n\n    NVENCSTATUS nvStatus = DoEncode("
    text = once(text, anchor, "    if (m_plumeDirectInput) m_plumeOutputComplete = false;\n" + anchor)
    text = once(text, "void NvEncoder::UnregisterInputResources()\n{",
                """void NvEncoder::UnregisterInputResources()
{
    if (m_plumeDirectInput && m_plumeOutputComplete)
        m_iGot = m_iToSend;""")
    anchor = "m_vMappedInputBuffers[bfrIdx] = mapInputResource.mappedResource;"
    text = once(text, anchor, anchor + """
    if (m_plumeDirectInput && (!mapInputResource.mappedResource ||
        mapInputResource.mappedBufferFmt != NV_ENC_BUFFER_FORMAT_ABGR))
        NVENC_THROW_ERROR("Unexpected direct mapping", NV_ENC_ERR_INVALID_PARAM);""")
    anchor = "        GetEncodedPacket(m_vBitstreamOutputBuffer, vPacket, true);"
    text = once(text, anchor, """        if (m_plumeDirectInput && nvStatus == NV_ENC_ERR_NEED_MORE_INPUT)
            NVENC_THROW_ERROR("Unexpected direct input delay", nvStatus);
""" + anchor)
    # A single-slot encoder cannot safely wait for another input to complete this output.
    text = once(text, "#ifdef DEBUG\n    WaitForSingleObject", """    if (m_plumeDirectInput)
    {
        if (WaitForSingleObject(m_vpCompletionEvent[iEvent], 2000) != WAIT_OBJECT_0)
            NVENC_THROW_ERROR("Direct completion event failed", NV_ENC_ERR_GENERIC);
        m_plumeOutputComplete = true;
        return;
    }
#ifdef DEBUG
    WaitForSingleObject""")
    text = once(text, "lockBitstreamData.doNotWait = false;",
                "lockBitstreamData.doNotWait = m_plumeDirectInput;")
    # Reconfigure memcpy'd the caller's temporary encodeConfig pointer.
    anchor = "        memcpy(&m_encodeConfig, pReconfigureParams->reInitEncodeParams.encodeConfig, sizeof(m_encodeConfig));"
    files[key] = once(text, anchor, anchor + "\n        m_initializeParams.encodeConfig = &m_encodeConfig;")

    # The stock allocator otherwise leaks unregistered raw textures on a failed retry.
    # Transfer one creation reference per successfully registered slot, just like DirectEncoder.
    key = "NvEncoderD3D11.cpp"
    text = once(files[key], "#include <D3D9Types.h>", "#include <D3D9Types.h>\n#include <wrl/client.h>")
    text = once(text, "        std::vector<void*> inputFrames;", """        auto& slots = count ? m_vReferenceFrames : m_vInputFrames;
        auto& handles = count ? m_vRegisteredResourcesForReference : m_vRegisteredResources;
        slots.reserve(numInputBuffers);
        handles.reserve(numInputBuffers);""")
    text = once(text, "ID3D11Texture2D *pInputTextures = NULL;",
                "Microsoft::WRL::ComPtr<ID3D11Texture2D> pInputTextures;")
    start = text.index("            inputFrames.push_back(")
    end = text.index("\n    }\n}", start)
    files[key] = text[:start] + """            RegisterInputResources({pInputTextures.Get()}, NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX,
                                   GetMaxEncodeWidth(), GetMaxEncodeHeight(), 0, GetPixelFormat(), count != 0);
            (void)pInputTextures.Detach();
        }""" + text[end:]

    key = "VideoEncoderNVENC.h"
    text = once(files[key], "    void Initialize();", """    void Initialize() override;
    void Initialize(ID3D11Texture2D* source);""")
    files[key] = once(text, "    void FillEncodeConfig(", """    NV_ENC_BUFFER_FORMAT m_inputFormat = NV_ENC_BUFFER_FORMAT_UNDEFINED;
    bool m_forceNextIdr = false;
    bool m_recovered = false;
    void OpenEncoder(ID3D11Texture2D* source);
    void EncodeOne(ID3D11Texture2D*, bool update, bool& idr, std::vector<std::vector<uint8_t>>&);
    bool EncodeWithFallback(ID3D11Texture2D*, bool& idr, std::vector<std::vector<uint8_t>>&);

    void FillEncodeConfig(""")

    key = "VideoEncoderNVENC.cpp"
    text = once(files[key], '#include "NvCodecUtils.h"',
                '#include "NvCodecUtils.h"\n#include "PlumeDirect.h"')
    start = text.index("void VideoEncoderNVENC::Initialize()")
    end = text.index("void VideoEncoderNVENC::Shutdown()", start)
    text = text[:start] + '#include "PlumeNvenc.inc"\n\n' + text[end:]
    text = once(text, """    if (m_NvNecoder)
        m_NvNecoder->EndEncode(vPacket);""", """    if (m_NvNecoder) {
        try {
            m_NvNecoder->EndEncode(vPacket);
        } catch (const NVENCException& e) {
            Warn("Plume GPU: NVENC shutdown drain failed (%d)", e.getErrorCode());
        }
    }""")
    start = text.index("    auto params = GetDynamicEncoderParams();")
    end = text.index("    for (std::vector<uint8_t>& packet : vPacket)", start)
    files[key] = text[:start] + """    std::vector<std::vector<uint8_t>> vPacket;
    if (!EncodeWithFallback(pTexture, insertIDR, vPacket)) return;

""" + text[end:]

    key = "CEncoder.cpp"
    files[key] = once(files[key], """        m_videoEncoder
            = std::make_shared<VideoEncoderNVENC>(d3dRender, encoderWidth, encoderHeight);
        m_videoEncoder->Initialize();""", """        auto nvenc = std::make_shared<VideoEncoderNVENC>(d3dRender, encoderWidth, encoderHeight);
        m_videoEncoder = nvenc;
        nvenc->Initialize(m_FrameRender->GetTexture().Get());""")

    for name in ("PlumeDirect.h", "PlumeNvenc.inc"):
        files[name] = (HERE / name).read_text(encoding="utf-8")


def apply(root: Path):
    root = Path(root).resolve(strict=True)
    if (root / ".git").exists() or not root.is_dir():
        raise ValueError("Expected a disposable source tree without .git")
    manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))
    if manifest.get("workspace", {}).get("package", {}).get("version") != "20.14.1":
        raise ValueError("Expected ALVR v20.14.1")
    base = root / WIN
    if base.resolve(strict=True) != base:
        raise ValueError("Expected an unpacked win32 directory")
    original = {}
    for name, digest in BASE.items():
        path = base / name
        if (path.resolve(strict=True) != path or not stat.S_ISREG(path.stat().st_mode)
                or path.stat().st_nlink != 1):
            raise ValueError(f"Not a standalone source file: {name}")
        content = path.read_text(encoding="utf-8")
        if hashlib.sha256(content.encode()).hexdigest() != digest:
            raise ValueError(f"Unexpected source or already applied: {name}")
        original[name] = content

    files = original.copy()
    ownership(files)
    nvenc(files)
    for name in files.keys() - original.keys():
        if (base / name).exists() or (base / name).is_symlink():
            raise ValueError(f"Companion file already exists: {name}")
    # Stage only after the full preflight. A failed validation writes nothing.
    with tempfile.TemporaryDirectory(dir=base) as tmp:
        changed = [name for name, text in files.items() if text != original.get(name)]
        for name in changed:
            stage = Path(tmp) / name
            stage.parent.mkdir(exist_ok=True, parents=True)
            stage.write_text(files[name], encoding="utf-8", newline="\n")
        for name in changed:
            (Path(tmp) / name).replace(base / name)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tree", type=Path, help="Unpacked, disposable ALVR v20.14.1 root")
    try:
        apply(parser.parse_args().tree)
    except (ValueError, OSError) as error:
        parser.error(str(error))
