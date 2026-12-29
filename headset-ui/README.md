# PlumeVR Quest lobby

This optional overlay localizes the native OpenXR lobby in a **source build**
of the ALVR v20.14.1 client for Quest 3 and 3S. It leaves the official APK,
PC software, discovery identifier, wire protocol and client core unchanged.
The original APK continues to show its own UI.

## Apply

From the PlumeVR root, pass an unpacked, disposable source tree at ALVR
commit `a9f6542fa507a841f40ab4f3fcb531427cd02550`.

```powershell
python -B headset-ui/apply.py $tree
```

The script checks the version and source anchors before writing. It accepts
LF and CRLF and is safe to run twice on the same copy. It rejects checkout
roots and linked write targets. It adds `plume_hud.rs` and `plume_android.rs`
under `alvr/client_openxr/src` and edits only these files in the copy.

- `alvr/client_openxr/src/lib.rs` coalesces events and defers updates until the lobby is visible.
- `alvr/client_openxr/src/lobby.rs` chooses the Android image or the English recovery path.
- `alvr/graphics/src/lobby.rs` shares one size-checked texture upload between both renderers.

The [Android builder](../android/README.md) accepts this script as an
`--overlay` entry point. A combined entry point can call both
`headset-ui/apply.py` and `receive/apply.py` on the same tree in either order.
The UI accepts both the upstream and PlumeVR-branded version headers.
Keep `Cargo.toml` and `Cargo.lock` unchanged when installing the overlay.

## What appears in the headset

The first Android system locale selects Simplified Chinese for `zh`,
Japanese for `ja` and English for every other language. For example,
`zh-TW` uses the Simplified Chinese catalog. The PC language is independent.
The client checks the locale on a changed notice and when resuming an
OpenXR session. Android supplies the permission dialogs.

The lobby shows the version, hostname, IPv4 address, pairing instructions,
connection progress, restart, disconnection, timeout and error states.
Pairing instructions use the PC action labels **Pair**, **配对** and
**ペアリング**. The client preserves the generated hostname for comparison.
An invalid header, IPv4 address or ambiguous hostname produces an error
without a pairing instruction. The accepted hostname is 1–24 ASCII letters,
digits, periods, hyphens or underscores. Stock Android generates four digits
followed by `.client`. Detailed connection errors stay in the client log.

## Rendering and cost

- Uses the existing `jni 0.21` dependency and framework `Resources`, `Paint`,
  `Canvas` and `Bitmap` APIs. The upstream minimum Android API 26 is sufficient.
  No extra OpenXR extensions, permissions, DEX, native libraries, network
  requests, font files or build steps are required.
- Android selects the locale-specific system fonts for both measurement and
  rasterization. Text is fitted per line. If a required non-ASCII glyph is
  missing, the whole notice uses English. On a JNI failure the pre-existing
  Ubuntu renderer receives short ASCII lines. Keep the upstream Ubuntu Font
  Licence in the APK notices.
- A change creates a 1024 × 640 software bitmap and copies 32 rows at a
  time into one transparent 1024 × 1024 RGBA8 image. Straight alpha matches
  the lobby shader's source blend. The bitmap is recycled after readback
  and the JNI local frame is released. Both eyes reuse the same texture.
- Only the latest pending message is needed. During a stream the renderer
  skips locale lookup, font checks, rasterization and HUD texture uploads.
  A stop without a new status clears a stale “Starting” notice.

## Offline checks

From the PlumeVR root, point the test at an **unmodified** ALVR v20.14.1
source. It reads that source and edits only temporary copies. The SDK
argument is optional and enables JNI descriptor checks with `javap`.

```powershell
python -B headset-ui/test.py ../ALVR
python -B headset-ui/test.py ../ALVR --android-jar "$env:ANDROID_HOME/platforms/android-36/android.jar"
```

These checks use Python, `rustc` and the standard library. They test the
actual upstream message constants and all 16 HUD event sites, language
selection, translation coverage, both branding headers, invalid input,
streaming deferral, resume, RGBA ordering and overlay safety.

For a hardware check, compare pairing details in Chinese, Japanese and
English and try one unsupported locale. Check each eye for clipped text and
missing glyphs, including over passthrough. Confirm the last connection
notice appears after a stream ends and the language refreshes after resuming.
Measure frame timing and system font coverage on the target OS before
making device performance claims.
