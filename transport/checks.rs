use super::*;
use alvr_packets::{Haptics, Tracking, VideoPacketHeader, AUDIO, HAPTICS, TRACKING, VIDEO};
use socket2::SockRef;
use std::{
    net::{Ipv4Addr, TcpListener},
    sync::mpsc,
    thread,
    time::Duration,
};

#[cfg(windows)]
#[path = "benchmark.rs"]
mod benchmark;
#[path = "server_loop.rs"]
mod server_loop;

const TIMEOUT: Duration = Duration::from_secs(2);
const SETTING: usize = 1400;

fn connected<T>(result: alvr_common::ConResult<T>) -> T {
    result.unwrap_or_else(|error| panic!("unexpected ALVR result: {error}"))
}

fn pair() -> (UdpSocket, UdpSocket) {
    let a = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let b = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    for (s, peer) in [(&a, &b), (&b, &a)] {
        s.connect(peer.local_addr().unwrap()).unwrap();
        s.set_read_timeout(Some(TIMEOUT)).unwrap();
        SockRef::from(s).set_recv_buffer_size(16 << 20).unwrap();
        SockRef::from(s).set_send_buffer_size(1 << 20).unwrap();
    }
    (a, b)
}

fn original(socket: UdpSocket, setting: usize) -> stock::StreamSocket {
    let peer = socket.peer_addr().unwrap();
    connected(stock::StreamSocketBuilder::Udp(socket).accept_from_server(
        peer.ip(),
        peer.port(),
        setting,
        TIMEOUT,
    ))
}

fn overlay(socket: UdpSocket, setting: usize) -> crate::StreamSocket {
    let peer = socket.peer_addr().unwrap();
    connected(crate::StreamSocketBuilder::Udp(socket).accept_from_server(
        peer.ip(),
        peer.port(),
        setting,
        TIMEOUT,
    ))
}

fn header(i: usize) -> VideoPacketHeader {
    VideoPacketHeader {
        timestamp: Duration::new(0x1_0000_0000 + i as u64, 999_999_999 - i as u32),
        is_idr: i % 2 == 0,
    }
}

fn payload(size: usize, seed: usize) -> Vec<u8> {
    (0..size)
        .map(|v| ((v * 31 + seed) ^ (v >> 9)) as u8)
        .collect()
}

fn shards(setting: usize, size: usize) -> usize {
    (13 + size).div_ceil(setting + 4 - 18)
}

fn assert_frame(
    rx: &mut stock::StreamReceiver<VideoPacketHeader>,
    expected: &VideoPacketHeader,
    payload: &[u8],
) {
    let frame = connected(rx.recv(TIMEOUT));
    assert!(!frame.had_packet_loss());
    let (received, actual) = frame.get().unwrap();
    assert_eq!(received.timestamp, expected.timestamp);
    assert_eq!(received.is_idr, expected.is_idr);
    assert_eq!(actual.len(), payload.len());
    assert!(
        actual == payload,
        "stock receiver reconstructed different bytes"
    );
}

fn stock_send(
    sender: &mut stock::StreamSender<VideoPacketHeader>,
    header: &VideoPacketHeader,
    bytes: &[u8],
) {
    let mut buffer = sender.get_buffer(header).unwrap();
    buffer.get_range_mut(0, bytes.len()).copy_from_slice(bytes);
    sender.send(buffer).unwrap();
}

fn check_mode(sender: &VideoSender<VideoPacketHeader>, setting: usize) {
    if std::env::var("PLUMEVR_UDP_SEGMENTATION").as_deref() == Ok("0") {
        assert_eq!(sender.udp.as_ref().unwrap().limit, 1);
        return;
    }
    if setting == SETTING && std::env::var("PLUME_TEST_REQUIRE_SEGMENTS").as_deref() == Ok("1") {
        assert!(
            sender.udp.as_ref().unwrap().limit > 1,
            "segmentation unavailable or disabled"
        );
    }
}

#[test]
fn driver_flag_is_sampled_at_session_start() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("temporary-driver");
    std::fs::create_dir_all(&root).unwrap();
    let flag = root.join("plume-plain-udp.flag");
    let mut layout = alvr_filesystem::Layout::new(&root);
    layout.openvr_driver_root_dir = root.clone();
    let layout = std::sync::OnceLock::from(layout);
    let (tx, rx) = pair();
    let tx = overlay(tx, SETTING);
    let mut rx = original(rx, SETTING);
    let mut delivered = rx.subscribe_to_stream::<VideoPacketHeader>(VIDEO, 10);
    let before = server_loop::session(&tx, &layout);
    check_mode(&before, SETTING);
    std::fs::write(&flag, []).unwrap();
    let mut plain = server_loop::session(&tx, &layout);
    check_mode(&before, SETTING);
    std::fs::remove_file(&flag).unwrap();
    let next = server_loop::session(&tx, &layout);
    check_mode(&next, SETTING);
    let nal = payload(170_000, 7);
    plain.send_video(&header(3), &nal).unwrap();
    for _ in 0..shards(SETTING, nal.len()) {
        connected(rx.recv());
    }
    assert_frame(&mut delivered, &header(3), &nal);
    let udp = plain.udp.unwrap();
    assert_eq!(udp.limit, 1);
    assert_eq!(udp.scratch.capacity(), SETTING + 4);
}

#[test]
fn real_server_worker_to_original_receiver() {
    let (tx, rx) = pair();
    let tx = overlay(tx, SETTING);
    let mut rx = original(rx, SETTING);
    let mut stream = rx.subscribe_to_stream::<VideoPacketHeader>(VIDEO, 10);
    let (push, channel) = mpsc::sync_channel(2);
    let worker = server_loop::start(&tx, channel);
    for (i, size) in [0, 1, 1372, 1373, 1374, 65535, 123456, 4 * 1024 * 1024 + 31]
        .into_iter()
        .enumerate()
    {
        let nal = payload(size, i);
        push.send(server_loop::VideoPacket {
            header: header(i),
            payload: nal.clone(),
        })
        .unwrap();
        for _ in 0..shards(SETTING, size) {
            connected(rx.recv());
        }
        assert_frame(&mut stream, &header(i), &nal);
    }
    drop(push);
    worker.join().unwrap();
}

#[test]
fn exact_original_datagrams_and_reassembly_for_auto_and_plain() {
    for setting in [1024, 1200, 1400, 1468, 4096, 32749, 65503] {
        for plain in [false, true] {
            let (tx, rx) = pair();
            let (baseline, capture) = pair();
            let mut baseline = original(baseline, setting).request_stream(VIDEO);
            let mut video = overlay(tx, setting)
                .request_stream(VIDEO)
                .into_video_sender_with_fallback(plain);
            let mut receiver = original(rx.try_clone().unwrap(), setting);
            let mut delivered = receiver.subscribe_to_stream::<VideoPacketHeader>(VIDEO, 10);
            let data = setting + 4 - 18;
            let lengths = [
                0,
                1,
                data - 14,
                data - 13,
                data - 12,
                2 * data - 13,
                2 * data - 12,
                7 * data - 13,
                70001,
                131072,
                275555,
            ];
            let mut a = vec![0; 65535];
            let mut b = vec![0; 65535];
            for (i, size) in lengths.into_iter().enumerate() {
                let nal = payload(size, i);
                let h = header(i);
                stock_send(&mut baseline, &h, &nal);
                video.send_video(&h, &nal).unwrap();
                for part in 0..shards(setting, size) {
                    let expected = capture.recv(&mut a).unwrap();
                    let actual = rx.peek(&mut b).unwrap();
                    assert_eq!(actual, expected, "size {setting} / {size} / {part}");
                    assert!(
                        a[..expected] == b[..actual],
                        "wire mismatch {setting} / {size} / {part}"
                    );
                    // The pristine receiver consumes precisely the packet just peeked.
                    connected(receiver.recv());
                }
                assert_frame(&mut delivered, &h, &nal);
            }
            if !plain {
                check_mode(&video, setting);
            }
        }
    }
}

#[test]
fn middle_batch_rejection_retries_unsent_shards_once_and_stays_plain() {
    let (tx, rx) = pair();
    let mut stock_rx = original(rx, SETTING);
    let mut delivered = stock_rx.subscribe_to_stream::<VideoPacketHeader>(VIDEO, 10);
    let mut udp = Datagrams {
        packet: 1404,
        limit: 32,
        scratch: vec![],
    };
    let mut calls = Vec::new();
    let mut sent = 0;
    for i in 0..2 {
        let nal = payload(170_000, i);
        let h = header(i);
        let mut expected_part = 0;
        udp.transmit(VIDEO, i as u32, &h, &nal, |bytes, segment| {
            calls.push(bytes.len().div_ceil(1404));
            if calls.len() == 3 {
                assert_eq!(segment, Some(1404));
                return Err(io::ErrorKind::Unsupported.into());
            }
            for chunk in bytes.chunks(1404) {
                assert_eq!(
                    u32::from_be_bytes(chunk[14..18].try_into().unwrap()),
                    expected_part
                );
                expected_part += 1;
                assert_eq!(tx.send(chunk)?, chunk.len());
                sent += 1;
            }
            Ok(bytes.len())
        })
        .unwrap();
        assert_eq!(udp.limit, 1);
        for _ in 0..shards(SETTING, nal.len()) {
            connected(stock_rx.recv());
        }
        assert_frame(&mut delivered, &h, &nal);
    }
    assert_eq!(sent, 2 * shards(SETTING, 170_000));
    assert_eq!(calls[..3], [1, 2, 4]);
    assert!(calls[3..].iter().all(|&n| n == 1));
}

#[test]
fn plain_reuses_one_packet_and_never_replays_a_partial_frame() {
    let packet = SETTING + 4;
    let mut udp = Datagrams::new(packet, true);
    let allocation = udp.scratch.as_ptr();
    let frame = payload((4 << 20) + 1, 7);
    for index in 0..3 {
        let mut calls = 0;
        let result = udp.transmit(VIDEO, index, &header(0), &frame, |d, size| {
            assert!(size.is_none());
            assert_eq!(d[6..10], index.to_be_bytes());
            assert_eq!(d[14..18], (calls as u32).to_be_bytes());
            calls += 1;
            match (index, calls) {
                (0, 4) => Ok(d.len() - 1),
                (1, 4) => Err(io::ErrorKind::WouldBlock.into()),
                _ => Ok(d.len()),
            }
        });
        if index < 2 {
            assert!(result.is_err());
            assert_eq!(calls, 4);
        } else {
            result.unwrap();
            assert_eq!(calls, shards(SETTING, frame.len()));
        }
        assert_eq!(udp.scratch.as_ptr(), allocation);
        assert_eq!(udp.scratch.capacity(), packet);
    }
}

#[test]
fn bounds_short_writes_and_cache_reuse() {
    for packet in [0, 4, 17, 18, 30, 65508, usize::MAX] {
        let mut udp = Datagrams::new(packet, false);
        let too_large = vec![1; 65507];
        assert!(udp
            .transmit(VIDEO, 0, &header(0), &too_large, |_, _| panic!(
                "invalid send"
            ))
            .is_err());
    }
    let mut udp = Datagrams {
        packet: 1404,
        limit: 32,
        scratch: vec![],
    };
    let nal = payload(5 << 20, 1);
    let mut groups = Vec::new();
    udp.transmit(VIDEO, u32::MAX, &header(1), &nal, |d, _| {
        assert_eq!(d[6..10], u32::MAX.to_be_bytes());
        groups.push(d.len().div_ceil(1404));
        Ok(d.len())
    })
    .unwrap();
    assert_eq!(groups[..7], [1, 2, 4, 8, 16, 32, 32]);
    assert_eq!(udp.scratch.len(), 32 * 1404);
    let allocation = (udp.scratch.as_ptr(), udp.scratch.capacity());
    udp.transmit(VIDEO, 0, &header(0), &nal, |d, _| Ok(d.len()))
        .unwrap();
    assert_eq!((udp.scratch.as_ptr(), udp.scratch.capacity()), allocation);
    let mut attempts = 0;
    assert!(udp
        .transmit(VIDEO, 1, &header(1), &nal, |d, segmented| {
            attempts += 1;
            Ok(d.len() - usize::from(segmented.is_some()))
        })
        .is_err());
    assert_eq!(attempts, 2);
    assert_eq!(udp.limit, 1);
    assert!(udp
        .transmit(VIDEO, 2, &header(0), &nal, |_, _| Ok(1))
        .is_err());
    assert!(udp
        .transmit(VIDEO, 3, &header(0), &nal, |_, _| Err(
            io::ErrorKind::WouldBlock.into()
        ))
        .is_err());
}

#[test]
fn failed_udp_frame_advances_index_and_wraps() {
    let (tx, rx) = pair();
    let mut video = overlay(tx, SETTING)
        .request_stream(VIDEO)
        .into_video_sender();
    video.stream.next_packet_index = u32::MAX - 1;
    let original_size = video.udp.as_ref().unwrap().packet;
    video.udp.as_mut().unwrap().packet = PREFIX;
    assert!(video.send_video(&header(0), &[0]).is_err());
    video.udp.as_mut().unwrap().packet = original_size;
    let mut rx = original(rx, SETTING);
    let mut delivered = rx.subscribe_to_stream::<VideoPacketHeader>(VIDEO, 10);
    for i in 1..=2 {
        let h = header(i);
        video.send_video(&h, &[5]).unwrap();
        connected(rx.recv());
        assert_frame(&mut delivered, &h, &[5]);
    }
    assert_eq!(video.stream.next_packet_index, 1);
}

#[cfg(windows)]
fn socket_option(socket: &UdpSocket) -> Option<u32> {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{getsockopt, IPPROTO_UDP, UDP_SEND_MSG_SIZE};
    let mut value = [0u8; 4];
    let mut len = 4;
    // SAFETY: Live borrowed socket, writable DWORD and its exact byte length.
    let status = unsafe {
        getsockopt(
            socket.as_raw_socket() as _,
            IPPROTO_UDP,
            UDP_SEND_MSG_SIZE,
            value.as_mut_ptr(),
            &mut len,
        )
    };
    (status == 0 && len == 4).then(|| u32::from_ne_bytes(value))
}

#[test]
fn shared_socket_concurrent_video_audio_haptics_and_reverse_tracking() {
    let (tx, rx) = pair();
    let witness = tx.try_clone().unwrap();
    let peer_witness = rx.try_clone().unwrap();
    #[cfg(windows)]
    let before = socket_option(&witness);
    #[cfg(windows)]
    if std::env::var("PLUME_TEST_REQUIRE_SEGMENTS").as_deref() == Ok("1") {
        assert_eq!(before, Some(0));
    }
    let mut tx = overlay(tx, SETTING);
    let mut rx = original(rx, SETTING);
    let mut video = tx.request_stream(VIDEO).into_video_sender();
    let mut audio = tx.request_stream(AUDIO);
    let mut haptics = tx.request_stream(HAPTICS);
    let mut tracking = rx.request_stream(TRACKING);
    let mut v = rx.subscribe_to_stream::<VideoPacketHeader>(VIDEO, 10);
    let mut a = rx.subscribe_to_stream::<()>(AUDIO, 10);
    let mut h = rx.subscribe_to_stream::<Haptics>(HAPTICS, 10);
    let mut t = tx.subscribe_to_stream::<Tracking>(TRACKING, 10);
    let samples = payload(4096, 3);
    let nal = payload(300_000, 4);
    let pulse = Haptics {
        device_id: 42,
        duration: Duration::from_millis(20),
        frequency: 85.,
        amplitude: 0.5,
    };
    let pose = Tracking {
        target_timestamp: Duration::from_secs(42),
        ..Default::default()
    };
    thread::scope(|scope| {
        scope.spawn(|| {
            for i in 0..6 {
                video.send_video(&header(i), &nal).unwrap();
            }
        });
        for _ in 0..6 {
            #[cfg(windows)]
            assert_eq!(socket_option(&witness), before);
            let mut buffer = audio.get_buffer(&()).unwrap();
            buffer
                .get_range_mut(0, samples.len())
                .copy_from_slice(&samples);
            audio.send(buffer).unwrap();
            haptics.send_header(&pulse).unwrap();
            tracking.send_header(&pose).unwrap();
            connected(tx.recv());
            let got = connected(t.recv(TIMEOUT)).get_header().unwrap();
            assert_eq!(got.target_timestamp, pose.target_timestamp);
        }
    });
    let total = shards(SETTING, nal.len()) + samples.len().div_ceil(1386) + 1;
    for _ in 0..6 * total {
        connected(rx.recv());
    }
    for i in 0..6 {
        assert_frame(&mut v, &header(i), &nal);
        assert_eq!(connected(a.recv(TIMEOUT)).get().unwrap().1, &samples);
        assert_eq!(
            connected(h.recv(TIMEOUT)).get_header().unwrap().device_id,
            42
        );
    }
    check_mode(&video, SETTING);
    #[cfg(windows)]
    assert_eq!(socket_option(&witness), before);
    // A socket-wide segment option would split this unrelated datagram.
    let mut large = [0; 4096];
    assert_eq!(witness.send(&samples).unwrap(), samples.len());
    // Read the original peer through a clone kept solely for the sentinel.
    assert_eq!(peer_witness.recv(&mut large).unwrap(), samples.len());
    assert_eq!(&large[..], samples);
}

#[test]
fn tcp_uses_stock_sender_and_stock_receiver() {
    use alvr_session::{SocketBufferSize, SocketProtocol};
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let local = listener.local_addr().unwrap();
    let server = connected(crate::StreamSocketBuilder::connect_to_client(
        TIMEOUT,
        local.ip(),
        local.port(),
        SocketProtocol::Tcp,
        None,
        SocketBufferSize::Default,
        SocketBufferSize::Default,
        SETTING,
    ));
    let mut client = connected(
        stock::StreamSocketBuilder::Tcp(listener).accept_from_server(
            local.ip(),
            local.port(),
            SETTING,
            TIMEOUT,
        ),
    );
    let mut video = server.request_stream(VIDEO).into_video_sender();
    assert!(video.udp.is_none());
    let mut stream = client.subscribe_to_stream::<VideoPacketHeader>(VIDEO, 10);
    for (i, size) in [0, 1, 1374, 26001].into_iter().enumerate() {
        let nal = payload(size, i);
        let h = header(i);
        video.send_video(&h, &nal).unwrap();
        for _ in 0..shards(SETTING, size) {
            connected(client.recv());
        }
        assert_frame(&mut stream, &h, &nal);
    }
}
