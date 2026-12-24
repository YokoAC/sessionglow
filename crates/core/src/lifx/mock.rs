//! A bulb for the tests: a loopback UDP socket that speaks the protocol as the
//! documentation describes it. No real bulb was available to compare against.

use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use super::packet::{Header, Hsbk, Message, Serial, decode, encode};

pub const WARM: Hsbk = Hsbk {
    hue: 7000,
    saturation: 12000,
    brightness: 52428,
    kelvin: 2700,
};

pub struct Bulb {
    pub serial: Serial,
    pub product: u32,
    pub label: String,
    pub power: u16,
    pub color: Hsbk,
    /// Incoming packets still to be lost.
    pub lose: u32,
    /// Every change the bulb was told to make, in order.
    pub seen: Vec<Message>,
}

pub struct MockBulb {
    pub addr: SocketAddr,
    pub bulb: Arc<Mutex<Bulb>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl MockBulb {
    /// A lit colour bulb (product 27, an A19) in a warm white.
    pub fn start(last_serial_byte: u8) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        // No read timeout: Windows can lose a packet that arrives as one runs out.
        let addr = socket.local_addr().unwrap();
        let bulb = Arc::new(Mutex::new(Bulb {
            serial: [0xd0, 0x73, 0xd5, 0, 0, last_serial_byte],
            product: 27,
            label: "Desk".into(),
            power: 65535,
            color: WARM,
            lose: 0,
            seen: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (state, stopped) = (bulb.clone(), stop.clone());
        let worker = std::thread::spawn(move || {
            let mut buffer = [0u8; 1024];
            while !stopped.load(Ordering::Relaxed) {
                let Ok((len, from)) = socket.recv_from(&mut buffer) else {
                    continue;
                };
                let Some((header, Some(message))) = decode(&buffer[..len]) else {
                    continue;
                };
                let mut bulb = state.lock().unwrap();
                if bulb.lose > 0 {
                    bulb.lose -= 1;
                    continue;
                }
                if !header.tagged && header.target != bulb.serial {
                    continue;
                }
                let reply = Header {
                    target: bulb.serial,
                    tagged: false,
                    res_required: false,
                    ack_required: false,
                    ..header
                };
                let answer = match &message {
                    Message::GetService => Some(Message::StateService {
                        service: 1,
                        port: u32::from(addr.port()),
                    }),
                    Message::GetVersion => Some(Message::StateVersion {
                        vendor: 1,
                        product: bulb.product,
                    }),
                    Message::GetColor => Some(Message::LightState {
                        color: bulb.color,
                        power: bulb.power,
                        label: bulb.label.clone(),
                    }),
                    Message::SetColor { color, .. } => {
                        bulb.color = *color;
                        None
                    }
                    Message::SetLightPower { level, .. } => {
                        bulb.power = *level;
                        None
                    }
                    _ => None,
                };
                if answer.is_none() {
                    bulb.seen.push(message);
                }
                if header.ack_required {
                    let _ = socket.send_to(&encode(&reply, &Message::Acknowledgement), from);
                }
                if let Some(answer) = answer {
                    let _ = socket.send_to(&encode(&reply, &answer), from);
                }
            }
        });
        Self {
            addr,
            bulb,
            stop,
            worker: Some(worker),
        }
    }

    pub fn edit(&self, change: impl FnOnce(&mut Bulb)) {
        change(&mut self.bulb.lock().unwrap());
    }

    pub fn seen(&self) -> Vec<Message> {
        std::mem::take(&mut self.bulb.lock().unwrap().seen)
    }

    /// Power and colour as the bulb now has them.
    pub fn look(&self) -> (u16, Hsbk) {
        let bulb = self.bulb.lock().unwrap();
        (bulb.power, bulb.color)
    }
}

impl Drop for MockBulb {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Any packet wakes the worker, which then sees the flag.
        let _ = UdpSocket::bind("127.0.0.1:0").and_then(|s| s.send_to(b"stop", self.addr));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
