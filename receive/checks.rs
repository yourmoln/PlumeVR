use super::*;
use alvr_common::ConnectionError;
use alvr_packets::{Haptics, VideoPacketHeader as Header, AUDIO, HAPTICS, VIDEO};
use socket2::SockRef;
use std::{
    io::Write,
    net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket},
    time::Duration,
};

#[cfg(windows)]
#[path = "benchmark.rs"]
mod benchmark;

const SETTING: usize = 1400;
const WAIT: Duration = Duration::from_secs(2);

#[test]
fn bounded_delivery_ring_recovers_without_waiting_or_losing_pool_tokens() {
    let (tx, rx) = pair();
    let mut link = overlay(rx, SETTING);
    let mut frames = link.subscribe_to_stream::<Header>(VIDEO, 10);
    let mut id = 0;
    let mut send = |id| {
        for d in wire(SETTING, id, 2300) {
            assert_eq!(tx.send(&d).unwrap(), d.len());
            connected(link.recv());
        }
    };
    for batch in 0..4 {
        // Fill the receiver without polling it, then deliberately overrun.
        for index in id..id + 11 {
            send(index);
        }
        let mut held = Vec::new();
        for index in id..id + 10 {
            let frame = connected(frames.recv(WAIT));
            assert_eq!(frame.had_packet_loss(), batch != 0 && index == id);
            let (got, data) = frame.get().unwrap();
            assert_eq!(got.timestamp, header(index).timestamp);
            assert!(data == payload(2300, index));
            held.push(frame);
        }
        assert!(matches!(
            frames.recv(Duration::ZERO),
            Err(ConnectionError::TryAgain(_))
        ));
        // Outstanding buffers can return in arbitrary order and on other threads.
        std::thread::scope(|scope| {
            for f in held {
                scope.spawn(move || drop(f));
            }
        });
        id += 11;
    }
    drop(frames);
    send(id);
}

#[test]
fn bad_datagrams_are_consumed_before_allocating_and_next_frame_survives() {
    let mut test = Comparison::new(SETTING, 2);
    let good = wire(SETTING, 0, 3000);
    let d = &good[0];
    for size in 0..=PREFIX {
        test.only_plume(&d[..size]);
    }
    for (at, value) in [
        (0, 0),
        (0, u32::MAX),
        (0, 19),
        (10, 0),
        (10, u32::MAX),
        (10, MAX_SHARDS as u32 + 1),
        (14, u32::MAX),
        (14, 3),
    ] {
        let mut invalid = d.clone();
        invalid[at..at + 4].copy_from_slice(&value.to_be_bytes());
        test.only_plume(&invalid);
    }
    for size in [d.len() - 1, d.len() + 1, 40_000] {
        let mut invalid = d.clone();
        invalid.resize(size, 0);
        invalid[..4].copy_from_slice(&((size - 4) as u32).to_be_bytes());
        test.only_plume(&invalid);
    }
    let mut unknown = d.clone();
    unknown[4..6].copy_from_slice(&u16::MAX.to_be_bytes());
    test.only_plume(&unknown);
    assert!(test.plume.stream_recv_components[&VIDEO]
        .assembly
        .slots
        .is_empty());

    test.only_plume(d);
    let mut conflict = good[1].clone();
    conflict[10..14].copy_from_slice(&2u32.to_be_bytes());
    test.only_plume(&conflict);
    let mut duplicate = d.clone();
    duplicate[PREFIX..].fill(0xff);
    test.only_plume(&duplicate);
    test.empty();
    for datagram in &good {
        assert_eq!(test.stock_tx.send(datagram).unwrap(), datagram.len());
        connected(test.stock.recv());
    }
    for datagram in &good[1..] {
        test.only_plume(datagram);
    }
    test.check(0, 3000, false);
}

#[test]
fn advertised_count_does_not_size_payload_or_bitmap_and_maximum_is_inclusive() {
    for invalid in [0, PREFIX - 4, 65508, usize::MAX] {
        assert!(Reader::new(true, invalid).is_err());
    }
    let packet = SETTING + 4;
    let stride = packet - PREFIX;
    let count = MAX_FRAME.div_ceil(stride);
    let mut first = wire(SETTING, 5, 3000).remove(0);
    first[10..14].copy_from_slice(&(count as u32).to_be_bytes());
    let mut slot = Slot::default();
    let shard = Shard::parse(&first, packet).unwrap();
    slot.reset(&shard);
    assert!(!connected(slot.insert(&shard)));
    assert_eq!(slot.buffer.len(), packet);
    assert_eq!(slot.buffer.capacity(), packet);
    assert_eq!(slot.overflow.capacity(), 0);
    let mut invalid = first.clone();
    invalid[10..14].copy_from_slice(&((count + 1) as u32).to_be_bytes());
    assert!(Shard::parse(&invalid, packet).is_none());

    let end = MAX_FRAME - (count - 1) * stride + PREFIX;
    let mut last = first.clone();
    last[14..18].copy_from_slice(&((count - 1) as u32).to_be_bytes());
    last.resize(end, 0);
    last[..4].copy_from_slice(&((end - 4) as u32).to_be_bytes());
    let tail = Shard::parse(&last, packet).unwrap();
    assert_eq!(tail.offset + tail.payload.len(), MAX_FRAME + PREFIX);
    assert!(!connected(slot.insert(&tail)));
    assert!(slot.buffer.capacity() <= MAX_FRAME + PREFIX);
    assert_eq!(slot.size, MAX_FRAME + PREFIX);
    last.push(0);
    last[..4].copy_from_slice(&((end - 3) as u32).to_be_bytes());
    assert!(Shard::parse(&last, packet).is_none());

    // Fill the missing middle to exercise the full limit, including overflow words.
    for part in 1..count - 1 {
        first[14..18].copy_from_slice(&(part as u32).to_be_bytes());
        let current = Shard::parse(&first, packet).unwrap();
        assert_eq!(connected(slot.insert(&current)), part == count - 2);
    }
    assert_eq!(slot.pending, 0);
}

#[test]
fn mixed_channels_stay_separate() {
    let (tx, rx) = pair();
    let server = original(tx, SETTING);
    let mut client = overlay(rx, SETTING);
    let mut video = server.request_stream(VIDEO);
    let mut audio = server.request_stream(AUDIO);
    let mut haptic = server.request_stream(HAPTICS);
    let mut v = client.subscribe_to_stream::<Header>(VIDEO, 10);
    let mut a = client.subscribe_to_stream::<()>(AUDIO, 10);
    let mut h = client.subscribe_to_stream::<Haptics>(HAPTICS, 10);
    let nal = payload(280000, 1);
    let samples = payload(6000, 2);
    let pulse = Haptics {
        device_id: 77,
        duration: Duration::from_millis(3),
        frequency: 10.,
        amplitude: 0.2,
    };
    for id in 0..12 {
        stock_send(&mut video, &header(id), &nal);
        let mut audio_buffer = audio.get_buffer(&()).unwrap();
        audio_buffer
            .get_range_mut(0, samples.len())
            .copy_from_slice(&samples);
        audio.send(audio_buffer).unwrap();
        haptic.send_header(&pulse).unwrap();
        for _ in 0..(nal.len() + 13).div_ceil(1386) + samples.len().div_ceil(1386) + 1 {
            connected(client.recv());
        }
        let frame = connected(v.recv(WAIT));
        let (got, data) = frame.get().unwrap();
        assert_eq!(got.timestamp, header(id).timestamp);
        assert_eq!(got.is_idr, header(id).is_idr);
        assert!(data == nal);
        assert!(connected(a.recv(WAIT)).get().unwrap().1 == samples);
        assert_eq!(
            connected(h.recv(WAIT)).get_header().unwrap().device_id,
            pulse.device_id
        );
    }
}

#[test]
fn tcp_fragmented_prefix_payload_timeout_resume_and_invalid_length() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let addr = listener.local_addr().unwrap();
    let mut tx = TcpStream::connect(addr).unwrap();
    tx.set_nodelay(true).unwrap();
    let mut receiver = connected(
        crate::StreamSocketBuilder::Tcp(listener).accept_from_server(
            addr.ip(),
            addr.port(),
            SETTING,
            Duration::from_millis(30),
        ),
    );
    let mut video = receiver.subscribe_to_stream::<Header>(VIDEO, 10);
    let datagrams = wire(SETTING, 20, 3000);
    let first = &datagrams[0];
    tx.write_all(&first[..3]).unwrap();
    assert!(matches!(receiver.recv(), Err(ConnectionError::TryAgain(_))));
    assert_eq!(receiver.reader.filled, 3);
    tx.write_all(&first[3..50]).unwrap();
    assert!(matches!(receiver.recv(), Err(ConnectionError::TryAgain(_))));
    assert_eq!(receiver.reader.filled, 50);
    tx.write_all(&first[50..]).unwrap();
    connected(receiver.recv());
    for d in &datagrams[1..] {
        tx.write_all(d).unwrap();
        connected(receiver.recv());
    }
    let got = connected(video.recv(WAIT));
    let (h, nal) = got.get().unwrap();
    assert_eq!(h.timestamp, header(20).timestamp);
    assert_eq!(h.is_idr, header(20).is_idr);
    assert!(nal == payload(3000, 20));
    tx.write_all(&u32::MAX.to_be_bytes()).unwrap();
    assert!(matches!(receiver.recv(), Err(ConnectionError::Other(_))));
}

fn connected<T>(result: ConResult<T>) -> T {
    result.unwrap_or_else(|error| panic!("unexpected ALVR result: {error}"))
}

fn pair() -> (UdpSocket, UdpSocket) {
    let a = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let b = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    for (s, peer) in [(&a, &b), (&b, &a)] {
        s.connect(peer.local_addr().unwrap()).unwrap();
        s.set_read_timeout(Some(WAIT)).unwrap();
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
        WAIT,
    ))
}

fn overlay(socket: UdpSocket, setting: usize) -> crate::StreamSocket {
    let peer = socket.peer_addr().unwrap();
    connected(crate::StreamSocketBuilder::Udp(socket).accept_from_server(
        peer.ip(),
        peer.port(),
        setting,
        WAIT,
    ))
}

fn header(id: u32) -> Header {
    Header {
        timestamp: Duration::new(0x1_0000_0000 + id as u64, id % 1_000_000_000),
        is_idr: id % 3 == 0,
    }
}

fn payload(size: usize, id: u32) -> Vec<u8> {
    (0..size)
        .map(|i| (i.wrapping_mul(97) ^ (i >> 7) ^ id as usize) as u8)
        .collect()
}

fn stock_send(sender: &mut stock::StreamSender<Header>, h: &Header, nal: &[u8]) {
    let mut buffer = sender.get_buffer(h).unwrap();
    buffer.get_range_mut(0, nal.len()).copy_from_slice(nal);
    sender.send(buffer).unwrap();
}

// The stock sender constructs the actual wire bytes. Only the sequence field
// is adjusted so wrap and gaps can be tested without sending 2^32 frames.
fn wire(setting: usize, id: u32, size: usize) -> Vec<Vec<u8>> {
    let (tx, capture) = pair();
    let mut sender = original(tx, setting).request_stream(VIDEO);
    stock_send(&mut sender, &header(id), &payload(size, id));
    let count = (size + 13).div_ceil(setting + 4 - PREFIX);
    (0..count)
        .map(|_| {
            let mut d = vec![0; setting + 4];
            let len = capture.recv(&mut d).unwrap();
            d.truncate(len);
            d[6..10].copy_from_slice(&id.to_be_bytes());
            d
        })
        .collect()
}

struct Comparison {
    stock_tx: UdpSocket,
    stock: stock::StreamSocket,
    stock_queue: stock::StreamReceiver<Header>,
    plume_tx: UdpSocket,
    plume: crate::StreamSocket,
    plume_queue: crate::StreamReceiver<Header>,
}

impl Comparison {
    fn new(setting: usize, slots: usize) -> Self {
        let (stock_tx, peer) = pair();
        let mut stock = original(peer, setting);
        let stock_queue = stock.subscribe_to_stream(VIDEO, slots);
        let (plume_tx, peer) = pair();
        let mut plume = overlay(peer, setting);
        let plume_queue = plume.subscribe_to_stream(VIDEO, slots);
        Self {
            stock_tx,
            stock,
            stock_queue,
            plume_tx,
            plume,
            plume_queue,
        }
    }
    fn push(&mut self, data: &[u8]) {
        assert_eq!(self.stock_tx.send(data).unwrap(), data.len());
        connected(self.stock.recv());
        self.only_plume(data);
    }
    fn only_plume(&mut self, data: &[u8]) {
        assert_eq!(self.plume_tx.send(data).unwrap(), data.len());
        connected(self.plume.recv());
    }
    fn empty(&mut self) {
        assert!(matches!(
            self.stock_queue.recv(Duration::ZERO),
            Err(ConnectionError::TryAgain(_))
        ));
        assert!(matches!(
            self.plume_queue.recv(Duration::ZERO),
            Err(ConnectionError::TryAgain(_))
        ));
    }
    fn check(&mut self, id: u32, size: usize, loss: bool) {
        let reference = connected(self.stock_queue.recv(WAIT));
        let actual = connected(self.plume_queue.recv(WAIT));
        assert_eq!(reference.had_packet_loss(), loss);
        assert_eq!(actual.had_packet_loss(), loss);
        let (stock_h, stock_nal) = reference.get().unwrap();
        let (plume_h, plume_nal) = actual.get().unwrap();
        assert_eq!(stock_h.timestamp, header(id).timestamp);
        assert_eq!(stock_h.is_idr, header(id).is_idr);
        assert_eq!(plume_h.timestamp, stock_h.timestamp);
        assert_eq!(plume_h.is_idr, stock_h.is_idr);
        assert_eq!(plume_nal.len(), size);
        assert!(
            plume_nal == stock_nal && stock_nal == payload(size, id),
            "payload mismatch"
        );
    }
}

#[test]
fn original_bytes_and_headers_at_packet_boundaries() {
    for setting in [1024, 1400, 1468, 4096, 65503] {
        let mut test = Comparison::new(setting, 10);
        let stride = setting + 4 - PREFIX;
        for (id, size) in [
            0,
            1,
            stride - 14,
            stride - 13,
            stride - 12,
            2 * stride - 13,
            2 * stride - 12,
            65535,
            134567,
        ]
        .into_iter()
        .enumerate()
        {
            for d in wire(setting, id as u32, size) {
                test.push(&d);
            }
            test.check(id as u32, size, false);
            test.empty();
        }
    }
}

#[test]
fn reverse_order_duplicates_bitmap_edges_and_large_reuse() {
    let mut test = Comparison::new(SETTING, 2);
    let data = SETTING + 4 - PREFIX;
    let mut previous = None;
    let large = 5 * 1024 * 1024 + 17;
    let sizes = [
        63 * data - 13,
        64 * data - 13,
        64 * data - 12,
        511 * data - 13,
        512 * data - 13,
        512 * data - 12,
        large,
        large,
        1,
        large,
    ];
    for (id, size) in sizes.into_iter().enumerate() {
        let datagrams = wire(SETTING, id as u32, size);
        for (i, d) in datagrams.iter().enumerate().rev() {
            test.push(d);
            if i > 0 && i % 9 == 0 {
                test.push(d);
            }
        }
        test.check(id as u32, size, false);
        let assembly = &test.plume.stream_recv_components[&VIDEO].assembly;
        assert_eq!(assembly.active, 0);
        assert_eq!(assembly.slots.len(), 1);
        let extra = &assembly.slots[0].overflow;
        if id < 5 {
            assert_eq!(extra.capacity(), 0);
        }
        if size == large {
            let allocation = (extra.as_ptr(), extra.capacity());
            if let Some(prior) = previous {
                assert_eq!(allocation, prior, "overflow bitmap not reused");
            }
            previous = Some(allocation);
        }
    }
}

#[test]
fn interleaved_loss_late_completion_duplicates_and_wrap() {
    let mut test = Comparison::new(SETTING, 10);
    let size = 5000;
    let a = wire(SETTING, u32::MAX - 3, size);
    let b = wire(SETTING, u32::MAX - 2, size);
    let c = wire(SETTING, u32::MAX - 1, size);
    for d in &a {
        test.push(d);
    }
    test.check(u32::MAX - 3, size, false);
    test.push(&b[1]);
    test.push(&b[1]);
    test.push(&c[3]);
    test.push(&b[0]);
    test.empty();
    for d in &c[..3] {
        test.push(d);
    }
    test.check(u32::MAX - 1, size, true);
    for d in b.iter().chain(c.iter()) {
        test.push(d);
    }
    test.empty();
    test.empty();
    let d = wire(SETTING, u32::MAX, size);
    let e = wire(SETTING, 0, size);
    test.push(&e[3]);
    for shard in d {
        test.push(&shard);
    }
    test.check(u32::MAX, size, false);
    for shard in &e[..3] {
        test.push(shard);
    }
    test.check(0, size, false);
    test.empty();
}

#[test]
fn bounded_pool_when_consumer_holds_frame() {
    let mut test = Comparison::new(SETTING, 1);
    for shard in wire(SETTING, 0, 4096) {
        test.push(&shard);
    }
    let s = connected(test.stock_queue.recv(WAIT));
    let p = connected(test.plume_queue.recv(WAIT));
    for shard in wire(SETTING, 1, 8192) {
        test.push(&shard);
    }
    test.empty();
    assert!(s.get().unwrap().1 == p.get().unwrap().1);
    drop((s, p));
    for id in 2..20 {
        test.push(&wire(SETTING, id, 3000)[0]);
    }
    test.empty();
    for shard in wire(SETTING, 20, 4500) {
        test.push(&shard);
    }
    test.check(20, 4500, true);
    assert_eq!(
        test.plume.stream_recv_components[&VIDEO]
            .assembly
            .slots
            .len(),
        1
    );
}
