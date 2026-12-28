use crate::capture::{CaptureManager, CropRect};
use crate::windows_enum::{get_window_title, list_windows};
use axum::body::Bytes;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use image::{ImageBuffer, Luma, Rgba, RgbaImage};
use qrcode::QrCode;
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

const HOST_HTML: &str = include_str!("../static/host.html");
const PHONE_HTML: &str = include_str!("../static/phone.html");

pub struct AppState {
    pub capture: Arc<CaptureManager>,
    pub phone_url: String,
    pub phone_clients: AtomicUsize,
}

#[derive(Deserialize)]
struct SelectReq {
    hwnd: isize,
}

#[derive(Deserialize)]
struct SettingsPatch {
    fps: Option<u32>,
    max_width: Option<u32>,
    quality: Option<u8>,
    crop: Option<Option<CropRect>>,
    backend: Option<String>,
}

#[derive(Deserialize)]
struct StreamQuery {
    mode: Option<String>,
}

#[derive(Serialize)]
struct StatusResp {
    hwnd: Option<isize>,
    window_title: String,
    active_backend: String,
    fps: u32,
    max_width: u32,
    quality: u8,
    crop: Option<CropRect>,
    backend: String,
    phone_url: String,
    phone_clients: usize,
}

pub fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route("/", get(serve_host))
        .route("/phone", get(serve_phone))
        .route("/manifest.json", get(serve_manifest))
        .route("/icon-192.png", get(|| serve_icon(192)))
        .route("/icon-512.png", get(|| serve_icon(512)))
        .route("/api/windows", get(api_windows))
        .route("/api/status", get(api_status))
        .route("/api/select", post(api_select))
        .route("/api/settings", post(api_settings))
        .route("/api/qr.png", get(api_qr))
        .route("/ws/stream", get(ws_stream))
        .with_state(state)
}

async fn serve_host() -> Html<&'static str> {
    Html(HOST_HTML)
}

async fn serve_phone() -> Html<&'static str> {
    Html(PHONE_HTML)
}

async fn serve_manifest() -> Response {
    let manifest = serde_json::json!({
        "name": "Discord CamCast",
        "short_name": "CamCast",
        "start_url": "/phone",
        "display": "fullscreen",
        "background_color": "#090a0c",
        "theme_color": "#090a0c",
        "orientation": "any",
        "icons": [
            { "src": "/icon-192.png", "sizes": "192x192", "type": "image/png" },
            { "src": "/icon-512.png", "sizes": "512x512", "type": "image/png" }
        ]
    });
    (
        [(header::CONTENT_TYPE, "application/manifest+json")],
        manifest.to_string(),
    )
        .into_response()
}

async fn serve_icon(size: u32) -> Response {
    let mut img: RgbaImage = ImageBuffer::new(size, size);
    let s = size as f32;
    for (x, y, px) in img.enumerate_pixels_mut() {
        let nx = x as f32 / s;
        let ny = y as f32 / s;
        // Discord blurple gradient background
        let r = (88.0 + (128.0 - 88.0) * nx) as u8;
        let g = (101.0 + (69.0 - 101.0) * ny) as u8;
        let b = (242.0 + (221.0 - 242.0) * ny) as u8;
        *px = Rgba([r, g, b, 255]);

        // Simple white camera silhouette in center
        let in_body = nx >= 0.20 && nx <= 0.66 && ny >= 0.32 && ny <= 0.68;
        let dx = nx - 0.43;
        let dy = ny - 0.50;
        let in_lens = (dx * dx + dy * dy).sqrt() <= 0.10;
        let in_lens_ring = (dx * dx + dy * dy).sqrt() <= 0.135;
        let in_cone = nx >= 0.68
            && nx <= 0.84
            && (ny - 0.50).abs() <= (0.06 + (nx - 0.68) * 0.75);

        if in_body || in_cone {
            *px = Rgba([255, 255, 255, 255]);
        }
        if in_lens_ring && !in_lens {
            *px = Rgba([88, 101, 242, 255]);
        }
    }

    let mut out = Cursor::new(Vec::new());
    let _ = img.write_to(&mut out, image::ImageFormat::Png);
    ([(header::CONTENT_TYPE, "image/png")], out.into_inner()).into_response()
}

async fn api_windows() -> Json<serde_json::Value> {
    let windows = tokio::task::spawn_blocking(list_windows)
        .await
        .unwrap_or_default();
    Json(serde_json::json!({ "windows": windows }))
}

async fn api_status(State(state): State<Arc<AppState>>) -> Json<StatusResp> {
    let hwnd = *state.capture.selected_hwnd.read().unwrap();
    let window_title = hwnd.map(get_window_title).unwrap_or_default();
    let settings = state.capture.settings.read().unwrap().clone();
    let active_backend = state.capture.active_backend.read().unwrap().clone();
    Json(StatusResp {
        hwnd,
        window_title,
        active_backend,
        fps: settings.fps,
        max_width: settings.max_width,
        quality: settings.quality,
        crop: settings.crop,
        backend: settings.backend,
        phone_url: state.phone_url.clone(),
        phone_clients: state.phone_clients.load(Ordering::Relaxed),
    })
}

async fn api_select(
    State(state): State<Arc<AppState>>,
    Json(req): Json<SelectReq>,
) -> Json<serde_json::Value> {
    state.capture.select_window(req.hwnd);
    Json(serde_json::json!({ "ok": true, "hwnd": req.hwnd }))
}

async fn api_settings(
    State(state): State<Arc<AppState>>,
    Json(patch): Json<SettingsPatch>,
) -> Json<serde_json::Value> {
    let mut need_restart = false;
    {
        let mut s = state.capture.settings.write().unwrap();
        if let Some(fps) = patch.fps {
            s.fps = fps.clamp(5, 60);
        }
        if let Some(mw) = patch.max_width {
            s.max_width = mw.clamp(320, 2560);
        }
        if let Some(q) = patch.quality {
            s.quality = q.clamp(35, 95);
        }
        if let Some(crop) = patch.crop {
            s.crop = crop;
        }
        if let Some(backend) = patch.backend {
            if s.backend != backend {
                s.backend = backend;
                need_restart = true;
            }
        }
    }
    if need_restart {
        state.capture.restart_capture();
    }
    Json(serde_json::json!({ "ok": true }))
}

async fn api_qr(State(state): State<Arc<AppState>>) -> Response {
    let Ok(code) = QrCode::new(state.phone_url.as_bytes()) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let img: ImageBuffer<Luma<u8>, Vec<u8>> = code
        .render::<Luma<u8>>()
        .min_dimensions(260, 260)
        .quiet_zone(true)
        .build();
    let mut out = Cursor::new(Vec::new());
    if img.write_to(&mut out, image::ImageFormat::Png).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    ([(header::CONTENT_TYPE, "image/png")], out.into_inner()).into_response()
}

async fn ws_stream(
    ws: WebSocketUpgrade,
    Query(q): Query<StreamQuery>,
    State(state): State<Arc<AppState>>,
) -> Response {
    let for_phone = q.mode.as_deref() != Some("preview");
    ws.on_upgrade(move |socket| handle_stream_socket(socket, state, for_phone))
}

async fn handle_stream_socket(mut socket: WebSocket, state: Arc<AppState>, for_phone: bool) {
    state.capture.add_viewer();
    if for_phone {
        state.phone_clients.fetch_add(1, Ordering::Relaxed);
    }

    let mut last_seq = 0u64;

    loop {
        // Fetch next encoded frame (offload encoding to blocking pool if needed)
        let cap = Arc::clone(&state.capture);
        let maybe_frame = tokio::task::spawn_blocking(move || cap.get_encoded_frame(for_phone, last_seq))
            .await
            .ok()
            .flatten();

        if let Some((seq, jpeg)) = maybe_frame {
            last_seq = seq;
            if socket
                .send(Message::Binary(Bytes::copy_from_slice(&jpeg)))
                .await
                .is_err()
            {
                break;
            }
            // Wait for client "ack" (with timeout so a dropped ack doesn't stall)
            let ack = tokio::time::timeout(Duration::from_millis(500), async {
                while let Some(msg) = socket.recv().await {
                    match msg {
                        Ok(Message::Text(_)) | Ok(Message::Pong(_)) => return true,
                        Ok(Message::Close(_)) | Err(_) => return false,
                        _ => {}
                    }
                }
                false
            })
            .await;
            if matches!(ack, Ok(false)) {
                break;
            }
        } else {
            // Wait for next new frame or check socket closure
            tokio::select! {
                _ = state.capture.frame_notify.notified() => {},
                _ = tokio::time::sleep(Duration::from_millis(120)) => {},
                msg = socket.recv() => {
                    match msg {
                        Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                        _ => {}
                    }
                }
            }
        }
    }

    state.capture.remove_viewer();
    if for_phone {
        state.phone_clients.fetch_sub(1, Ordering::Relaxed);
    }
}
