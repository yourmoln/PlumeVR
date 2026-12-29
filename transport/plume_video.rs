//! PlumeVR video egress for ALVR 20.14.1. Only the PC video thread opts in.
//! Keep the peer, DSCP, shared writer and the negotiated wire size intact.

use super::{StreamSender, SHARD_PREFIX_SIZE as PREFIX};
use alvr_common::anyhow::{ensure, Result};
use serde::Serialize;
use std::{io, net::UdpSocket};

const MAX_UDP: usize = 65_507;
const MAX_GROUP: usize = 32;

pub struct VideoSender<H> {
    stream: StreamSender<H>,
    udp: Option<Datagrams>,
}

impl<H: Serialize> StreamSender<H> {
    pub fn into_video_sender(self) -> VideoSender<H> {
        self.into_video_sender_with_fallback(false)
    }

    pub fn into_video_sender_with_fallback(self, force_plain: bool) -> VideoSender<H> {
        // Release the lock before doing any capability checks.
        let udp = self.inner.lock().udp_socket().is_some();
        let udp = udp.then(|| Datagrams::new(self.max_packet_size, force_plain));
        VideoSender { stream: self, udp }
    }
}

impl<H: Serialize> VideoSender<H> {
    pub fn send_video(&mut self, header: &H, payload: &[u8]) -> Result<()> {
        let stream = &mut self.stream;
        let Some(udp) = &mut self.udp else {
            // Wired / TCP keeps ALVR's original framing and per-shard write_all.
            let mut buffer = stream.get_buffer(header)?;
            buffer
                .get_range_mut(0, payload.len())
                .copy_from_slice(payload);
            return stream.send(buffer);
        };

        // Even a failed frame can have shards in flight. Never reuse its index.
        let index = stream.next_packet_index;
        stream.next_packet_index = index.wrapping_add(1);
        udp.transmit(
            stream.stream_id,
            index,
            header,
            payload,
            |bytes, segment| {
                // One lock per syscall. Packing and ordinary retries run outside it.
                let writer = stream.inner.lock();
                let socket = writer
                    .udp_socket()
                    .ok_or_else(|| io::Error::other("missing UDP socket"))?;
                match segment {
                    Some(size) => segmented::send(socket, bytes, size),
                    None => socket.send(bytes),
                }
            },
        )
    }
}

struct Datagrams {
    packet: usize, // includes StreamSocketBuilder's legacy +4
    limit: usize,
    scratch: Vec<u8>,
}

impl Datagrams {
    fn new(packet: usize, force_plain: bool) -> Self {
        let limit = if !force_plain
            && packet > PREFIX
            && packet <= MAX_UDP / 2
            && std::env::var_os("PLUMEVR_UDP_SEGMENTATION").as_deref() != Some("0".as_ref())
            && segmented::supported(packet)
        {
            (MAX_UDP / packet).min(MAX_GROUP)
        } else {
            1
        };
        Self {
            packet,
            limit,
            scratch: Vec::with_capacity(packet.min(MAX_UDP) * limit),
        }
    }

    fn transmit(
        &mut self,
        stream: u16,
        index: u32,
        header: &impl Serialize,
        mut payload: &[u8],
        mut send: impl FnMut(&[u8], Option<usize>) -> io::Result<usize>,
    ) -> Result<()> {
        let packet = self.packet;
        let header_size = usize::try_from(bincode::serialized_size(header)?)?;
        ensure!(
            packet > PREFIX && header_size <= packet - PREFIX,
            "invalid video packet size"
        );
        let shard = packet - PREFIX;
        let mut remaining = header_size
            .checked_add(payload.len())
            .ok_or_else(|| io::Error::other("video size overflow"))?;
        // Never silently clamp the negotiated stride. A different stride would
        // leave gaps in the client's reassembly buffer.
        ensure!(
            packet <= MAX_UDP || remaining <= MAX_UDP - PREFIX,
            "video shard exceeds UDP limit"
        );
        let count = u32::try_from(remaining.div_ceil(shard))?;
        let mut part = 0u32;
        let mut group = 1;
        while remaining != 0 {
            let n = group.min((count - part) as usize);
            let size = remaining.min(shard * n) + PREFIX * n;
            // Only grow to the largest group seen, never to the full NAL size.
            if self.scratch.len() < size {
                self.scratch.resize(size, 0);
            }
            let bytes = &mut self.scratch[..size];
            for datagram in bytes.chunks_mut(packet) {
                let length = (datagram.len() - 4) as u32;
                datagram[..4].copy_from_slice(&length.to_be_bytes());
                datagram[4..6].copy_from_slice(&stream.to_be_bytes());
                datagram[6..10].copy_from_slice(&index.to_be_bytes());
                datagram[10..14].copy_from_slice(&count.to_be_bytes());
                datagram[14..18].copy_from_slice(&part.to_be_bytes());
                let mut data = &mut datagram[PREFIX..];
                remaining -= data.len();
                if part == 0 {
                    // Use ALVR's actual bincode header, including timestamp and IDR.
                    bincode::serialize_into(&mut data[..header_size], header)?;
                    data = &mut data[header_size..];
                }
                let (chunk, tail) = payload.split_at(data.len());
                data.copy_from_slice(chunk);
                payload = tail;
                part += 1;
            }

            let mut sent = false;
            if n > 1 {
                match send(bytes, Some(packet)) {
                    Ok(written) => {
                        if written != bytes.len() {
                            // Ambiguous progress: discard this frame, never replay it.
                            self.limit = 1;
                            return Err(io::Error::from(io::ErrorKind::WriteZero).into());
                        }
                        sent = true;
                    }
                    Err(error) => {
                        // This atomic message was rejected. Retry only its shards
                        // and use ordinary datagrams for the rest of the session.
                        self.limit = 1;
                        alvr_common::debug!("Video UDP segmentation disabled: {error}");
                    }
                }
            }
            if !sent {
                for datagram in bytes.chunks(packet) {
                    ensure!(
                        send(datagram, None)? == datagram.len(),
                        "short video UDP send"
                    );
                }
            }
            group = (group * 2).min(self.limit);
        }
        Ok(())
    }
}

#[cfg(all(windows, target_pointer_width = "64"))]
mod segmented {
    use super::*;
    use socket2::{MsgHdr, SockRef};
    use std::{io::IoSlice, net::Ipv4Addr, time::Duration};

    pub(super) fn send(socket: &UdpSocket, bytes: &[u8], packet: usize) -> io::Result<usize> {
        // Win64 WSACMSGHDR + DWORD, WSA_CMSG_LEN(4)=20, WSA_CMSG_SPACE(4)=24.
        // UDP_SEND_MSG_SIZE is ancillary data for this WSASendMsg only. A
        // setsockopt on even a cloned ALVR socket would affect every stream.
        #[repr(align(8))]
        struct Control([u8; 24]);
        const IPPROTO_UDP: i32 = 17;
        const UDP_SEND_MSG_SIZE: i32 = 2;
        let mut control = Control([0; 24]);
        control.0[..8].copy_from_slice(&20usize.to_ne_bytes());
        control.0[8..12].copy_from_slice(&IPPROTO_UDP.to_ne_bytes());
        control.0[12..16].copy_from_slice(&UDP_SEND_MSG_SIZE.to_ne_bytes());
        control.0[16..20].copy_from_slice(&(packet as u32).to_ne_bytes());
        let buffers = [IoSlice::new(bytes)];
        let msg = MsgHdr::new()
            .with_buffers(&buffers)
            .with_control(&control.0);
        SockRef::from(socket).sendmsg(&msg, 0)
    }

    pub(super) fn supported(packet: usize) -> bool {
        // A provider may accept ancillary data and ignore it. Verify the two
        // resulting datagrams on a private loopback pair, never on the client.
        fn probe(packet: usize) -> io::Result<bool> {
            let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
            let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))?;
            receiver.connect(sender.local_addr()?)?;
            sender.connect(receiver.local_addr()?)?;
            receiver.set_read_timeout(Some(Duration::from_millis(20)))?;
            let mut bytes = vec![0; packet + 1];
            bytes[packet] = 1;
            Ok(send(&sender, &bytes, packet)? == bytes.len()
                && receiver.recv(&mut bytes)? == packet
                && receiver.recv(&mut bytes)? == 1
                && bytes[0] == 1)
        }
        probe(packet).unwrap_or(false)
    }
}

#[cfg(not(all(windows, target_pointer_width = "64")))]
mod segmented {
    use super::*;

    pub(super) fn supported(_: usize) -> bool {
        false
    }

    pub(super) fn send(_: &UdpSocket, _: &[u8], _: usize) -> io::Result<usize> {
        Err(io::ErrorKind::Unsupported.into())
    }
}
