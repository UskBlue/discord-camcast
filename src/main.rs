#![windows_subsystem = "windows"]

mod capture;
mod server;
mod tray;
mod windows_enum;

use crate::capture::CaptureManager;
use crate::server::{build_router, AppState};
use std::net::SocketAddr;
use std::sync::atomic::AtomicUsize;
use std::sync::Arc;
use tokio::net::TcpListener;

const PORT: u16 = 8765;

fn detect_lan_ip() -> String {
    match local_ip_address::local_ip() {
        Ok(ip) => ip.to_string(),
        Err(_) => "127.0.0.1".to_string(),
    }
}

fn main() {
    let lan_ip = detect_lan_ip();
    let host_url = format!("http://127.0.0.1:{PORT}");
    let phone_url = format!("http://{lan_ip}:{PORT}/phone");

    let capture = CaptureManager::new();

    // Auto-select a non-minimized Discord window if one is already open
    let windows = windows_enum::list_windows();
    if let Some(discord_win) = windows.iter().find(|w| w.is_discord && !w.is_minimized) {
        capture.select_window(discord_win.hwnd);
    }

    let state = Arc::new(AppState {
        capture,
        phone_url,
        phone_clients: AtomicUsize::new(0),
    });

    // Spawn the Tokio + Axum HTTP/WebSocket server on a background thread
    let server_state = Arc::clone(&state);
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("Failed to start Tokio runtime");
        rt.block_on(async move {
            let app = build_router(server_state);
            let addr = SocketAddr::from(([0, 0, 0, 0], PORT));
            if let Ok(listener) = TcpListener::bind(addr).await {
                let _ = axum::serve(listener, app).await;
            }
        });
    });

    // Run native Windows System Tray icon & menu on the main thread (no browser popup!)
    tray::run_tray_loop(state, host_url);
}
