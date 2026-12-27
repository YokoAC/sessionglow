//! Lamp tokens stay on the local network, whatever proxy the environment names.
//! A test program of its own: the variable would reach every other test's client.

use std::net::TcpListener;
use std::time::Duration;

use sessionglow_core::homeassistant::HaClient;
use sessionglow_core::nanoleaf::{Client, Panel};

#[test]
fn local_lamps_are_never_asked_through_a_proxy() {
    let proxy = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    proxy.set_nonblocking(true).unwrap();
    let address = format!("http://{}", proxy.local_addr().unwrap());
    // SAFETY: the only test in this program, and it has started no thread yet.
    unsafe {
        std::env::set_var("HTTP_PROXY", &address);
        std::env::set_var("http_proxy", &address);
    }
    let asked = || {
        std::thread::sleep(Duration::from_millis(100));
        proxy.accept().is_ok()
    };

    // Nothing listens on port 1: only the way there matters.
    let _ = Client::new("127.0.0.1:1", "token").unwrap().info();
    assert!(!asked(), "the Nanoleaf token is part of the address");
    let _ = HaClient::new("http://127.0.0.1:1", "token")
        .unwrap()
        .check();
    assert!(!asked(), "Home Assistant's token is in a header");
}
