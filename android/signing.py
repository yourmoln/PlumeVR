"""Local Windows debug signing. No access to Android Studio's keystore."""

import ctypes
from ctypes import wintypes
from pathlib import Path
import secrets
import subprocess
import tempfile


class Blob(ctypes.Structure):
    _fields_ = [("size", wintypes.DWORD), ("data", ctypes.c_void_p)]


def user_protect(data, decrypt=False):
    """Use Windows DPAPI in current-user scope without a UI prompt."""
    crypt32 = ctypes.WinDLL("crypt32", use_last_error=True)
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    transform = crypt32.CryptUnprotectData if decrypt else crypt32.CryptProtectData
    transform.argtypes = [ctypes.POINTER(Blob), ctypes.c_void_p, ctypes.c_void_p,
                          ctypes.c_void_p, ctypes.c_void_p, wintypes.DWORD, ctypes.POINTER(Blob)]
    transform.restype = wintypes.BOOL
    kernel32.LocalFree.argtypes = [ctypes.c_void_p]
    kernel32.LocalFree.restype = ctypes.c_void_p
    raw = ctypes.create_string_buffer(data)
    source = Blob(len(data), ctypes.addressof(raw))
    output = Blob()
    if not transform(ctypes.byref(source), None, None, None, None, 1, ctypes.byref(output)):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        return ctypes.string_at(output.data, output.size)
    finally:
        ctypes.memset(output.data, 0, output.size)
        kernel32.LocalFree(output.data)


def java_flags(work):
    home = work / "java-home"
    home.mkdir(exist_ok=True)
    (work / "tmp").mkdir(exist_ok=True)
    return [f"-Duser.home={home}", f"-Djava.io.tmpdir={work / 'tmp'}",
            "-Duser.language=en", "-Duser.country=US"]


def apksigner(jdk, tools, work, env, *args):
    return subprocess.check_output(
        [jdk / "bin/java.exe", *java_flags(work), "-jar", tools / "lib/apksigner.jar", *args],
        cwd=work, env=env, text=True)


def sign_debug(aligned, output, work, jdk, tools, env):
    # Only an encrypted, per-user blob persists in the private build directory.
    # JDK/apksigner read the passphrase from their own environment, never argv.
    key_folder = work / "signing"
    key_folder.mkdir(exist_ok=True)
    protected = key_folder / "plume-debug.dpapi"
    if protected.resolve() != work / "signing/plume-debug.dpapi":
        raise ValueError("Unexpected link in signing directory")
    with tempfile.TemporaryDirectory(dir=key_folder) as temp:
        key = Path(temp) / "local.p12"
        existing = protected.is_file()
        if existing:
            payload = user_protect(protected.read_bytes(), decrypt=True)
            password = payload[:64].decode("ascii")
            key.write_bytes(payload[64:])
        else:
            password = secrets.token_hex(32)
        child = dict(env, PLUME_DEBUG_PASS=password)
        if not existing:
            subprocess.run([
                jdk / "bin/keytool.exe", *["-J" + flag for flag in java_flags(work)],
                "-genkeypair", "-noprompt", "-keystore", key, "-storetype", "PKCS12",
                "-storepass:env", "PLUME_DEBUG_PASS", "-keypass:env", "PLUME_DEBUG_PASS",
                "-alias", "androiddebugkey", "-dname", "CN=Android Debug,O=Android,C=US",
                "-keyalg", "RSA", "-keysize", "2048", "-sigalg", "SHA256withRSA",
                "-validity", "10000",
            ], cwd=work, env=child, check=True)
            sealed = Path(temp) / "new.dpapi"
            sealed.write_bytes(user_protect(password.encode("ascii") + key.read_bytes()))
            sealed.rename(protected)
        apksigner(jdk, tools, work, child, "sign", "--ks", key, "--ks-type", "PKCS12",
                  "--ks-key-alias", "androiddebugkey", "--ks-pass", "env:PLUME_DEBUG_PASS",
                  "--key-pass", "env:PLUME_DEBUG_PASS", "--v1-signing-enabled", "false",
                  "--v2-signing-enabled", "true", "--v3-signing-enabled", "true",
                  "--v4-signing-enabled", "false", "--out", output, aligned)
