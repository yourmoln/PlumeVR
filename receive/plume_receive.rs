//! PlumeVR client receive path for ALVR 20.14.1.
//! Keep ALVR's public receiver, buffer ownership, loss detection and bincode.

use super::{
    wrapping_cmp, ReconstructedPacket, SocketReader, StreamRecvComponents, StreamSocket,
    SHARD_PREFIX_SIZE as PREFIX,
};
use alvr_common::{con_bail, ConResult, ToCon};
use std::{cmp::Ordering, mem};

const MAX_FRAME: usize = 16 * 1024 * 1024; // serialized header + payload
const MAX_SHARDS: usize = 32_768;
const INLINE_WORDS: usize = 8; // 512 shards, 709,632 data bytes at the default setting

pub(super) struct Reader {
    datagram: bool,
    bytes: Vec<u8>,
    filled: usize,
}

impl Reader {
    pub(super) fn new(datagram: bool, setting: usize) -> ConResult<Self> {
        // ALVR adds 4 bytes after negotiation. Validate before that addition.
        if !(PREFIX - 3..=65_507).contains(&setting) {
            con_bail!("Invalid negotiated packet size");
        }
        Ok(Self {
            datagram,
            // One sentinel byte detects truncation on datagram transports.
            bytes: vec![0; setting + 4 + 1],
            filled: 0,
        })
    }

    fn fill(&mut self, socket: &mut dyn SocketReader, end: usize) -> ConResult {
        // Keep progress on TryAgain, even in the middle of a length prefix.
        while self.filled < end {
            let count = socket.recv(&mut self.bytes[self.filled..end])?;
            if count == 0 {
                con_bail!("End of TCP stream during video/audio transport");
            }
            self.filled += count;
        }
        Ok(())
    }

    fn next(&mut self, socket: &mut dyn SocketReader) -> ConResult<&[u8]> {
        if self.datagram {
            let size = match socket.recv(&mut self.bytes) {
                Ok(size) => size,
                // An oversized UDP datagram has already been consumed by Winsock.
                #[cfg(windows)]
                Err(alvr_common::ConnectionError::Other(e))
                    if e.downcast_ref::<std::io::Error>()
                        .and_then(|e| e.raw_os_error())
                        == Some(10040) =>
                {
                    return Ok(&[]);
                }
                Err(e) => return Err(e),
            };
            return Ok(&self.bytes[..size]);
        }

        // On a complete prefix, consume the entire TCP record in one read.
        // Otherwise consume the prefix incrementally instead of spinning on peek.
        if self.filled != 0 || socket.peek(&mut self.bytes[..4])? < 4 {
            self.fill(socket, 4)?;
        }
        let length = u32::from_be_bytes(self.bytes[..4].try_into().unwrap()) as usize;
        if length <= PREFIX - 4 || length > self.bytes.len() - 5 {
            // With an invalid length there is no safe TCP resynchronization point.
            con_bail!("Invalid ALVR TCP record length");
        }
        self.fill(socket, length + 4)?;
        self.filled = 0;
        Ok(&self.bytes[..length + 4])
    }
}

struct Shard<'a> {
    stream: u16,
    frame: u32,
    count: usize,
    part: usize,
    offset: usize,
    payload: &'a [u8],
}

impl<'a> Shard<'a> {
    fn parse(bytes: &'a [u8], packet: usize) -> Option<Self> {
        if bytes.len() <= PREFIX || bytes.len() > packet {
            return None;
        }
        let length = u32::from_be_bytes(bytes[0..4].try_into().ok()?) as usize;
        let stream = u16::from_be_bytes(bytes[4..6].try_into().ok()?);
        let frame = u32::from_be_bytes(bytes[6..10].try_into().ok()?);
        let count = u32::from_be_bytes(bytes[10..14].try_into().ok()?) as usize;
        let part = u32::from_be_bytes(bytes[14..18].try_into().ok()?) as usize;
        let stride = packet - PREFIX;
        // The last shard may be short. All other shards must fill the stride.
        if length != bytes.len() - 4
            || count == 0
            || count > MAX_SHARDS
            || part >= count
            || (part + 1 != count && bytes.len() != packet)
            || (count - 1).checked_mul(stride)? >= MAX_FRAME
        {
            return None;
        }
        let start = part.checked_mul(stride)?;
        let payload = &bytes[PREFIX..];
        if start.checked_add(payload.len())? > MAX_FRAME {
            return None;
        }
        Some(Self {
            stream,
            frame,
            count,
            part,
            offset: PREFIX + start,
            payload,
        })
    }
}

#[derive(Default)]
struct Slot {
    frame: u32,
    count: usize,
    pending: usize,
    size: usize,
    inline: [u64; INLINE_WORDS],
    overflow: Vec<u64>,
    buffer: Vec<u8>,
}

impl Slot {
    fn reset(&mut self, shard: &Shard) {
        self.frame = shard.frame;
        self.count = shard.count;
        self.pending = shard.count;
        self.size = 0;
        self.inline.fill(0);
        self.overflow.clear();
    }

    fn insert(&mut self, shard: &Shard) -> ConResult<bool> {
        if self.count != shard.count {
            return Ok(false);
        }
        let word = shard.part / 64;
        let bits = if word < INLINE_WORDS {
            &mut self.inline[word]
        } else {
            let extra = word - INLINE_WORDS;
            if self.overflow.len() <= extra {
                self.overflow
                    .try_reserve(extra + 1 - self.overflow.len())
                    .to_con()?;
                self.overflow.resize(extra + 1, 0);
            }
            &mut self.overflow[extra]
        };
        let mask = 1u64 << (shard.part % 64);
        if *bits & mask != 0 {
            return Ok(false);
        }

        // Grow to the observed end, never to count * stride. Recycled buffers
        // may be longer than this frame. Only the used prefix is delivered.
        let end = shard.offset + shard.payload.len();
        if self.buffer.len() < end {
            if self.buffer.capacity() < end {
                let target = end
                    .max(self.buffer.capacity().saturating_mul(2))
                    .min(MAX_FRAME + PREFIX);
                self.buffer
                    .try_reserve_exact(target - self.buffer.len())
                    .to_con()?;
            }
            self.buffer.resize(end, 0);
        }
        self.buffer[shard.offset..end].copy_from_slice(shard.payload);
        self.size = self.size.max(end);
        *bits |= mask;
        self.pending -= 1;
        Ok(self.pending == 0)
    }
}

#[derive(Default)]
pub(super) struct Assembly {
    // The active prefix is bounded by ALVR's existing per-stream buffer pool.
    // Inactive entries retain only their bitmap storage, not payload buffers.
    slots: Vec<Slot>,
    active: usize,
    delivered: Option<u32>,
}

impl Assembly {
    fn release(&mut self, index: usize) -> Vec<u8> {
        self.active -= 1;
        self.slots.swap(index, self.active);
        mem::take(&mut self.slots[self.active].buffer)
    }
}

impl StreamRecvComponents {
    fn accept(&mut self, shard: Shard) -> ConResult {
        let a = &mut self.assembly;
        if a.delivered
            .is_some_and(|last| wrapping_cmp(shard.frame, last.wrapping_add(1)) == Ordering::Less)
        {
            return Ok(());
        }
        let live = &a.slots[..a.active];
        let index = if let Some(index) = live.iter().position(|slot| slot.frame == shard.frame) {
            index
        } else {
            let index = if let Ok(buffer) = self.used_buffer_receiver.try_recv() {
                if a.active == a.slots.len() {
                    a.slots.push(Slot::default());
                }
                let index = a.active;
                a.active += 1;
                a.slots[index].buffer = buffer;
                index
            } else if let Some((index, _)) = live
                .iter()
                .enumerate()
                .filter(|(_, slot)| wrapping_cmp(shard.frame, slot.frame) == Ordering::Greater)
                .max_by_key(|(_, slot)| shard.frame.wrapping_sub(slot.frame))
            {
                // Prefer dropping an old incomplete frame over a newer one.
                index
            } else {
                return Ok(());
            };
            a.slots[index].reset(&shard);
            index
        };

        if a.slots[index].insert(&shard)? {
            let size = a.slots[index].size;
            let buffer = a.release(index);
            // Both fixed queues have room for the whole pool. The buffer
            // here cannot simultaneously occupy a channel slot. Never wait
            // on the consumer, including when it disconnects.
            self.packet_queue
                .try_send(ReconstructedPacket {
                    index: shard.frame,
                    buffer,
                    size,
                })
                .ok();
            a.delivered = Some(shard.frame);
            for other in (0..a.active).rev() {
                if wrapping_cmp(a.slots[other].frame, shard.frame) == Ordering::Less {
                    self.used_buffer_sender.try_send(a.release(other)).ok();
                }
            }
        }
        Ok(())
    }
}

impl StreamSocket {
    pub fn recv(&mut self) -> ConResult {
        let bytes = self.reader.next(self.receive_socket.as_mut())?;
        if let Some(shard) = Shard::parse(bytes, self.max_packet_size) {
            if let Some(components) = self.stream_recv_components.get_mut(&shard.stream) {
                components.accept(shard)?;
            }
        }
        Ok(())
    }
}
