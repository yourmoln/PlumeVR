# PlumeVR SteamVR integration

`stream-steamvr` is the Windows x64 library used by the PlumeVR panel and CLI.
Its four synchronous functions take the absolute directory containing
`driver.vrdrivermanifest`. The caller supplies a trusted, verified PlumeVR
package. The upstream driver name stays `alvr_server` for ALVR v20.14.1.

| Function | Behavior |
| --- | --- |
| `status(root)` | Reads the configured runtime, registration, conflicting paths and a recent `vrserver.exe` snapshot. A missing OpenVR registry yields an empty registration and runtime. |
| `register(root)` | Checks the manifest and local x64 driver DLL. Appends the directory once and preserves unrelated entries in order. |
| `unregister(root)` | Removes only entries for this directory. It still works if the DLL is missing or another ALVR installation conflicts. The managed manifest must remain in place. |
| `launch(root)` | On an explicit user action, rechecks registration, runtime and process state, then asks `ShellExecuteW` to open `steam://rungameid/250820`. |

Call these functions off the paint or streaming thread. A status query reuses
the process-name snapshot for up to one second. Mutations and launch take a
fresh snapshot. The library never terminates processes. A successful launch
means Windows accepted the URL. Check `status(root)?.running` later to observe
the server.

## Registration and recovery

The registry is `openvr/openvrpaths.vrpath` beneath the current Windows
LocalAppData known folder. Only the first runtime entry is active. The library
checks for `bin/win64/vrserver.exe` there and never runs an executable named in
JSON. It refuses nonempty `VR_PATHREG_OVERRIDE` or `VR_OVERRIDE` to prevent
disagreement with ALVR or a separately running Steam instance.

Actual registration changes require SteamVR to be stopped. A temporary exclusive
lock serializes PlumeVR writers. The library stages a flushed file, rechecks
file identity and contents, and uses `ReplaceFileW` to keep the preceding file
as `openvrpaths.vrpath.PlumeVR.*.bak` beside the registry. It verifies both files
after replacement. In a race with an unrelated writer, inspect the reported
backup and current file before recovering. There is no automatic rollback or
backup pruning. No registration operation edits the SteamVR installation.

## Trust boundaries

- Supply the verified local driver root. Package provenance and integrity belong
  to the PlumeVR runtime packaging and installation steps. This library does
  not authenticate DLLs, Steam, or the Windows Steam URL association.
- Paths must use local drives. The library rejects network paths, directory
  junctions, hard-linked files, malformed registration data and redirects in
  the managed PlumeVR manifest.
- Existing drivers of other types can coexist with PlumeVR. Launch leaves their
  files and registrations unchanged. SteamVR controls whether they activate.
- `conflicts` reports duplicate or incompatible self registrations, drivers
  named `alvr_server` or `PlumeVR`, and other PlumeVR installations identified
  by their manifest, `runtime-manifest.json` and x64 ALVR driver DLL. These
  checks also cover SteamVR's built-in driver tree.
- A missing local drive, directory or driver manifest is skipped and its
  registration preserved. Status, registration and launch each check again
  in case the driver has returned.
- An existing unreadable, malformed or unsafe driver path has unknown identity.
  It stays out of `conflicts`. Registration and launch return a separate error
  identifying the path because a competing ALVR driver cannot be ruled out.
  The caller can still unregister its own driver.
- File handles protect the checked registry, manifests and managed driver DLL during
  dispatch. Steam starts asynchronously and can read files after those handles
  have closed.

## Offline verification

Run `cargo test --offline --locked` and
`cargo clippy --offline --locked --all-targets -- -D warnings` from this crate.
The tests use private temporary directories and an injected launch callback.
The process snapshot test is read-only. No test opens the real path registry,
loads a driver, or dispatches a Steam URL.
