//! In-process mock WLED for tests: `/json/state` and `/json/info` with the
//! shapes from `tests/fixtures/wled`. Shapes follow the WLED documentation,
//! not a recorded device.

use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};

use super::Client;

macro_rules! fixture {
    ($name:literal) => {
        serde_json::from_str::<Value>(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/wled/",
            $name,
            ".json"
        )))
        .unwrap()
    };
}

struct Inner {
    state: Value,
    posts: Vec<Value>,
}

type Shared = Arc<Mutex<Inner>>;

pub(crate) struct MockWled {
    inner: Shared,
    port: u16,
}

/// An address where nothing listens.
pub(crate) fn closed_port() -> String {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    format!("127.0.0.1:{}", listener.local_addr().unwrap().port())
}

impl MockWled {
    pub(crate) fn start() -> Self {
        let inner: Shared = Arc::new(Mutex::new(Inner {
            state: fixture!("state"),
            posts: Vec::new(),
        }));
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new()
            .route("/json/info", get(|| async { Json(fixture!("info")) }))
            .route("/json/state", get(state).post(set_state))
            .with_state(inner.clone());
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async {
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                axum::serve(listener, app).await.unwrap();
            });
        });
        Self { inner, port }
    }

    pub(crate) fn host(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    pub(crate) fn client(&self) -> Client {
        Client::new(&self.host()).unwrap()
    }

    /// The device state as it is now.
    pub(crate) fn state(&self) -> Value {
        self.inner.lock().unwrap().state.clone()
    }

    /// Change the device as its owner would, outside the API under test.
    pub(crate) fn edit(&self, edit: impl FnOnce(&mut Value)) {
        edit(&mut self.inner.lock().unwrap().state);
    }

    /// Every POST body since the last call.
    pub(crate) fn posts(&self) -> Vec<Value> {
        std::mem::take(&mut self.inner.lock().unwrap().posts)
    }
}

async fn state(State(inner): State<Shared>) -> Json<Value> {
    Json(inner.lock().unwrap().state.clone())
}

/// Like the device: a POST changes the fields it names.
async fn set_state(State(inner): State<Shared>, Json(body): Json<Value>) -> Json<Value> {
    let mut inner = inner.lock().unwrap();
    for (key, value) in body.as_object().into_iter().flatten() {
        match key.as_str() {
            // Per-call options, "not included in state response".
            "tt" | "v" => {}
            // Read-only.
            "pl" => {}
            "udpn" => {
                for (field, value) in value.as_object().into_iter().flatten() {
                    if field != "nn" {
                        inner.state["udpn"][field] = value.clone();
                    }
                }
            }
            "seg" => {
                for (index, change) in value.as_array().into_iter().flatten().enumerate() {
                    let id = change["id"].as_u64().unwrap_or(index as u64);
                    let segments = inner.state["seg"].as_array_mut().unwrap();
                    if let Some(segment) = segments.iter_mut().find(|s| s["id"] == id) {
                        for (field, value) in change.as_object().into_iter().flatten() {
                            segment[field] = value.clone();
                        }
                    }
                }
            }
            // Changing an effect by hand leaves the preset and the playlist.
            _ => inner.state[key] = value.clone(),
        }
    }
    if body["seg"].is_array() && body["ps"].is_null() {
        inner.state["ps"] = json!(-1);
        inner.state["pl"] = json!(-1);
    }
    inner.posts.push(body);
    Json(json!({ "success": true }))
}
