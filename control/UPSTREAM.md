# ALVR revision and selected changes

Both sides build from [v20.14.1, a9f6542](https://github.com/alvr-org/ALVR/tree/a9f6542fa507a841f40ab4f3fcb531427cd02550).
The standalone controller, CLI and packaging sources live here. Build scripts export committed upstream sources to a disposable directory, apply narrowly scoped changes, then compile the result. The OpenVR integration, encoders, protocol and OpenXR application build on ALVR. See [ALVR's license](../profiles/ALVR-LICENSE).

The review compared the stable sources with [main at d20d507](https://github.com/alvr-org/ALVR/tree/d20d507b1f7184702f59f93730c1ffeaa14e8df5). The branches diverge. A commit present on one branch can already have an equivalent change on the other. The table describes behavior adapted for the Windows target. These are references for our implementations and their tradeoffs. We do not merge upstream history.

| Upstream reference | PlumeVR behavior |
| --- | --- |
| [#3364, loopback web server](https://github.com/alvr-org/ALVR/commit/548216ead22db32cd19a96b7a7e1feee52d55017) | Bind the native control server to IPv4 loopback. Reject web origins. Wireless discovery and stream traffic use separate sockets. |
| [#2988, avoid a blocked control interface during handshakes](https://github.com/alvr-org/ALVR/commit/c3ec94b242dfb7e643ba0c6fbd1ae0490d8b691b) | The PlumeVR read endpoints use a non-blocking session read and report a busy flag. Clone only the necessary snapshot before serializing. Changes still require exclusive access. |
| [#3315, null texture indices](https://github.com/alvr-org/ALVR/commit/277ad8e63137a63bf95df8fd3a21e8772a9bdbdd) | Keep an index in each shared texture set. Advance the same set once for both eyes, and only write indices to valid output pointers. |
| [#3334, AMD encoder shutdown](https://github.com/alvr-org/ALVR/commit/47e0373a4b879454f8321e852f2c3a1104d26068) | Terminate each AMF component and leave reference release to the owning smart pointer. |
| [#3138, AMD rate limit](https://github.com/alvr-org/ALVR/commit/67c18608f8f3de9c40e57558fd95bcf24b20bc02) | Clamp the AMF dynamic target at 1,000,000,000 bits/s to avoid an unintended fallback. |
| [#3401, AV1 encoder properties](https://github.com/alvr-org/ALVR/commit/911c888c4f005e7c6e41936c379f51c2653358f5) | Apply codec-specific AMF bitrate properties. The v0.1 panel exposes H.264 and HEVC. |
| [#3403, audio channel map](https://github.com/alvr-org/ALVR/commit/127741d2b6084d8a3c8e67865a63f3de0c57b4e6) | Include front left when defining the six input channels for stereo downmix. |
| [#3448, tracked device activation](https://github.com/alvr-org/ALVR/commit/a93b1724e991e161309f282ce445f3457e9a72f1) | Let slow activation take up to ten seconds. Successful activation wakes the condition variable immediately. |

The two control changes are in [overlay.py](overlay.py) and [plume.rs](plume.rs). The others are in [backports.py](backports.py), which also opens the Windows session file using a Unicode path. Hardware-specific behavior needs testing on the corresponding devices.

We left [the new packet format](https://github.com/alvr-org/ALVR/commit/3b80d2930bcfe4b7be5c024f4782dd7f206ffe2a) out of this version. The [Windows sender](../transport) and [optional headset receiver](../receive) operate on the v20.14.1 wire format. Newer clients with a different protocol can be incompatible. Changing the base requires rechecking the profile schema, the ALVR and OpenVR revisions, each source anchor, the compatibility matrix and all native builds.
