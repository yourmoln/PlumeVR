"""Offline overlay, native build and optional short hardware checks. Python 3.11+."""

import argparse
import hashlib
import io
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

GPU = Path(__file__).resolve().parents[1]
PC = GPU.parent
ALVR = "a9f6542fa507a841f40ab4f3fcb531427cd02550"
OPENVR = "4c85abcb7f7f1f02adaf3812018c99fc593bc341"
CPP = Path("alvr/server_openvr/cpp")
WIN = CPP / "platform/win32"
SOURCES = [
    WIN / name for name in (
        "NvEncoder.cpp", "NvEncoderD3D11.cpp", "VideoEncoderNVENC.cpp",
        "CEncoder.cpp", "FrameRender.cpp", "FFR.cpp", "shared/d3drender.cpp",
        "d3d-render-utils/RenderUtils.cpp", "d3d-render-utils/RenderPipeline.cpp",
        "d3d-render-utils/RenderPipelineYUV.cpp", "OvrDirectModeComponent.cpp",
    )
] + [CPP / "alvr_server" / name for name in ("NalParsing.cpp", "Settings.cpp", "IDRScheduler.cpp")]


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def archive(repo, dest, revision, *paths):
    cmd = ["git", "--no-optional-locks", "-c", "core.autocrlf=false", "-C", repo]
    require(subprocess.check_output(cmd + ["rev-parse", "HEAD"], text=True).strip() == revision,
            f"Unexpected pinned revision in {repo.name}")
    data = subprocess.check_output(cmd + ["archive", "--format=tar", revision, *paths])
    with tarfile.open(fileobj=io.BytesIO(data)) as tar:
        for entry in tar:
            if entry.isdir():
                continue
            path = (dest / entry.name).resolve()
            require(entry.isfile() and path.is_relative_to(dest), "Unexpected archive member")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(tar.extractfile(entry).read())


def prepare(repo, tree):
    archive(repo, tree, ALVR, "Cargo.toml", "Cargo.lock", CPP, "alvr/audio/src/lib.rs")
    archive(repo / "openvr", tree / "openvr", OPENVR, "headers")


def backports(tree):
    subprocess.run([sys.executable, "-B", "-c",
                    "import backports,sys,pathlib; backports.apply(pathlib.Path(sys.argv[1]))", tree],
                   cwd=PC / "control", check=True)


def apply(tree):
    subprocess.run([sys.executable, "-B", GPU / "apply.py", tree], cwd=tree, check=True)


def snapshot(tree):
    return {p.relative_to(tree): hashlib.sha256(p.read_bytes()).digest()
            for p in tree.rglob("*") if p.is_file()}


def reject(tree):
    before = snapshot(tree)
    result = subprocess.run([sys.executable, "-B", GPU / "apply.py", tree], cwd=tree,
                            capture_output=True, check=False)
    require(result.returncode == 2 and before == snapshot(tree), "Failed preflight wrote files")


def verify_overlay(repo, root):
    tree = root / "product"
    prepare(repo, tree)
    other = root / "reverse"
    shutil.copytree(tree, other)
    (other / ".git").mkdir()
    reject(other)
    (other / ".git").rmdir()
    for path in (other / "Cargo.toml", other / WIN / "shared/d3drender.h"):
        original = path.read_bytes()
        path.write_bytes(original.replace(b"20.14.1", b"20.14.2") if path.name == "Cargo.toml"
                         else original + b"\n// unsupported\n")
        reject(other)
        path.write_bytes(original)
    flag = other / WIN / "PlumeDirect.h"
    flag.write_text("do not replace", encoding="utf-8")
    reject(other)
    flag.unlink()
    target = other / WIN / "FrameRender.cpp"
    target.write_bytes(target.read_bytes().replace(b"\n", b"\r\n"))
    apply(other)
    backports(other)
    backports(tree)
    before = snapshot(tree)
    apply(tree)
    after = snapshot(tree)
    require(all(path.is_relative_to(WIN) for path in before.keys() | after.keys()
                if before.get(path) != after.get(path)), "Edits outside the Windows GPU subtree")
    require(snapshot(other) == after, "Backport order changed the result")
    reject(tree)
    print("PASS overlay, backports in both orders, CRLF, invalid inputs and repeat rejection", flush=True)
    return tree


def combined(repo, root):
    """Exercise the host's current coordinator when it includes GPU and telemetry."""
    tree = root / "combined"
    archive(repo, tree, ALVR, "Cargo.toml", "Cargo.lock", "alvr")
    archive(repo / "openvr", tree / "openvr", OPENVR, "headers")
    env = dict(os.environ, PYTHONDONTWRITEBYTECODE="1", TMP=str(root), TEMP=str(root))
    subprocess.run([sys.executable, "-B", PC / "apply.py", tree], cwd=tree, env=env, check=True)
    require((tree / WIN / "PlumeDirect.h").is_file(), "Host coordinator did not apply the GPU overlay")
    print("PASS current host coordinator on a clean tree", flush=True)
    return tree


def environment(root, sdk):
    env = dict(os.environ, TMP=str(root), TEMP=str(root))
    if sdk:
        # Optional local, unpacked Microsoft.Windows.SDK.CPP + .x64 NuGet pair.
        # A normal x64 Developer PowerShell needs neither this option nor vswhere.
        vswhere = Path(env["PROGRAMFILES(X86)"]) / "Microsoft Visual Studio/Installer/vswhere.exe"
        install = subprocess.check_output([vswhere, "-latest", "-products", "*", "-requires",
                                           "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                                           "-property", "installationPath"], text=True).strip()
        require(install, "x64 MSVC installation missing")
        vc = sorted((Path(install) / "VC/Tools/MSVC").glob("*/bin/Hostx64/x64/cl.exe"))[-1].parents[3]
        inc = sorted((sdk / "microsoft.windows.sdk.cpp/c/Include").glob("*/um/Windows.h"))[-1].parents[1]
        lib = sdk / "microsoft.windows.sdk.cpp.x64/c"
        env["PATH"] = str(vc / "bin/Hostx64/x64") + os.pathsep + env["PATH"]
        env["INCLUDE"] = os.pathsep.join(map(str, [vc / "include", *(
            inc / name for name in ("ucrt", "shared", "um", "winrt", "cppwinrt"))]))
        env["LIB"] = os.pathsep.join(map(str, [vc / "lib/x64", lib / "um/x64", lib / "ucrt/x64"]))
    return env


def compile_objects(tree, env, sources=SOURCES, extra=()):
    cl = shutil.which("cl.exe", path=env["PATH"])
    require(cl, "Use x64 Developer PowerShell or supply --sdk")
    flags = ["/nologo", "/c", "/std:c++17", "/permissive-", "/EHsc", "/utf-8", "/O2", "/Gy",
             "/MD", "/MP2", "/wd4068", "/DNDEBUG", "/DNOMINMAX", "/D_WINSOCKAPI_", "/D_MBCS",
             "/Iopenvr/headers", f"/I{CPP}", f"/I{WIN}"]
    subprocess.run([cl, *flags, *extra, *sources], cwd=tree, env=env, check=True, timeout=180)
    print(f"PASS compiled {len(sources)} translation units", flush=True)


def fixture(tree):
    (tree / "临时驱动 甲").mkdir(exist_ok=True)
    (tree / "临时驱动 乙").mkdir(exist_ok=True)
    (tree / "临时驱动 甲/plume-direct-nvenc.flag").touch()
    (tree / "folder/plume-direct-nvenc.flag").mkdir(parents=True, exist_ok=True)
    # A CWD decoy must never opt a different driver in.
    (tree / "plume-direct-nvenc.flag").touch()


def replace(text, old, new):
    require(text.count(old) == 1, f"Unknown fixture source: {old}")
    return text.replace(old, new)


def build_probe(tree, env, kind):
    fixture(tree)
    shutil.copyfile(GPU / "tests/probe.cpp", tree / "probe.cpp")
    # Compile the real product unchanged first. Only the harness skips priority changes.
    frame = (tree / WIN / "FrameRender.cpp").read_text(encoding="utf8")
    frame = replace(frame, "FrameRender::SetGpuPriority(m_pD3DRender->GetDevice());",
                    "// No process or driver priority changes in a test.")
    (tree / "TestRender.cpp").write_text(frame, encoding="utf8")
    units = [Path("probe.cpp"), Path("TestRender.cpp")]
    objects = [p.stem + ".obj" for p in SOURCES
               if p.stem not in ("FrameRender", "CEncoder", "OvrDirectModeComponent")]
    flags = []
    include = tree / WIN / "PlumeNvenc.inc"
    if include.exists() and "plume_nvenc_mode(" in include.read_text(encoding="utf8"):
        flags.append("/DCHECK_TELEMETRY")
    if kind == "stock":
        flags.append("/DSTOCK")
    elif kind == "faults":
        flags.append("/DFAULTS")
        inject_faults(tree)
        units.append(Path("TestFaults.cpp"))
        objects.remove("NvEncoder.obj")
    compile_objects(tree, env, units, flags)
    link = shutil.which("link.exe", path=env["PATH"])
    subprocess.run([link, "/NOLOGO", "/OPT:REF", f"/OUT:{kind}.exe", *objects,
                    *(p.stem + ".obj" for p in units), "advapi32.lib", "user32.lib",
                    "d3d11.lib", "dxgi.lib", "gdi32.lib"],
                   cwd=tree, env=env, check=True, timeout=60)


def execute(tree, env, kind, gpu):
    subprocess.run([tree / f"{kind}.exe", "--gpu" if gpu else "--guards"],
                   env=env, cwd=tree, check=True, timeout=20)


def inject_faults(tree):
    # Test-only edits to a separate translation unit. All allocation, mapping, encoding,
    # reconfiguration, destruction and retry calls still use the real hardware and wrapper.
    text = (tree / WIN / "NvEncoder.cpp").read_text(encoding="utf8")
    text = """extern bool Inject(const char*);
extern void Observe(bool, void*, unsigned, unsigned);
""" + text
    for token, name in [
        ("NVENC_API_CALL(m_nvenc.nvEncRegisterResource(", "register"),
        ("NVENC_API_CALL(m_nvenc.nvEncReconfigureEncoder(", "reconfigure"),
    ]:
        text = replace(text, token,
                       f'if (m_plumeDirectInput && Inject("{name}")) '
                       'NVENC_THROW_ERROR("fixture", NV_ENC_ERR_GENERIC);\n    ' + token)
    token = "const auto status = m_nvenc.nvEncRegisterAsyncEvent("
    text = replace(text, token, """const auto status = m_plumeDirectInput && Inject("event")
                ? NV_ENC_ERR_INVALID_EVENT : m_nvenc.nvEncRegisterAsyncEvent(""")
    token = "mapInputResource.registeredResource = m_vRegisteredResources[bfrIdx];"
    text = replace(text, token, token + """
    if (m_plumeDirectInput && (Inject("first-map") || Inject("map") || Inject("late-map")))
        NVENC_THROW_ERROR("fixture", NV_ENC_ERR_MAP_FAILED);""")
    token = "m_vMappedInputBuffers[bfrIdx] = mapInputResource.mappedResource;"
    text = replace(text, token, token + """
    if (m_plumeDirectInput && Inject("format"))
        mapInputResource.mappedBufferFmt = NV_ENC_BUFFER_FORMAT_NV12;""")
    token = "NVENCSTATUS nvStatus = DoEncode("
    text = replace(text, token, """Observe(m_plumeDirectInput, m_vInputFrames[bfrIdx].inputPtr,
            m_encodeConfig.rcParams.averageBitRate, m_initializeParams.frameRateNum);
    """ + token)
    token = "if (m_plumeDirectInput && nvStatus == NV_ENC_ERR_NEED_MORE_INPUT)"
    text = replace(text, token, """if (m_plumeDirectInput && Inject("delay")) nvStatus = NV_ENC_ERR_NEED_MORE_INPUT;
        if (m_plumeDirectInput && (Inject("accepted") || Inject("first-accepted")))
            NVENC_THROW_ERROR("fixture", NV_ENC_ERR_GENERIC);
        """ + token)
    for token, name in [
        ("NVENC_API_CALL(m_nvenc.nvEncLockBitstream(", "lock"),
        ("NVENC_API_CALL(m_nvenc.nvEncUnmapInputResource(m_hEncoder, m_vMappedInputBuffers[", "unmap"),
    ]:
        text = replace(text, token,
                       f'if (m_plumeDirectInput && Inject("{name}")) '
                       'NVENC_THROW_ERROR("fixture", NV_ENC_ERR_GENERIC);\n            ' + token)
    (tree / "TestFaults.cpp").write_text(text, encoding="utf8")


def surfaces(root, env):
    shutil.copyfile(GPU / "tests/surfaces.cpp", root / "surfaces.cpp")
    compile_objects(root, env, [Path("surfaces.cpp")])
    link = shutil.which("link.exe", path=env["PATH"])
    subprocess.run([link, "/NOLOGO", "/OUT:surfaces.exe", "surfaces.obj"],
                   cwd=root, env=env, check=True, timeout=30)
    for case in ("ownership", "balanced", "quality", "full"):
        subprocess.run([root / "surfaces.exe", case], cwd=root, env=env, check=True, timeout=8)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, default=PC.parent / "ALVR")
    parser.add_argument("--work-dir", type=Path, required=True, help="Scratch parent for a temporary tree")
    parser.add_argument("--sdk", type=Path, help="Optional parent of the unpacked SDK NuGet pair")
    parser.add_argument("--integrated", action="store_true", help="Also use the current PC coordinator")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--compile", action="store_true", help="Compile native code and run CPU guards")
    group.add_argument("--gpu", action="store_true", help="Also compare on an RTX 3080")
    group.add_argument("--surfaces", action="store_true", help="Only standalone D3D11 probes, no ALVR required")
    args = parser.parse_args()
    if args.surfaces and args.integrated:
        parser.error("--surfaces does not load a host tree")
    source = args.source.resolve()
    scratch = args.work_dir.resolve()
    require(not scratch.is_relative_to(source) and not scratch.is_relative_to(PC),
            "Use scratch storage outside both repositories")
    scratch.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(prefix="gpu-", dir=scratch) as temp:
        root = Path(temp)
        sdk = args.sdk.resolve() if args.sdk else None
        if args.surfaces:
            surfaces(root, environment(root, sdk))
            return
        tree = verify_overlay(source, root)
        if args.integrated:
            tree = combined(source, root)
        if not (args.compile or args.gpu):
            return
        env = environment(root, sdk)
        compile_objects(tree, env)
        build_probe(tree, env, "product")
        execute(tree, env, "product", args.gpu)
        if not args.gpu:
            return
        stock = root / "stock"
        prepare(source, stock)
        compile_objects(stock, env, [p for p in SOURCES
                                     if p.stem not in ("CEncoder", "OvrDirectModeComponent", "FrameRender")])
        build_probe(stock, env, "stock")
        execute(stock, env, "stock", True)
        reference = (stock / "capture.bin").read_bytes()
        require(reference and reference == (tree / "capture.bin").read_bytes(),
                "Stock vs overlay capture mismatch")
        print("PASS stock vs copy vs direct, SHA-256", hashlib.sha256(reference).hexdigest(), flush=True)
        build_probe(tree, env, "faults")
        execute(tree, env, "faults", True)


if __name__ == "__main__":
    main()
