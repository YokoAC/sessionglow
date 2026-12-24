//! The UDP side: one socket, requests with retries, discovery. Blocking.

use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use super::packet::{Header, Hsbk, Message, Serial, decode, encode};

/// UDP loses packets: every request is sent up to this many times.
const TRIES: u32 = 3;
const ANSWER_WAIT: Duration = Duration::from_millis(400);

pub struct Lan {
    socket: UdpSocket,
    source: u32,
    sequence: u8,
}

/// What `GetColor` tells about a bulb.
#[derive(Debug, Clone, PartialEq)]
pub struct Light {
    pub color: Hsbk,
    pub power: u16,
    pub label: String,
}

impl Lan {
    pub fn new() -> Result<Self, String> {
        let socket = UdpSocket::bind("0.0.0.0:0").map_err(|e| e.to_string())?;
        socket.set_broadcast(true).map_err(|e| e.to_string())?;
        // Any value but 0 and 1, which the protocol reserves; it only has to
        // tell our replies from those meant for other programs.
        let clock = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        Ok(Self {
            socket,
            source: (clock ^ std::process::id().rotate_left(16)) | 2,
            sequence: 0,
        })
    }

    /// Next packet from the network before `deadline`; `None` when time is up.
    fn receive(&self, deadline: Instant) -> Option<(Header, Option<Message>, SocketAddr)> {
        let mut buffer = [0u8; 1024];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            self.socket.set_read_timeout(Some(left)).ok()?;
            match self.socket.recv_from(&mut buffer) {
                Ok((len, from)) => {
                    if let Some((header, message)) = decode(&buffer[..len])
                        && header.source == self.source
                    {
                        return Some((header, message, from));
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return None;
                }
                // Windows reports an earlier send to a closed port here; not ours to handle.
                Err(_) => {}
            }
        }
    }

    /// Send and wait for the answer of the wanted type, retrying on silence.
    fn request(
        &mut self,
        to: SocketAddr,
        target: Serial,
        message: &Message,
        want: u16,
    ) -> Result<Message, String> {
        self.sequence = self.sequence.wrapping_add(1);
        let header = Header {
            source: self.source,
            target,
            ack_required: want == Message::Acknowledgement.kind(),
            sequence: self.sequence,
            ..Default::default()
        };
        let packet = encode(&header, message);
        for _ in 0..TRIES {
            self.socket
                .send_to(&packet, to)
                .map_err(|e| e.to_string())?;
            let deadline = Instant::now() + ANSWER_WAIT;
            while let Some((reply, answer, _)) = self.receive(deadline) {
                if let Some(answer) = answer
                    && reply.sequence == header.sequence
                    && answer.kind() == want
                {
                    return Ok(answer);
                }
            }
        }
        Err("the bulb did not answer".into())
    }

    /// Change something on a bulb and wait for its acknowledgement.
    pub fn set(&mut self, to: SocketAddr, target: Serial, message: &Message) -> Result<(), String> {
        self.request(to, target, message, Message::Acknowledgement.kind())
            .map(drop)
    }

    pub fn light(&mut self, to: SocketAddr, target: Serial) -> Result<Light, String> {
        match self.request(to, target, &Message::GetColor, 107)? {
            Message::LightState {
                color,
                power,
                label,
            } => Ok(Light {
                color,
                power,
                label,
            }),
            _ => unreachable!("request returns the wanted type"),
        }
    }

    /// Vendor and product number, for the colour lookup.
    pub fn version(&mut self, to: SocketAddr, target: Serial) -> Result<(u32, u32), String> {
        match self.request(to, target, &Message::GetVersion, 33)? {
            Message::StateVersion { vendor, product } => Ok((vendor, product)),
            _ => unreachable!("request returns the wanted type"),
        }
    }

    /// Ask "who is there" at `to` (a broadcast address, or one bulb) and collect
    /// the answers for `wait`: serial and the address the bulb wants to be
    /// reached at.
    pub fn discover(&mut self, to: SocketAddr, wait: Duration) -> Vec<(Serial, SocketAddr)> {
        let header = Header {
            tagged: true,
            source: self.source,
            ..Default::default()
        };
        let packet = encode(&header, &Message::GetService);
        let mut found: Vec<(Serial, SocketAddr)> = Vec::new();
        // Asked twice, since the question itself can get lost.
        for _ in 0..2 {
            if let Err(e) = self.socket.send_to(&packet, to) {
                eprintln!("lifx: search: {e}");
            }
            let deadline = Instant::now() + wait / 2;
            while let Some((reply, answer, from)) = self.receive(deadline) {
                // Service 1 is UDP; the other numbers are reserved.
                if let Some(Message::StateService { service: 1, port }) = answer
                    && let Ok(port) = u16::try_from(port)
                    && !found.iter().any(|(serial, _)| *serial == reply.target)
                {
                    found.push((reply.target, SocketAddr::new(from.ip(), port)));
                }
            }
        }
        found
    }
}
