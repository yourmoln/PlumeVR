//! Windows sender-thread measurements.
use super::*;
use std::{
    fs::File,
    io::{BufWriter, Write},
    time::Instant,
};
use windows_sys::Win32::System::{
    Threading::GetCurrentThread, WindowsProgramming::QueryThreadCycleTime,
};

const WARM: usize = 30;
const FRAMES: usize = 180;

fn cycles() -> u64 {
    let mut count = 0;
    // SAFETY: Current thread pseudo-handle and live writable 64-bit counter.
    assert_ne!(
        unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut count) },
        0
    );
    count
}

#[derive(Clone, Copy, Debug)]
enum Mode {
    Stock,
    Auto,
    Plain,
}

fn frames(rate: usize, pool: &[u8]) -> Vec<(VideoPacketHeader, &[u8])> {
    (0..WARM + FRAMES)
        .map(|i| {
            let key = i % 90 == 0;
            let jitter = ((i as u32).wrapping_mul(2654435761) >> 16) as usize % 401;
            let factor = if key { 2300 } else { 785 + jitter };
            let size = (rate * 1_000_000 / 8 / 90) * factor / 1000;
            let offset = (i * 8191) % 819197;
            let header = VideoPacketHeader {
                timestamp: Duration::from_nanos((i as u64 + 1) * 11_111_111),
                is_idr: key,
            };
            (header, &pool[offset..offset + size])
        })
        .collect()
}

fn run(mode: Mode, rate: usize, round: usize, order: usize, pool: &[u8], log: &mut impl Write) {
    let (tx, rx) = pair();
    let mut client = original(rx, SETTING);
    let mut receiver = client.subscribe_to_stream::<VideoPacketHeader>(VIDEO, 10);
    let input = frames(rate, pool);
    let (ack, ready) = mpsc::sync_channel(1);
    let mut rows = Vec::with_capacity(FRAMES);
    let mut group_limit = 1;
    thread::scope(|scope| {
        scope.spawn(|| {
            for (h, nal) in &input {
                for _ in 0..shards(SETTING, nal.len()) {
                    connected(client.recv());
                }
                assert_frame(&mut receiver, h, nal);
                ack.send(()).unwrap();
            }
        });
        // All arms use the same inputs, receiver, ACK, warmup and timer
        // boundaries. No CSV I/O, ACK wait or data generation in the samples.
        let mut measure = |send: &mut dyn FnMut(&VideoPacketHeader, &[u8])| {
            for (i, (h, nal)) in input.iter().enumerate() {
                let start = cycles();
                let before = Instant::now();
                send(h, nal);
                let elapsed = before.elapsed().as_nanos();
                let used = cycles() - start;
                ready.recv_timeout(TIMEOUT).unwrap();
                if i >= WARM {
                    rows.push((i - WARM, nal.len(), elapsed, used));
                }
            }
        };
        match mode {
            Mode::Stock => {
                let mut stream = original(tx, SETTING).request_stream(VIDEO);
                measure(&mut |h, nal| stock_send(&mut stream, h, nal));
            }
            Mode::Auto | Mode::Plain => {
                let mut stream = overlay(tx, SETTING)
                    .request_stream(VIDEO)
                    .into_video_sender_with_fallback(matches!(mode, Mode::Plain));
                group_limit = stream.udp.as_ref().unwrap().limit;
                if matches!(mode, Mode::Plain) {
                    assert_eq!(group_limit, 1);
                    assert_eq!(stream.udp.as_ref().unwrap().scratch.capacity(), SETTING + 4);
                }
                measure(&mut |h, nal| stream.send_video(h, nal).unwrap());
                assert_eq!(
                    stream.udp.as_ref().unwrap().limit,
                    group_limit,
                    "mixed transport modes"
                );
                if matches!(mode, Mode::Auto) {
                    check_mode(&stream, SETTING);
                }
            }
        }
    });
    for (i, bytes, ns, cpu) in rows {
        writeln!(
            log,
            "{rate},{round},{order},{mode:?},{group_limit},{i},{bytes},{ns},{cpu}"
        )
        .unwrap();
    }
}

#[test]
#[ignore = "run verify.py with --benchmark CSV"]
fn compare_sender_thread() {
    use Mode::*;
    let path = std::env::var_os("PLUME_TEST_CSV").unwrap();
    let mut log = BufWriter::new(File::create_new(path).unwrap());
    writeln!(
        log,
        "nominal_mbps,round,order,mode,group_limit,frame,bytes,send_ns,thread_cycles"
    )
    .unwrap();
    let pool = payload(2 << 20, 3);
    if let Ok(rounds) = std::env::var("PLUME_TEST_PLAIN_ROUNDS") {
        let rounds: usize = rounds.parse().unwrap();
        assert!(rounds >= 2 && rounds % 2 == 0);
        for r in 0..rounds {
            let order = if r % 2 == 0 {
                [Stock, Plain]
            } else {
                [Plain, Stock]
            };
            for rate in [100, 200] {
                for (o, mode) in order.into_iter().enumerate() {
                    run(mode, rate, r, o, &pool, &mut log);
                }
            }
            log.flush().unwrap();
        }
        return;
    }
    let orders = [
        [Stock, Auto, Plain],
        [Plain, Auto, Stock],
        [Auto, Plain, Stock],
        [Stock, Plain, Auto],
        [Plain, Stock, Auto],
        [Auto, Stock, Plain],
    ];
    for (r, order) in orders.into_iter().enumerate() {
        for rate in [30, 100, 200] {
            for (o, mode) in order.into_iter().enumerate() {
                run(mode, rate, r, o, &pool, &mut log);
            }
        }
        log.flush().unwrap();
    }
}
