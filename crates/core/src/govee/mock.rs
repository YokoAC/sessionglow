//! A Govee device on a loopback UDP socket, speaking the LAN API as the
//! official guide describes it. One socket stands in for the device's scan
//! port (4001) and control port (4003); replies go back to the sender.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde_json::{Value, json};

use super::{Lan, Rgb, Status};

const SCAN_REPLY: &str = include_str!("../../../../tests/fixtures/govee/scan.json");
const STATUS_REPLY: &str = include_str!("../../../../tests/fixtures/govee/dev_status.json");

struct Inner {
    status: Status,
    /// Every control command that arrived, in order.
    log: Vec<(String, Value)>,
    silent: bool,
    /// Control commands still to be lost on the way.
    lose: u32,
}

pub struct MockDevice {
    addr: SocketAddr,
    inner: Arc<Mutex<Inner>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl MockDevice {
    /// Starts as the guide's status reply: on, 100 %, red, white mode at 7200 K.
    pub fn start() -> Self {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        // No read timeout: Windows can lose a packet that arrives as one runs out.
        let addr = socket.local_addr().unwrap();
        let reply: Value = serde_json::from_str(STATUS_REPLY).unwrap();
        let inner = Arc::new(Mutex::new(Inner {
            status: serde_json::from_value(reply["msg"]["data"].clone()).unwrap(),
            log: Vec::new(),
            silent: false,
            lose: 0,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let (state, stopped) = (inner.clone(), stop.clone());
        let worker = std::thread::spawn(move || {
            let mut packet = [0u8; 2048];
            while !stopped.load(Ordering::Relaxed) {
                let Ok((length, from)) = socket.recv_from(&mut packet) else {
                    continue;
                };
                let request: Value = serde_json::from_slice(&packet[..length]).unwrap();
                let answer = state.lock().unwrap().handle(&request["msg"]);
                if let Some(answer) = answer {
                    socket.send_to(answer.as_bytes(), from).unwrap();
                }
            }
        });
        Self {
            addr,
            inner,
            stop,
            worker: Some(worker),
        }
    }

    /// A client whose scan and commands all go to this device, with short waits.
    pub fn lan(&self) -> Lan {
        Lan {
            socket: Mutex::new(UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap()),
            scan_to: vec![self.addr],
            scan_port: self.addr.port(),
            control_port: self.addr.port(),
            wait: Duration::from_millis(150),
        }
    }

    /// LAN Control switched off, or the lamp unplugged.
    pub fn silence(&self) {
        self.inner.lock().unwrap().silent = true;
    }

    pub fn lose(&self, commands: u32) {
        self.inner.lock().unwrap().lose = commands;
    }

    pub fn set(&self, edit: impl FnOnce(&mut Status)) {
        edit(&mut self.inner.lock().unwrap().status);
    }

    pub fn status(&self) -> Status {
        self.inner.lock().unwrap().status.clone()
    }

    /// The control commands received since the last call.
    pub fn log(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.inner.lock().unwrap().log)
    }
}

impl Inner {
    fn handle(&mut self, msg: &Value) -> Option<String> {
        if self.silent {
            return None;
        }
        let (cmd, data) = (msg["cmd"].as_str().unwrap(), &msg["data"]);
        match cmd {
            "scan" => return (data["account_topic"] == "reserve").then(|| SCAN_REPLY.to_owned()),
            "devStatus" => {
                return Some(
                    json!({ "msg": { "cmd": "devStatus", "data": self.status } }).to_string(),
                );
            }
            _ => {}
        }
        if self.lose > 0 {
            self.lose -= 1;
            return None;
        }
        self.log.push((cmd.to_owned(), data.clone()));
        let number = |v: &Value| v.as_u64().unwrap();
        match cmd {
            "turn" => self.status.on = number(&data["value"]) as u8,
            "brightness" => {
                let value = number(&data["value"]);
                assert!((1..=100).contains(&value), "brightness is 1 to 100");
                self.status.brightness = value as u8;
            }
            "colorwc" => {
                let kelvin = number(&data["colorTemInKelvin"]) as u32;
                assert!(
                    kelvin == 0 || (2000..=9000).contains(&kelvin),
                    "kelvin is 2000 to 9000"
                );
                self.status.kelvin = kelvin;
                // shortcut: a real device in white mode works out red, green and
                // blue from the kelvin value; the mock keeps what it was sent,
                // which on restore is what the device itself reported.
                self.status.color = serde_json::from_value::<Rgb>(data["color"].clone()).unwrap();
            }
            other => panic!("not a LAN API command: {other}"),
        }
        None
    }
}

impl Drop for MockDevice {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Any packet wakes the worker, which then sees the flag.
        let _ = UdpSocket::bind("127.0.0.1:0").and_then(|s| s.send_to(b"{}", self.addr));
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
