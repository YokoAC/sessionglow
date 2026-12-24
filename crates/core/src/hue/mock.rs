//! In-process mock bridge for tests: plain HTTP, CLIP v2 shapes from
//! `tests/fixtures/hue`. Shapes follow the OpenHue spec, not a recorded bridge.

use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use super::client::{HueClient, Light};

macro_rules! fixture {
    ($name:literal) => {
        serde_json::from_str::<Value>(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/hue/",
            $name,
            ".json"
        )))
        .unwrap()
    };
}

/// The lights from the fixture, parsed the way the client parses them.
pub(crate) fn fixture_lights() -> Vec<Light> {
    serde_json::from_value(fixture!("lights")["data"].take()).unwrap()
}

#[derive(Default)]
struct Inner {
    lights: Vec<Value>,
    puts: Vec<(String, Value)>,
    link_button: bool,
}

type Shared = Arc<Mutex<Inner>>;

pub(crate) struct MockBridge {
    inner: Shared,
    port: u16,
}

impl MockBridge {
    pub(crate) const KEY: &'static str = "mock-application-key";

    pub(crate) fn start() -> Self {
        let inner: Shared = Arc::new(Mutex::new(Inner {
            lights: fixture!("lights")["data"].as_array().unwrap().clone(),
            ..Default::default()
        }));
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new()
            .route("/api", post(pair))
            .route(
                "/api/0/config",
                get(|| async { Json(json!({ "bridgeid": "001788FFFE123456" })) }),
            )
            .route("/clip/v2/resource/{*path}", any(resource))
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

    pub(crate) fn http() -> reqwest::blocking::Client {
        super::ensure_crypto();
        reqwest::blocking::Client::new()
    }

    pub(crate) fn client(&self) -> HueClient {
        HueClient::with_http(Self::http(), self.base(), Self::KEY)
    }

    pub(crate) fn puts(&self) -> Vec<(String, Value)> {
        self.inner.lock().unwrap().puts.clone()
    }

    pub(crate) fn press_link_button(&self) {
        self.inner.lock().unwrap().link_button = true;
    }
}

async fn pair(State(inner): State<Shared>) -> Json<Value> {
    Json(if inner.lock().unwrap().link_button {
        json!([{ "success": { "username": MockBridge::KEY, "clientkey": "mock-client-key" } }])
    } else {
        json!([{ "error": { "type": 101, "address": "", "description": "link button not pressed" } }])
    })
}

async fn resource(
    State(inner): State<Shared>,
    Path(path): Path<String>,
    method: Method,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> (StatusCode, Json<Value>) {
    let fail = |status, description: &str| {
        let body = json!({ "errors": [{ "description": description }], "data": [] });
        (status, Json(body))
    };
    if headers
        .get("hue-application-key")
        .and_then(|v| v.to_str().ok())
        != Some(MockBridge::KEY)
    {
        return fail(StatusCode::FORBIDDEN, "unauthorized user");
    }
    let mut inner = inner.lock().unwrap();
    let ok = |data: Value| (StatusCode::OK, Json(json!({ "errors": [], "data": data })));
    let (kind, id) = path.split_once('/').unwrap_or((&path, ""));
    match (method, kind, id) {
        (Method::GET, "light", "") => ok(Value::Array(inner.lights.clone())),
        (Method::GET, "room", "") => (StatusCode::OK, Json(fixture!("rooms"))),
        (Method::GET, "zone", "") => (StatusCode::OK, Json(fixture!("zones"))),
        (Method::GET, "light", id) => match inner.lights.iter().find(|l| l["id"] == id) {
            Some(light) => ok(json!([light])),
            None => fail(StatusCode::NOT_FOUND, "Not Found"),
        },
        (Method::PUT, "light" | "device", id) => {
            let Json(body) = body.unwrap_or(Json(Value::Null));
            if let Some(light) = inner.lights.iter_mut().find(|l| l["id"] == id) {
                // Like the bridge: a PUT changes the fields it names.
                for (section, fields) in body.as_object().into_iter().flatten() {
                    for (field, value) in fields.as_object().into_iter().flatten() {
                        light[section][field] = value.clone();
                    }
                }
            }
            inner.puts.push((path.clone(), body));
            ok(json!([{ "rid": id, "rtype": kind }]))
        }
        _ => fail(StatusCode::NOT_FOUND, "Not Found"),
    }
}
