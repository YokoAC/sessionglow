//! In-process mock device for tests: the OpenAPI endpoints sessionglow uses,
//! with shapes and status codes from the official documentation, not from a
//! recorded device.

use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{Value, json};

use super::client::{Client, Info};

fn fixture() -> Value {
    serde_json::from_str(include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/nanoleaf/info.json"
    )))
    .unwrap()
}

/// The fixture, parsed the way the client parses it.
pub(crate) fn fixture_info() -> Info {
    serde_json::from_value(fixture()).unwrap()
}

struct Inner {
    info: Value,
    /// Every accepted PUT: (`state`, `effects` or `identify`, body).
    calls: Vec<(String, Value)>,
    pairing: bool,
}

type Shared = Arc<Mutex<Inner>>;

pub(crate) struct MockDevice {
    inner: Shared,
    port: u16,
}

impl MockDevice {
    pub(crate) const TOKEN: &'static str = "mockAuthToken0123456789";

    pub(crate) fn start() -> Self {
        let inner: Shared = Arc::new(Mutex::new(Inner {
            info: fixture(),
            calls: Vec::new(),
            pairing: false,
        }));
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new()
            .route("/api/v1/new", post(new_user))
            .route("/api/v1/{token}", get(info))
            .route("/api/v1/{token}/{resource}", put(write))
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

    pub(crate) fn base(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub(crate) fn client(&self) -> Client {
        Client::at(&self.base(), Self::TOKEN).unwrap()
    }

    pub(crate) fn calls(&self) -> Vec<(String, Value)> {
        self.inner.lock().unwrap().calls.clone()
    }

    /// The device's state as "Get All Panel Info" would return it now.
    pub(crate) fn info(&self) -> Value {
        self.inner.lock().unwrap().info.clone()
    }

    pub(crate) fn hold_power_button(&self) {
        self.inner.lock().unwrap().pairing = true;
    }
}

async fn new_user(State(inner): State<Shared>) -> (StatusCode, Json<Value>) {
    if inner.lock().unwrap().pairing {
        (
            StatusCode::OK,
            Json(json!({ "auth_token": MockDevice::TOKEN })),
        )
    } else {
        (StatusCode::FORBIDDEN, Json(Value::Null))
    }
}

async fn info(State(inner): State<Shared>, Path(token): Path<String>) -> (StatusCode, Json<Value>) {
    if token != MockDevice::TOKEN {
        return (StatusCode::UNAUTHORIZED, Json(Value::Null));
    }
    (StatusCode::OK, Json(inner.lock().unwrap().info.clone()))
}

async fn write(
    State(inner): State<Shared>,
    Path((token, resource)): Path<(String, String)>,
    body: Option<Json<Value>>,
) -> StatusCode {
    if token != MockDevice::TOKEN {
        return StatusCode::UNAUTHORIZED;
    }
    let body = body.map_or(Value::Null, |Json(body)| body);
    let mut inner = inner.lock().unwrap();
    let info = &mut inner.info;
    let status = match resource.as_str() {
        "state" => {
            for (field, change) in body.as_object().into_iter().flatten() {
                info["state"][field]["value"] = change["value"].clone();
                // Docs: a colour "will stop ... any other effect that was running".
                let mode = match field.as_str() {
                    "hue" | "sat" => "hs",
                    "ct" => "ct",
                    _ => continue,
                };
                info["state"]["colorMode"] = json!(mode);
                info["effects"]["select"] = json!("*Solid*");
            }
            StatusCode::NO_CONTENT
        }
        "effects" => {
            let known = |name: &Value| {
                info["effects"]["effectsList"]
                    .as_array()
                    .unwrap()
                    .contains(name)
            };
            let select = if body["write"]["command"] == "display" {
                // Reserved name for a temporary effect.
                Some(json!("*Dynamic*"))
            } else {
                body.get("select").filter(|name| known(name)).cloned()
            };
            match select {
                Some(name) => {
                    info["effects"]["select"] = name;
                    info["state"]["colorMode"] = json!("effect");
                    info["state"]["on"]["value"] = json!(true);
                    StatusCode::NO_CONTENT
                }
                None if body.get("select").is_some() => StatusCode::NOT_FOUND,
                None => StatusCode::BAD_REQUEST,
            }
        }
        "identify" => StatusCode::NO_CONTENT,
        _ => StatusCode::NOT_FOUND,
    };
    if status.is_success() {
        inner.calls.push((resource, body));
    }
    status
}
