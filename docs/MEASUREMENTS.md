# What we measured

[Back to PlumeVR](../README.md) · [Build and test](BUILD.md) · [Sender data](data/sender.csv) · [Fallback data](data/fallback.csv) · [Receiver data](data/receiver.csv) · [NVENC data](data/nvenc.csv)

**Scope of the Alpha 1 tests.** These are local experiments on Windows 11 x64 with a Ryzen 7 7800X3D, 32 GiB RAM, an RTX 3080 10 GiB, driver 617.14 and Rust 1.88.0. The reference is [ALVR v20.14.1](https://github.com/alvr-org/ALVR/tree/a9f6542fa507a841f40ab4f3fcb531427cd02550). A Quest over Wi-Fi, motion-to-photon latency, full SteamVR memory use and sustained game frame rates still need measurement. The numbers below describe different parts of the pipeline. Adding the percentages or subtracting the times from a game's frame time would be misleading.

## Windows video sender

One stock receiver checked every payload. We timed packet construction and sending on the sending thread. Variable-length encoded payloads approximate 90 Hz, including larger keyframes, with no real-time pacing. The socket uses IPv4 loopback with packet size setting 1400. Windows accepted groups of up to 32 datagrams. There was no fallback in the Auto arm.

| Nominal Mbps | ALVR cycles/frame | Auto cycles/frame | Change | ALVR send P95 | Auto send P95 |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 30 | 1,199,653 | 671,660 | −44.0% | 0.4394 ms | 0.2647 ms |
| 100 | 3,955,881 | 1,963,675 | −50.4% | 1.3352 ms | 0.6991 ms |
| 200 | 7,772,434 | 3,712,179 | −52.2% | 2.6220 ms | 1.2644 ms |

Each row compares medians of six runs, with 30 warm-up and 180 measured frames per arm per run. We used all six orders of the three arms, including Individual. The CSV records each run's mean thread cycles and nearest-rank 95th percentile of elapsed time. Thread cycles do not measure total system CPU or work deferred to the network stack. Real adapters and access points may behave differently. Grouped sends can change burst timing.

**Individual UDP.** The larger follow-up used two sets of 30 alternating AB/BA pairs per rate. At 100 Mbps the median paired changes versus ALVR were about +0.36% in cycles and +0.02% in send P95. At 200 Mbps they were +0.32% and +2.49%. This path is a compatibility option. There is no consistent speed advantage in these samples. Paired ratios use each run's baseline, so they differ from ratios of aggregate medians.

## When latency reports stop

The reference controller stores a timestamp and byte count per encoded frame. If reports are absent or all estimated network latencies saturate to zero, the matching queue can grow for the lifetime of the connection. PlumeVR evicts the oldest record after 4,096 unmatched entries. If a report for an evicted frame arrives, it cannot consume newer records. An expired size is unavailable for bitrate matching. Decoder overload protection still runs for a nonzero network latency.

The [feedback tests](../control/test_feedback.rs) simulated an hour of frame submissions with either absent reports or zero network latency. The table shows the reserved element storage of the queue, computed from its actual capacity and 24-byte element size on Windows x64. The test generated events in a loop without waiting an hour. These savings apply to a prolonged feedback outage.

| Simulated Hz | Submitted frames | ALVR queue | PlumeVR queue |
| ---: | ---: | ---: | ---: |
| 72 | 259,200 | 6 MiB | 96 KiB |
| 90 | 324,000 | 12 MiB | 96 KiB |
| 120 | 432,000 | 12 MiB | 96 KiB |

The original and patched controllers returned identical requested bitrates and frame rates for 20,000 constant and 20,000 adaptive decisions, with missed and reordered reports. The test forces updates to avoid wall-clock effects. Both controllers matched on receipt of the most recent valid feedback after each gap. Sustained lags beyond the cap can change which samples are available. This cap only removes timing metadata.

## Client fragment reassembly

These Windows loopback tests use the same Rust receiver code as the optional APK. Six timing runs and two allocation runs per arm use 120 measured frames each. The allocator counter covers calls on the measured thread after warm-up.

| Payload | ALVR cycles/frame | PlumeVR cycles/frame | ALVR receive P95 | PlumeVR receive P95 |
| ---: | ---: | ---: | ---: | ---: |
| 40,000 B | 203,480 | 79,216 | 0.0671 ms | 0.0238 ms |
| 140,000 B | 747,604 | 253,759 | 0.2456 ms | 0.0829 ms |
| 280,000 B | 1,516,415 | 510,344 | 0.4843 ms | 0.1822 ms |
| 900,000 B | 5,042,940 | 2,014,831 | 1.5508 ms | 0.6233 ms |

For 140,000 B frames the measured cycles fell 66.1%. The local Rust allocator saw 1.0667 allocations/frame on the reference path and zero in all 960 measured PlumeVR allocation samples. A larger frame or a new slot can still allocate. Buffers retain their high-water size. The [receiver](../receive) limits a reassembled frame including its serialized header to 16 MiB and 32,768 fragments. Larger frames are rejected. Quest ARM64 timing, memory, power and thermals are unknown.

## Protocol and restart checks

The [loopback harness](../compat) exercised real server and client cores in separate Windows processes. We used both the reference receiver and the optional reassembly changes. Each combination of TCP or UDP with H.264 or HEVC ran twice per client. An extra run per combination locked the private session file during negotiation. These 16 ordinary sessions and 8 fault-injection sessions each used one persistent client and two consecutive server processes.

Each locked case kept the file unchanged, rolled back the settings, reported a failed save and announced no restart while locked. The handshake succeeded after unlocking, announced one restart and loaded the negotiated settings in the next process. The control loop can time out dialing during the deliberate pause. The harness reports these attempts separately from completed connections. Earlier stress tests also saw occasional Windows connection resets in the incompatible-version check. A reset alone is a failure. All 24 final cases verified an actual protocol rejection.

At 320×192 per eye the software codec fixtures sent 312 video access units. The harness deliberately rejected one per case and requested an IDR. All 288 expected decoded pictures matched their reference. This exercises restart and recovery with synthetic tracking, control and local transport. The harness substitutes the SteamVR integration and uses software decoders on the PC.

## Image checks and memory

- [Transport tests](../transport) compare the bytes of each datagram and the reassembled NAL, including boundaries, reordered inputs, failures, media sharing and late or missing fragments. The encoder settings do not change when selecting the UDP path.
- The [hardware test](../gpu) exercised the real Windows renderer and NVENC on 80 synthetic frames. Stock, standard copy and direct input produced identical configuration NALs, video payloads, timestamps and IDR flags. Ten eight-frame cases covered H.264 and HEVC, foveation, rate changes and selected color correction settings. These fixtures use small 320×192 or 384×192 outputs. Sixteen eligibility and recovery cases also passed.
- Direct NVENC input is **off by default**. The measurements below compare the two PlumeVR paths on the same GPU.
- On [six starts](data/panel.csv) of the packaged controller's hidden `check-ui` diagnostic, working set was 17.07–17.68 MiB and private bytes 5.52–5.80 MiB. With SteamVR stopped and no registered PlumeVR driver, the median was 17.14 MiB working set and 5.55 MiB private. After a 1.7-second warm-up, two process samples roughly 3.97 seconds apart showed no increase in CPU time at the timer's resolution. This short test excludes driver, game, compositor and active polling. The panel can exit while streaming.
- The [panel, profiles and registration tests](BUILD.md) cover 66 Rust cases. The preview renderer checked 105 layouts at each of 9 scales from 65% to 300% across three languages, with zero detected text overflows using the installed fonts. Preview readings are fixtures. The package checks run in a temporary location. No user driver was registered for the tests.

### NVENC input and process-local VRAM

The [off-screen test](../gpu/tests/scale) used real D3D11, stereo composition, fixed foveated encoding (FFR) and NVENC. Each row holds the picture settings constant. Only the input path changes. Copy uses a separate texture. Direct registers the final render target. Both modes kept the same codec, pixel format, shaders, preset, rate requests and IDR positions. All four fixtures used square eye images, 8-bit SDR and the FFR settings in the new-session template. Actual headset negotiation can change both dimensions and settings.

| Profile | Codec and target | Eye width | After FFR | Copy MiB | Direct MiB | Saved MiB | Change |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| New session | H.264 P1 · 72 Hz | 2144 | 2560×1120 | 241.555 | 230.305 | 11.250 | −4.66% |
| Lite | H.264 P1 · 72 Hz | 1536 | 1856×800 | 106.348 | 99.973 | 6.375 | −5.99% |
| Balanced | HEVC P3 · 90 Hz | 1856 | 2176×960 | 128.297 | 119.797 | 8.500 | −6.63% |
| Quality | HEVC P3 · 90 Hz | 2144 | 2560×1120 | 166.281 | 155.031 | 11.250 | −6.77% |

These are process-local DXGI CurrentUsage medians for the last 64 of 96 synthetic frames. The [CSV](data/nvenc.csv) contains 104 process summaries from two completed runs per profile. Each run measured separate copy, direct, direct and copy processes in that order. All four paired differences per profile agreed, both directly and after subtracting device baselines. In these 32 longer processes the local samples were flat throughout the final 64 frames. Shared GPU memory (NON_LOCAL) varied by up to 4.172 MiB across process medians within a profile. We found no consistent system memory saving from Direct.

**Warm-up matters.** In a separate eight-frame comparison the default H.264 copy median was 176.961 MiB. A first extended test crossed its 224 MiB stop threshold at frame 18 and exited. A diagnostic run limit of 384 MiB allowed the retained new-session tests to reach 241.555 MiB on Copy. The 11.250 MiB difference held across both windows. Readback, pilot and encoder-only processes are excluded from the table. The 2176×960 RGBA payload is 7.969 MiB. An allocation and its logical payload need not be the same size.

**Reproduction.** The published harness tightens the extended new-session stop threshold to 248 MiB, reserves 68 MiB above the short peak and requires at least 6 GiB free. These are sampled guards. The archived measurements predate this change and the new source digests. We rechecked their counters and plateau criteria offline. All observed peaks were below the new thresholds. The CSV records the newly computed assessment for each extended process. A fresh hardware run on another driver may stop earlier. See [instructions](../gpu/tests/scale) for the individual settings.

**Image checks.** For each profile the 96-frame captures matched byte for byte across both paths and both runs, including configuration headers, timestamps, IDR flags and encoded video. Separate eight-frame readbacks also matched pixel hashes before encoding, and their streams matched the first eight frames of each longer capture. Cross-profile comparisons change picture settings. These tests use synthetic input with a lightly loaded desktop. The Hz values specify encoder timing. They do not establish sustained throughput, whole-game VRAM, image quality in other scenes, or latency over Wi-Fi.

## Reproduce the comparisons

Follow the [build requirements](BUILD.md). Use a clean upstream tree, a populated Cargo cache and new output filenames. Run hardware tests only on appropriate hardware. The sender's `--require-segmentation` option intentionally fails on networks where the probe falls back. See the [sender](../transport), [receiver](../receive), [GPU](../gpu) and [protocol](../compat) test descriptions for exact dependencies and limitations.

```powershell
python -B transport/verify.py ../ALVR --require-segmentation --benchmark tx.csv
python -B transport/verify.py ../ALVR --benchmark plain-a.csv --plain-rounds 30
python -B transport/verify.py ../ALVR --benchmark plain-b.csv --plain-rounds 30
python -B receive/verify.py ../ALVR --benchmark rx.csv
python -B control/verify_feedback.py --source ../ALVR --work-dir ../feedback-check
python -B compat/run.py --upstream ../ALVR --scratch ../compat-dev --boot --transport --status-cli --repeat 2
python -B compat/run.py --upstream ../ALVR --scratch ../compat-dev --boot --transport --status-cli --repeat 2 --client-receive
```

For panel measurements, extract your trusted build to a new folder, leave it unregistered and stop SteamVR. Supply the directory containing both executables to the [measurement script](../tests/measure_panel.ps1).

```powershell
.\tests\measure_panel.ps1 -Directory ..\plume-build\PlumeVR -Rounds 6
```

## A useful headset test

Open the [offline comparison tool](compare.html) from your local source checkout in a modern browser. Choose **Compare headset reports** to load two local performance JSON files. The viewer accepts the panel or CLI format, including UTF-16 redirection from Windows PowerShell. It checks for differences in the reported video configuration and shows the active UDP and NVENC paths. It does not send the files anywhere.

1. Start with Original, Standard NVENC input and Auto UDP. Note headset OS, headset refresh rate, GPU driver, game scene and router. Use a wired PC and avoid other network traffic during each run.
2. Warm up the game. Save a report from Performance or run `.\plume.exe record 60 > a.json`. Check that the actual codec, eye resolution, bit depth, FFR and refresh rate match. The status command contains identifying information and should stay private.
3. Stop SteamVR, change just one option and repeat the same scene. Compare Auto against Individual first. Check the reported paths to detect fallback. For Direct, keep all network and encoder settings constant. Repeat in both orders.
4. Compare frame interval P95, packet loss, network time, encode time and the headset view. Check fast head motion, text edges and dark gradients. Stop if the image becomes unstable. Roll back on a regression.
5. A report holds at most 90 summaries. Its latency P95 spans sampled summaries. The frame-interval P95 on each row covers at most 180 recent headset intervals. Gaps and reconnects matter. Avoid interpreting either number as a full per-frame trace or an external latency measurement.
