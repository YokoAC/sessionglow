//! In-process mock hub for tests: plain HTTP, shapes from
//! `tests/fixtures/dirigera`. Written from the community libraries' source,
//! not from a recorded hub; it enforces the limits their issues describe
//! (one attribute group per request, no colour or level while off).

use std::sync::{Arc, Mutex};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use super::client::{DirigeraClient, challenge};

struct Inner {
    devices: Vec<Value>,
    patches: Vec<(String, Value)>,
    button: bool,
    challenge: String,
}

type Shared = Arc<Mutex<Inner>>;

pub(crate) struct MockHub {
    inner: Shared,
    port: u16,
}

impl MockHub {
    pub(crate) const TOKEN: &'static str = "mock-access-token";

    pub(crate) fn start() -> Self {
        let fixture = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/dirigera/devices.json"
        ));
        let inner: Shared = Arc::new(Mutex::new(Inner {
            devices: serde_json::from_str(fixture).unwrap(),
            patches: Vec::new(),
            button: false,
            challenge: String::new(),
        }));
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let app = Router::new()
            .route("/v1/oauth/authorize", get(authorize))
            .route("/v1/oauth/token", post(token))
            .route("/v1/devices", get(devices))
            .route("/v1/devices/{id}", any(device))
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
        format!("http://127.0.0.1:{}/v1", self.port)
    }

    pub(crate) fn http() -> reqwest::blocking::Client {
        crate::hue::ensure_crypto();
        reqwest::blocking::Client::new()
    }

    pub(crate) fn client(&self) -> DirigeraClient {
        DirigeraClient::with_http(Self::http(), self.base(), Self::TOKEN)
    }

    pub(crate) fn patches(&self) -> Vec<(String, Value)> {
        self.inner.lock().unwrap().patches.clone()
    }

    pub(crate) fn attributes(&self, id: &str) -> Value {
        let inner = self.inner.lock().unwrap();
        let device = inner.devices.iter().find(|d| d["id"] == id).unwrap();
        device["attributes"].clone()
    }

    pub(crate) fn press_button(&self) {
        self.inner.lock().unwrap().button = true;
    }
}

type Reply = (StatusCode, Json<Value>);

fn fail(status: StatusCode, message: &str) -> Reply {
    (
        status,
        Json(json!({ "error": "Error", "message": message })),
    )
}

async fn authorize(State(inner): State<Shared>, uri: Uri) -> Reply {
    let query = uri.query().unwrap_or_default();
    let field = |name: &str| {
        let mut pairs = query.split('&').filter_map(|pair| pair.split_once('='));
        pairs.find(|(key, _)| *key == name).map(|(_, value)| value)
    };
    let complete = field("audience") == Some("homesmart.local")
        && field("response_type") == Some("code")
        && field("code_challenge_method") == Some("S256");
    match field("code_challenge").filter(|_| complete) {
        Some(challenge) => {
            inner.lock().unwrap().challenge = challenge.to_owned();
            (StatusCode::OK, Json(json!({ "code": "mock-code" })))
        }
        None => fail(StatusCode::BAD_REQUEST, "bad authorize request"),
    }
}

async fn token(State(inner): State<Shared>, headers: HeaderMap, body: String) -> Reply {
    let inner = inner.lock().unwrap();
    let field = |name: &str| {
        let mut pairs = body.split('&').filter_map(|pair| pair.split_once('='));
        pairs.find(|(key, _)| *key == name).map(|(_, value)| value)
    };
    let form = headers.get("content-type").and_then(|v| v.to_str().ok())
        == Some("application/x-www-form-urlencoded");
    if !inner.button {
        return fail(StatusCode::FORBIDDEN, "Button not pressed");
    }
    let verified = field("code_verifier").map(challenge).as_deref() == Some(&inner.challenge);
    if form
        && verified
        && field("code") == Some("mock-code")
        && field("grant_type") == Some("authorization_code")
        && field("name") == Some("my%20pc")
    {
        (
            StatusCode::OK,
            Json(json!({ "access_token": MockHub::TOKEN })),
        )
    } else {
        fail(StatusCode::BAD_REQUEST, "bad token request")
    }
}

fn authorized(headers: &HeaderMap) -> bool {
    let bearer = format!("Bearer {}", MockHub::TOKEN);
    headers.get("authorization").and_then(|v| v.to_str().ok()) == Some(&bearer)
}

async fn devices(State(inner): State<Shared>, headers: HeaderMap) -> Reply {
    if !authorized(&headers) {
        return fail(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    (StatusCode::OK, Json(json!(inner.lock().unwrap().devices)))
}

async fn device(
    State(inner): State<Shared>,
    Path(id): Path<String>,
    method: Method,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Reply {
    if !authorized(&headers) {
        return fail(StatusCode::UNAUTHORIZED, "Unauthorized");
    }
    let mut inner = inner.lock().unwrap();
    let Some(device) = inner.devices.iter_mut().find(|d| d["id"] == *id) else {
        return fail(StatusCode::NOT_FOUND, "Device not found");
    };
    if method == Method::GET {
        return (StatusCode::OK, Json(device.clone()));
    }
    if method != Method::PATCH {
        return fail(StatusCode::METHOD_NOT_ALLOWED, "Method not allowed");
    }
    let Json(body) = body.unwrap_or(Json(Value::Null));
    let changes = body.as_array().filter(|changes| changes.len() == 1);
    let Some(attributes) = changes.and_then(|c| c[0]["attributes"].as_object()) else {
        return fail(
            StatusCode::BAD_REQUEST,
            "\"attributes\" does not match any of the allowed types",
        );
    };
    let mut names: Vec<_> = attributes.keys().map(String::as_str).collect();
    names.sort_unstable();
    let one_group = matches!(
        names[..],
        ["isOn"] | ["lightLevel"] | ["colorTemperature"] | ["colorHue", "colorSaturation"]
    );
    let numbers = attributes
        .iter()
        .all(|(name, v)| (name == "isOn") == v.is_boolean());
    let takes = device["attributes"]["isOn"] == true || names == ["isOn"];
    if !one_group || !numbers || !takes {
        return fail(
            StatusCode::BAD_REQUEST,
            "attributes cannot be set like this",
        );
    }
    for (name, value) in attributes {
        device["attributes"][name] = value.clone();
    }
    let mode = match names[0] {
        "colorHue" => Some("color"),
        "colorTemperature" => Some("temperature"),
        _ => None,
    };
    if let Some(mode) = mode {
        device["attributes"]["colorMode"] = json!(mode);
    }
    inner.patches.push((id, body));
    (StatusCode::ACCEPTED, Json(Value::Null))
}
