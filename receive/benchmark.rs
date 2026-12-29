//! Windows loopback receive cost. Invoked by verify.py.

use super::*;
#[cfg(not(feature = "count-allocations"))]
use std::time::Instant;
use std::{fs::File, io::BufWriter};
#[cfg(not(feature = "count-allocations"))]
use windows_sys::Win32::System::{
    Threading::GetCurrentThread, WindowsProgramming::QueryThreadCycleTime,
};

// Built separately so allocation instrumentation never affects the CPU timing.
#[cfg(feature = "count-allocations")]
mod meter {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        cell::Cell,
    };

    struct Meter;
    #[global_allocator]
    static ALLOCATOR: Meter = Meter;

    thread_local! {
        static COUNT: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
    }

    fn record(bytes: usize) {
        let _ = COUNT.try_with(|meter| {
            if let Some((calls, size)) = meter.get() {
                meter.set(Some((calls + 1, size + bytes as u64)));
            }
        });
    }

    // SAFETY: Every pointer and layout is forwarded unchanged to the system
    // allocator. Recording uses only constant-initialized thread-local cells.
    unsafe impl GlobalAlloc for Meter {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let p = unsafe { System.alloc(layout) };
            if !p.is_null() {
                record(layout.size());
            }
            p
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            let p = unsafe { System.alloc_zeroed(layout) };
            if !p.is_null() {
                record(layout.size());
            }
            p
        }
        unsafe fn realloc(&self, p: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            let p = unsafe { System.realloc(p, layout, size) };
            if !p.is_null() {
                record(size);
            }
            p
        }
        unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
            unsafe { System.dealloc(p, layout) };
        }
    }

    pub fn start() {
        COUNT.with(|cell| cell.set(Some((0, 0))));
    }
    pub fn stop() -> (u64, u64) {
        COUNT.with(|cell| cell.take().unwrap())
    }
}

#[cfg(not(feature = "count-allocations"))]
fn cycles() -> u64 {
    let mut cycles = 0;
    // SAFETY: Current thread pseudo-handle and writable 64-bit counter.
    assert_ne!(
        unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut cycles) },
        0
    );
    cycles
}

const WARMUP: usize = 30;
const FRAMES: usize = 120;

fn measure(plume: bool, bytes: usize, round: usize, log: &mut impl Write) {
    let (tx, rx) = pair();
    let mut sender = original(tx, SETTING).request_stream(VIDEO);
    let input = payload(bytes + WARMUP + FRAMES, 17);
    let count = (bytes + 13).div_ceil(SETTING + 4 - PREFIX);
    let mut rows = Vec::with_capacity(FRAMES);
    let mode = if plume { "plume" } else { "stock" };
    // Compile identical measurement boundaries for both concrete ALVR types.
    macro_rules! run {
        ($socket:expr) => {{
            let mut socket = $socket;
            let mut receiver = socket.subscribe_to_stream::<Header>(VIDEO, 10);
            for i in 0..WARMUP + FRAMES {
                let nal = &input[i..i + bytes];
                let expected = header(i as u32);
                stock_send(&mut sender, &expected, nal);
                #[cfg(feature = "count-allocations")]
                meter::start();
                #[cfg(not(feature = "count-allocations"))]
                let (start, before) = (cycles(), Instant::now());
                for _ in 0..count {
                    connected(socket.recv());
                }
                let frame = connected(receiver.recv(WAIT));
                let (received, payload) = frame.get().unwrap();
                #[cfg(not(feature = "count-allocations"))]
                let row = (before.elapsed().as_nanos(), cycles() - start);
                assert!(!frame.had_packet_loss());
                assert_eq!(received.timestamp, expected.timestamp);
                assert_eq!(received.is_idr, expected.is_idr);
                assert!(payload == nal, "receive payload mismatch");
                drop(frame);
                #[cfg(feature = "count-allocations")]
                let row = meter::stop();
                if i >= WARMUP {
                    rows.push(row);
                }
            }
        }};
    }
    if plume {
        run!(overlay(rx, SETTING));
    } else {
        run!(original(rx, SETTING));
    }
    for (frame, (a, b)) in rows.into_iter().enumerate() {
        #[cfg(not(feature = "count-allocations"))]
        writeln!(log, "timing,{round},{mode},{bytes},{frame},{a},{b},,").unwrap();
        #[cfg(feature = "count-allocations")]
        writeln!(log, "allocation,{round},{mode},{bytes},{frame},,,{a},{b}").unwrap();
    }
}

#[test]
#[ignore = "run verify.py with --benchmark CSV"]
fn compare_receiver() {
    let path = std::env::var_os("PLUME_RX_CSV").unwrap();
    #[cfg(not(feature = "count-allocations"))]
    let mut log = BufWriter::new(File::create_new(path).unwrap());
    #[cfg(feature = "count-allocations")]
    let mut log = BufWriter::new(File::options().append(true).open(path).unwrap());
    #[cfg(not(feature = "count-allocations"))]
    writeln!(
        log,
        "sample,round,mode,bytes,frame,recv_ns,thread_cycles,allocations,allocated_bytes"
    )
    .unwrap();

    let rounds = if cfg!(feature = "count-allocations") {
        2
    } else {
        6
    };
    for round in 0..rounds {
        for bytes in [40_000, 140_000, 280_000, 900_000] {
            let plume_first = round % 2 == 1;
            for plume in [plume_first, !plume_first] {
                measure(plume, bytes, round, &mut log);
            }
        }
        log.flush().unwrap();
    }
}
