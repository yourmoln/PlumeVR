# PlumeVR protocol checks

This Windows x64 test streams synthetic stereo video from a real ALVR server
core to a separate process running the v20.14.1 client core. The client uses
the capability flags from the Quest 3 and 3S branch of ALVR OpenXR with small
synthetic views and refresh rates. Both processes run locally.

## Run

Use a Windows MSVC development shell with Rust 1.88.0, Python 3.11 or newer
and PyAV with libx264, libx265 and software H.264 and HEVC decoders. The tested
Python and PyAV versions are 3.12 and 19.1.0. The Cargo cache must already
contain the Windows dependencies in the upstream lockfile for the selected
crates, including settings-schema at 676185f. The runner works offline.

From the PlumeVR source root, point the two paths at the pristine upstream
tree and a dedicated scratch directory outside it. A source copy without Git
metadata works. Include Cargo.lock and the original OpenVR submodule header.

~~~powershell
$probe = @('.\compat\run.py', '--upstream', '..\ALVR', '--scratch', '..\compat-dev')
python -B @probe
python -B @probe --client-receive
python -B @probe --control --transport --status-cli
python -B @probe --control --transport --status-cli --client-receive
~~~

The commands cross two PC builds with two receivers. The first pair uses the
upstream PC data path. The second pair uses the PlumeVR control API and video
sender. Without `--client-receive`, the client always uses the upstream
stream receiver, including when the PC uses PlumeVR changes. This is the
reference for compatibility with an unmodified APK's protocol.

| Switch | PC process | Client process |
| --- | --- | --- |
| `--control` | PlumeVR control API | Unchanged |
| `--boot` | Production restart gate and persistence, enables `--control` | Same client process across restart |
| `--transport` | PlumeVR video sender | Unchanged |
| `--receive` | PlumeVR receiver for uplink packets | Unchanged |
| `--client-receive` | Unchanged | PlumeVR receiver for downlink packets |
| `--status-cli` | Enables `--control` and runs the CLI as a third process | Unchanged |

The runner applies the sibling
`control/overlay.py`, `transport/apply.py` and `receive/apply.py` scripts to
temporary sources, checks the chosen socket implementations and preserves
each executable before a second build can replace it. Neither process loads
the OpenVR driver or the C++ encoder. The JSON fields `server_overlays` and
`client_overlays` record the selection.

Each invocation defaults to TCP and UDP with both codecs. Use
`--mode udp --codec hevc` to select one case and `--repeat 2` to run each
case twice. Progress goes to stderr and the final JSON goes to stdout. Any
unexpected event, timeout, changed dependency, changed picture or failed
process fails the command. Only the Cargo target cache persists under the
scratch directory after a normal run. Set `$env:PLUMEVR_COMPAT_KEEP='1'`
to retain each private workspace, including its session files, binaries
and CLI snapshots. Use different scratch paths for concurrent commands.

## Production restart gate

The default test keeps a single server process so upstream behavior remains
available for comparison. With `--boot`, the runner applies the real
`control/overlay.py`, `boot/apply.py` and `boot/persistence.py` scripts on
the PC side. Include the original `alvr/server_openvr/src/lib.rs` in the
upstream tree. The runner checks its digest and applies the provider patch,
then excludes the native provider from the Cargo build.

~~~powershell
python -B @probe --boot --transport --status-cli --repeat 2
python -B @probe --boot --transport --status-cli --repeat 2 --client-receive
~~~

1. The first server initializes the actual file-backed session manager in
   its private working directory. The cached renderer starts at 800 by 900,
   60 Hz and the opposite codec from the requested one. The unchanged
   client protocol negotiates 320 by 192 per eye and 90 Hz.
2. The client must receive `Restarting` once and reopen its control listener.
   The runner waits for two passes through the production restart gate.
   It counts PC connection attempts and instruments the `StartStream` send
   site, including attempts on a socket the peer has already closed. The
   first process must make no further dial or stream attempt and emit no
   media socket or streaming events. Its API must report `restart=true`,
   a disconnected peer and no metrics.
3. The parent releases the first process to run `ServerCoreContext::restart`
   and its real destructor. The negotiated file must survive unchanged.
   After that process exits, a new server process opens the same session
   on the same ports. Only the first process seeds settings. The restored
   manager must agree with the saved session before starting the handshake.
4. The second server must connect once, send `StartStream` once, report
   `restart=false` and complete the full media checks. The renderer codec,
   client decoder configuration and decoded pictures must all agree. A
   second restart request fails the test. The JSON `boot` section records
   the pending status and both processes' stream attempts. The first process
   opens two control connections including the incompatible client. The
   second opens one. `failed_tcp_dials` separately counts upstream connection
   attempts that failed before a control socket opened. The harness prints
   the original error and never retries a failed test case.

With `--status-cli` all phases use the actual test session file. The CLI must
leave it byte-identical and reject the other installation. No HMD has been
activated, so the API must report `can_quit=false` and the CLI must report
`manual_exit=true`. During streaming, the CLI and API must agree on the
negotiated codec, per-eye dimensions, 90 Hz, bit depth, HDR and foveation.
The native encoder telemetry hook is absent, so NVENC input is `Unknown`
and the packet group limit can be null. The parent coordinates the two local
test processes. The test never asks SteamVR to start, stop or restart.

### Locked session regression

Every `--boot` media run adds one independent recovery case per selected
transport and codec. The commands above each produce four `lock_regressions`
and eight clean `runs`. The `--repeat` count applies to the clean cases.
All twelve include the incompatible greeting and full media checks.
`--negative-only` skips negotiation and the lock cases.

The first real negotiation starts with a writable, private session. After
the renderer mismatch is detected and before the production commit, the
server probe opens its own `session.json` with Windows `FILE_SHARE_READ`.
Reads remain possible, but atomic replacement must fail. The test requires
one handshake error with Windows code 5 or 32 while the handle is held.
It checks the original file bytes, the live renderer, the absence of a
staging file, and both control endpoints. The CLI must agree when enabled.

| Observation | File locked | Retry after unlock | Restored process |
| --- | --- | --- | --- |
| `save_failed` | true | false | false |
| `restart` | false | true | false |
| Peer | Disconnected | Disconnected | Streaming |
| Stream samples | 0 | 0 | 12 |

The same client core pauses just before reopening its listener so the
parent can inspect the failed save. The server may time out dialing during
this interval. These attempts appear in `failed_tcp_dials`. After the
handle closes, the same server and client must renegotiate successfully.
Only this retry may send `Restarting`. The first server opens three control
connections including the incompatible greeting and never attempts
`StartStream`. The second server must reload the negotiated session and
stream on its first connection. The report records the failure in
`boot.locked`, the successful retry in `boot.pending` and the live stream
in `control`. This covers a temporary Windows sharing conflict on the
destination file. It does not simulate a full disk or a read-only volume.

## Investigate a failed rejection

Run only the initial TCP control exchange with fresh process pairs and ports.
For example, from the same shell as above, use
`python -B @probe --negative-only --repeat 100`. Overlay selection still
works. Leave out `--mode`, `--codec` and `--status-cli` since there is no
media stream. A successful result reports `rejection_checks` and an empty
`runs` array. The first failure stops the run. There is no automatic retry.

The PC announces that it has entered the greeting read via a pipe. This
only coordinates the synthetic incompatible client. The client sends
ordinary v20.14.1 capabilities with a one-bit change to the protocol ID.
The harness checks the two IDs in the actual server warning before proceeding
to the good handshake. During Windows loopback stress runs, a client-side
10053 sometimes coincided with server error 10054 before the PC could read
the greeting. Such a connection abort fails the test even if the socket
appears closed. Preserve stderr for diagnosis. A reset alone cannot establish
that the server checked the protocol.

## CLI status

Use `--status-cli` with a complete PlumeVR checkout and the Cargo dependencies
from its own lockfile already cached. The runner builds the current
`plume` binary from a fresh source copy with only the SteamVR integration
crate replaced. Its temporary implementation reports a running, registered
installation and rejects launch, registration and removal. Empty driver
placeholders satisfy file checks. The CLI reads a private session snapshot
with the live test port. Both the production CLI parser and HTTP client run.

While streaming, `plume --root <other-directory> status` must report offline
with no clients or metrics for a second installation on the very same port.
Then `plume status` next to the test session must report the streaming peer,
codec, preferred rate, restart flag and 12 live samples. The preferred rate
of 89 Hz in the session differs from the negotiated 90 Hz. Both session
snapshots must remain byte-identical. A real installation and an installed
CLI are unnecessary.

## What a pass means

1. The runner checks the source fingerprint for ALVR v20.14.1 at
   `a9f6542fa507a841f40ab4f3fcb531427cd02550`, normalizing CRLF. It creates
   a temporary workspace, checks resolved package versions, sources and
   checksums against the upstream lockfile, then builds frozen with two jobs.
2. A synthetic client with an incorrect protocol ID must receive a TCP close
   without any stream configuration. The server must also report that the
   protocol IDs differ exactly once. The upstream framed receive API can
   report both EOF and a timeout as a retry. This negative check reads one
   byte directly and requires EOF or a reset. Unexpected data and timeouts
   fail. Server diagnostics include the upstream greeting timeout branch.
   The genuine client core then negotiates a stream. The first settings
   change produces `Restarting`. Without `--boot`, the probe suppresses the
   external restart and keeps the updated configuration in memory. In both
   modes a fresh successful handshake is required.
   The client checks both the negotiated view of 320 by 192 pixels per eye
   and the choice of 90 Hz from 72, 90 and 120 Hz for an 89 Hz preference.
3. One priming IDR arrives before a decoder exists. As in ALVR OpenXR, the
   probe installs a decoder callback only after getting `DecoderConfig`.
   Installing it sends a second `RequestIdr`. The test requires matching
   parameter sets on each request. H.264 uses SPS and PPS. HEVC adds VPS.
4. Thirteen pose samples carry distinct positions, rotations and nanosecond
   timestamps. The server checks each pose and reuses its timestamp for a
   fragmented video access unit. The client checks all 13 payloads byte for
   byte. At zero-based index 6 its callback deliberately returns false. The
   resulting third `RequestIdr` must reach the server before recovery at
   index 7. Both tracked IDRs, at indices 0 and 7, must span multiple shards.
5. A software decoder consumes the received configuration and access units,
   skipping the deliberately rejected one. It keeps the same decoder across
   identical configuration events. Each of the 12 decoded YUV pictures must
   match the corresponding picture from an independent decode of the complete
   original stream. Only after verification does the client report decode,
   composition and submission. The server requires 12 statistics feedback
   events. The test also checks stereo view parameters, battery data and a
   final haptics packet before clean disconnect.
6. With `--control` the test checks live streaming state, session isolation,
   restart notification and 12 frame intervals through the local PlumeVR API.
   Requests missing `X-ALVR` must return 400 and requests with a browser
   `Origin` must return 403. An intentional delay opens the upstream
   500 ms statistics window. These values are unsuitable for benchmarking.

## Host implementation notes

- The headset listens for the initial TCP connection. The PC initiates it.
  Keep the control channel on TCP even for UDP streaming. The PC waits for
  `StreamReady` after `StartStream` before it opens the media socket.
- Use `alvr_common::protocol_id_u64()` and the upstream capability decoder.
  The release protocol string is `20`. Negative entries in the legacy
  refresh-rate array encode JSON bytes. Only the positive rates in this
  fixture are refresh-rate choices.
- Upstream adds four bytes to the configured packet size for v20 compatibility.
  With the default 1400, each shard can be 1404 bytes, including its 18-byte
  big-endian prefix. The video header is bincode and occurs only in shard zero.
  The length field excludes its own four bytes.
- `set_video_config_nals` caches parameter sets. A remote `RequestIdr` makes
  the server resend them on the control channel and raise a separate encoder
  event. Waiting for the first request before transmitting anything can stall
  startup. Identical decoder configurations should keep the current decoder.
- Echo the actual tracking sample timestamp in the video header. The client
  uses it to find the predicted head pose and both cores use it to associate
  statistics with the correct frame.

## Isolation and limits

The harness copies only selected crates and build inputs to scratch. The
test overlay replaces client storage, desktop logging setup, discovery,
microphone capability probing and nonessential graphics bindings. The
server uses one explicit synthetic peer in a private session. Only
`--boot` enables the server's on-disk session manager. Discovery,
automatic trust, ADB, scripts, recording, audio and external tracking sinks
are disabled. The baseline has no HTTP listener. In the control build an
additional guard allows only GET requests for the two PlumeVR read endpoints.

The client listens on 127.0.0.2. The server dials from 127.0.0.1. Ports are
chosen from the dynamic range for each case. Both ends check the transport
at socket setup. Upstream treats a loopback peer as wired and forces TCP
even with UDP in the session. The UDP case overrides that one classification
and binds the same UDP port on distinct loopback addresses. The real control
channel remains TCP. The original client handles decoder callbacks, tracking
and statistics in both cases. Only `--client-receive` replaces its packet
reader and reassembly.

This is a protocol integration test. It does not run an APK, Android
MediaCodec, OpenXR, SteamVR, NVENC, Wi-Fi discovery or a physical headset.
It cannot establish Quest 3/3S hardware compatibility, RTX 3080 throughput,
motion-to-photon latency, frame pacing or resilience to wireless loss. The
reported refresh rate is a negotiated value. All tracking and presentation
inputs are synthetic. Codec versions can change the generated byte counts
and hashes, so each run builds its own reference pictures.
