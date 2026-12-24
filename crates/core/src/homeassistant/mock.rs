//! In-process mock Home Assistant for tests: plain HTTP, the REST endpoints the
//! client uses, states from `tests/fixtures/homeassistant`. Shapes follow the
//! REST API and light documentation, not a recorded instance.

use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use super::HaClient;

#[derive(Default)]
struct Inner {
    states: Vec<Value>,
    calls: Vec<(String, Value)>,
}

type Shared = Arc<Mutex<Inner>>;
type Answer = (StatusCode, Json<Value>);

pub(crate) struct MockHa {
    inner: Shared,
    port: u16,
}

impl MockHa {
    pub(crate) const TOKEN: &'static str = "mock-long-lived-token";

    pub(crate) fn start() -> Self {
        let states = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/homeassistant/states.json"
        ));
        let inner: Shared = Arc::new(Mutex::new(Inner {
            states: serde_json::from_str(states).unwrap(),
            ..Default::default()
        }));
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new()
            .route("/api/config", get(config))
            .route("/api/states", get(states_all))
            .route("/api/states/{id}", get(state_one))
            .route("/api/services/light/{name}", post(service))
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

    pub(crate) fn client(&self, token: &str) -> HaClient {
        HaClient::new(&format!("http://127.0.0.1:{}", self.port), token).unwrap()
    }

    /// The light actions received since the last call.
    pub(crate) fn calls(&self) -> Vec<(String, Value)> {
        std::mem::take(&mut self.inner.lock().unwrap().calls)
    }

    pub(crate) fn state(&self, id: &str) -> Value {
        let inner = self.inner.lock().unwrap();
        inner
            .states
            .iter()
            .find(|s| s["entity_id"] == id)
            .unwrap()
            .clone()
    }
}

fn refused(headers: &HeaderMap) -> Option<Answer> {
    let expected = format!("Bearer {}", MockHa::TOKEN);
    let given = headers.get("authorization").and_then(|v| v.to_str().ok());
    (given != Some(&expected)).then(|| (StatusCode::UNAUTHORIZED, Json(json!("401: Unauthorized"))))
}

async fn config(headers: HeaderMap) -> Answer {
    refused(&headers).unwrap_or_else(|| {
        let body = json!({ "location_name": "Home", "version": "2026.10.0", "state": "RUNNING" });
        (StatusCode::OK, Json(body))
    })
}

async fn states_all(State(inner): State<Shared>, headers: HeaderMap) -> Answer {
    refused(&headers).unwrap_or_else(|| {
        let states = inner.lock().unwrap().states.clone();
        (StatusCode::OK, Json(Value::Array(states)))
    })
}

async fn state_one(
    State(inner): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Answer {
    if let Some(no) = refused(&headers) {
        return no;
    }
    let inner = inner.lock().unwrap();
    match inner.states.iter().find(|s| s["entity_id"] == id.as_str()) {
        Some(state) => (StatusCode::OK, Json(state.clone())),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "message": "Entity not found." })),
        ),
    }
}

/// `light.turn_on` and `light.turn_off`: answers with the states that changed.
async fn service(
    State(inner): State<Shared>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(data): Json<Value>,
) -> Answer {
    if let Some(no) = refused(&headers) {
        return no;
    }
    let mut inner = inner.lock().unwrap();
    inner.calls.push((name.clone(), data.clone()));
    let target = data["entity_id"].clone();
    let Some(light) = inner.states.iter_mut().find(|s| s["entity_id"] == target) else {
        return (StatusCode::OK, Json(json!([])));
    };
    let attributes = &mut light["attributes"];
    match name.as_str() {
        "turn_on" => {
            for field in ["brightness", "xy_color", "color_temp_kelvin"] {
                if !data[field].is_null() {
                    attributes[field] = data[field].clone();
                }
            }
            // Like Home Assistant: the colour that was set decides the mode,
            // and a colour temperature is only reported in its own mode.
            if !data["xy_color"].is_null() {
                attributes["color_mode"] = attributes["supported_color_modes"][0].clone();
                attributes["color_temp_kelvin"] = Value::Null;
            } else if !data["color_temp_kelvin"].is_null() {
                attributes["color_mode"] = json!("color_temp");
            }
            light["state"] = json!("on");
        }
        "turn_off" => {
            // An off light reports no brightness, colour or mode.
            for field in ["brightness", "xy_color", "color_temp_kelvin", "color_mode"] {
                attributes[field] = Value::Null;
            }
            light["state"] = json!("off");
        }
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "message": "Action not found." })),
            );
        }
    }
    (StatusCode::OK, Json(json!([light.clone()])))
}
