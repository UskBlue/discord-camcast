use crate::capture::CropRect;
use crate::server::AppState;
use crate::windows_enum::{get_window_title, list_windows};
use qrcode::{Color, QrCode};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateBitmap, CreateDIBSection, CreateSolidBrush, DeleteObject, DrawTextW,
    EndPaint, FillRect, SetBkMode, SetTextColor, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, HDC, PAINTSTRUCT, SRCCOPY,
    TRANSPARENT,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetSystemMetrics, IsWindow, PostQuitMessage, RegisterClassW, SetForegroundWindow, SetTimer,
    ShowWindow, TrackPopupMenu, TranslateMessage, HICON, ICONINFO, MF_CHECKED, MF_GRAYED,
    MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND,
    WM_DESTROY, WM_LBUTTONUP, WM_PAINT, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_CAPTION,
    WS_EX_TOPMOST, WS_OVERLAPPED, WS_SYSMENU,
};

const WM_TRAYICON: u32 = WM_APP + 1;
const TIMER_STATUS_ID: usize = 1;

const ID_SHOW_QR: usize = 1001;
const ID_COPY_URL: usize = 1002;
const ID_CROP_FULL: usize = 1003;
const ID_CROP_TRIM_BARS: usize = 1004;
const ID_OPEN_CROPPER: usize = 1005;
const ID_QUIT: usize = 1006;

const ID_FPS_15: usize = 1101;
const ID_FPS_24: usize = 1102;
const ID_FPS_30: usize = 1103;

const ID_RES_640: usize = 1201;
const ID_RES_960: usize = 1202;
const ID_RES_1280: usize = 1203;
const ID_RES_1920: usize = 1204;

const ID_ENG_PW: usize = 1301;
const ID_ENG_WGC: usize = 1302;

const ID_WIN_BASE: usize = 2000;
const MAX_MENU_WINDOWS: usize = 25;

const CF_UNICODETEXT: u32 = 13;

struct TrayContext {
    state: Arc<AppState>,
    host_url: String,
    icon_handle: isize,
    menu_hwnds: Mutex<Vec<isize>>,
    qr_hwnd: Mutex<isize>,
}

static TRAY_CTX: OnceLock<TrayContext> = OnceLock::new();

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn fill_tip(buf: &mut [u16; 128], text: &str) {
    buf.fill(0);
    for (i, ch) in OsStr::new(text).encode_wide().take(127).enumerate() {
        buf[i] = ch;
    }
}

fn build_status_summary(ctx: &TrayContext) -> (String, String) {
    let hwnd = *ctx.state.capture.selected_hwnd.read().unwrap();
    let backend = ctx.state.capture.active_backend.read().unwrap().clone();
    let phones = ctx.state.phone_clients.load(Ordering::Relaxed);
    let phone_word = if phones == 1 { "phone" } else { "phones" };

    if let Some(h) = hwnd {
        let mut title = get_window_title(h);
        if title.is_empty() {
            title = "Window".to_string();
        }
        if title.chars().count() > 26 {
            title = title.chars().take(25).collect::<String>() + "…";
        }
        let tip = format!("Discord CamCast — Live: {title} ({phones} {phone_word})");
        let menu_line = format!("● Live: {title} [{backend}]");
        (tip, menu_line)
    } else {
        let tip = format!("Discord CamCast — Idle ({phones} {phone_word})");
        let menu_line = "○ Idle (select a window below)".to_string();
        (tip, menu_line)
    }
}

unsafe fn create_tray_icon() -> HICON {
    let size = 32i32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    let Ok(hbm_color) = CreateDIBSection(
        HDC::default(),
        &bmi,
        DIB_RGB_COLORS,
        &mut bits_ptr,
        None,
        0,
    ) else {
        return HICON::default();
    };

    if !bits_ptr.is_null() {
        let pixels =
            std::slice::from_raw_parts_mut(bits_ptr as *mut u8, (size * size * 4) as usize);
        let s = size as f32;
        for y in 0..size {
            for x in 0..size {
                let nx = x as f32 / s;
                let ny = y as f32 / s;
                let idx = ((y * size + x) * 4) as usize;

                let dx_edge = (nx - 0.5).abs() - 0.34;
                let dy_edge = (ny - 0.5).abs() - 0.34;
                let corner_dist = dx_edge.max(0.0).hypot(dy_edge.max(0.0));
                if corner_dist > 0.16 {
                    pixels[idx] = 0;
                    pixels[idx + 1] = 0;
                    pixels[idx + 2] = 0;
                    pixels[idx + 3] = 0;
                    continue;
                }

                let mut r = (88.0 + 36.0 * nx) as u8;
                let mut g = (101.0 - 24.0 * ny) as u8;
                let mut b = (242.0 - 16.0 * ny) as u8;

                let in_body = nx >= 0.20 && nx <= 0.64 && ny >= 0.31 && ny <= 0.69;
                let in_cone = nx >= 0.66
                    && nx <= 0.84
                    && (ny - 0.50).abs() <= (0.06 + (nx - 0.66) * 0.72);
                let lens_d = (nx - 0.42).hypot(ny - 0.50);

                if in_body || in_cone {
                    r = 255;
                    g = 255;
                    b = 255;
                }
                if lens_d <= 0.12 && lens_d >= 0.065 {
                    r = 88;
                    g = 101;
                    b = 242;
                }

                pixels[idx] = b;
                pixels[idx + 1] = g;
                pixels[idx + 2] = r;
                pixels[idx + 3] = 255;
            }
        }
    }

    let hbm_mask = CreateBitmap(size, size, 1, 1, None);
    let icon_info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let hicon = CreateIconIndirect(&icon_info).unwrap_or_default();
    let _ = DeleteObject(hbm_color);
    let _ = DeleteObject(hbm_mask);
    hicon
}

unsafe fn copy_text_to_clipboard(hwnd: HWND, text: &str) {
    let wide = to_wide(text);
    let bytes = wide.len() * std::mem::size_of::<u16>();
    if OpenClipboard(hwnd).is_err() {
        return;
    }
    let _ = EmptyClipboard();
    if let Ok(hmem) = GlobalAlloc(GMEM_MOVEABLE, bytes) {
        let ptr = GlobalLock(hmem);
        if !ptr.is_null() {
            std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, ptr as *mut u8, bytes);
            let _ = GlobalUnlock(hmem);
            let _ = SetClipboardData(
                CF_UNICODETEXT,
                windows::Win32::Foundation::HANDLE(hmem.0),
            );
        }
    }
    let _ = CloseClipboard();
}

unsafe fn update_tray_tooltip(hwnd: HWND, ctx: &TrayContext) {
    let (tip, _) = build_status_summary(ctx);
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_TIP,
        ..Default::default()
    };
    fill_tip(&mut nid.szTip, &tip);
    let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
}

// =========================================================================
// Native QR Code Popup Window (no browser needed!)
// =========================================================================

unsafe extern "system" fn qr_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);

            // Dark Discord-style background
            let bg = CreateSolidBrush(COLORREF(0x00221F1E)); // #1e1f22 in BGR
            let full = RECT {
                left: 0,
                top: 0,
                right: 340,
                bottom: 400,
            };
            FillRect(hdc, &full, bg);
            let _ = DeleteObject(bg);

            if let Some(ctx) = TRAY_CTX.get() {
                // Draw QR Code centered
                if let Ok(code) = QrCode::new(ctx.state.phone_url.as_bytes()) {
                    let qr_w = code.width();
                    let quiet = 3usize;
                    let total = qr_w + quiet * 2;
                    let mut bgra = vec![255u8; total * total * 4];
                    for y in 0..qr_w {
                        for x in 0..qr_w {
                            if code[(x, y)] == Color::Dark {
                                let idx = ((y + quiet) * total + (x + quiet)) * 4;
                                bgra[idx] = 20;
                                bgra[idx + 1] = 20;
                                bgra[idx + 2] = 20;
                                bgra[idx + 3] = 255;
                            }
                        }
                    }

                    let bmi = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: total as i32,
                            biHeight: -(total as i32),
                            biPlanes: 1,
                            biBitCount: 32,
                            biCompression: BI_RGB.0,
                            ..Default::default()
                        },
                        ..Default::default()
                    };

                    let _ = StretchDIBits(
                        hdc,
                        35,
                        22,
                        256,
                        256,
                        0,
                        0,
                        total as i32,
                        total as i32,
                        Some(bgra.as_ptr() as *const _),
                        &bmi,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                }

                // Draw URL & tip text below QR code
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(0x00F5F3F2));
                let mut url_w = to_wide(&ctx.state.phone_url);
                let url_len = url_w.len().saturating_sub(1);
                let mut r_url = RECT {
                    left: 10,
                    top: 288,
                    right: 316,
                    bottom: 316,
                };
                DrawTextW(
                    hdc,
                    &mut url_w[..url_len],
                    &mut r_url,
                    DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                );

                SetTextColor(hdc, COLORREF(0x00C1BAB5));
                let mut hint_w = to_wide("Scan with phone camera (same Wi-Fi)");
                let hint_len = hint_w.len().saturating_sub(1);
                let mut r_hint = RECT {
                    left: 10,
                    top: 316,
                    right: 316,
                    bottom: 344,
                };
                DrawTextW(
                    hdc,
                    &mut hint_w[..hint_len],
                    &mut r_hint,
                    DT_CENTER | DT_SINGLELINE | DT_VCENTER,
                );
            }

            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            if let Some(ctx) = TRAY_CTX.get() {
                *ctx.qr_hwnd.lock().unwrap() = 0;
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_qr_popup(ctx: &TrayContext) {
    let existing = *ctx.qr_hwnd.lock().unwrap();
    if existing != 0 {
        let h = HWND(existing as *mut _);
        if IsWindow(h).as_bool() {
            let _ = ShowWindow(h, SW_SHOW);
            let _ = SetForegroundWindow(h);
            return;
        }
    }

    let hinstance = GetModuleHandleW(None).unwrap_or_default();
    let class_name = to_wide("DiscordCamCastQRPopup");
    let title = to_wide("Discord CamCast — Scan QR");

    let wc = WNDCLASSW {
        lpfnWndProc: Some(qr_wnd_proc),
        hInstance: hinstance.into(),
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    RegisterClassW(&wc);

    let win_w = 342;
    let win_h = 395;
    let scr_w = GetSystemMetrics(SM_CXSCREEN);
    let scr_h = GetSystemMetrics(SM_CYSCREEN);
    let x = ((scr_w - win_w) / 2).max(40);
    let y = ((scr_h - win_h) / 2).max(40);

    if let Ok(hwnd) = CreateWindowExW(
        WS_EX_TOPMOST,
        PCWSTR(class_name.as_ptr()),
        PCWSTR(title.as_ptr()),
        WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU,
        x,
        y,
        win_w,
        win_h,
        None,
        None,
        hinstance,
        None,
    ) {
        *ctx.qr_hwnd.lock().unwrap() = hwnd.0 as isize;
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

// =========================================================================
// System Tray Context Menu (Full Control without Browser!)
// =========================================================================

unsafe fn show_context_menu(hwnd: HWND, ctx: &TrayContext) {
    let Ok(hmenu) = CreatePopupMenu() else {
        return;
    };

    let (_, status_line) = build_status_summary(ctx);
    let phones = ctx.state.phone_clients.load(Ordering::Relaxed);
    let phones_line = format!("Phones connected: {phones}");
    let settings = ctx.state.capture.settings.read().unwrap().clone();
    let selected_hwnd = *ctx.state.capture.selected_hwnd.read().unwrap();

    // Status header
    let s1 = to_wide(&status_line);
    let s2 = to_wide(&phones_line);
    let _ = AppendMenuW(hmenu, MF_STRING | MF_GRAYED, 0, PCWSTR(s1.as_ptr()));
    let _ = AppendMenuW(hmenu, MF_STRING | MF_GRAYED, 0, PCWSTR(s2.as_ptr()));
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());

    // Select Window submenu
    if let Ok(win_menu) = CreatePopupMenu() {
        let windows = list_windows();
        let mut stored_hwnds = Vec::new();
        for (i, w) in windows.into_iter().take(MAX_MENU_WINDOWS).enumerate() {
            stored_hwnds.push(w.hwnd);
            let mut label = if w.is_discord {
                format!("[Discord] {}", w.title)
            } else {
                w.title.clone()
            };
            if w.is_minimized {
                label.push_str(" (Minimized)");
            }
            if label.chars().count() > 46 {
                label = label.chars().take(45).collect::<String>() + "…";
            }
            let wide = to_wide(&label);
            let flags = if Some(w.hwnd) == selected_hwnd {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            let _ = AppendMenuW(win_menu, flags, ID_WIN_BASE + i, PCWSTR(wide.as_ptr()));
        }
        *ctx.menu_hwnds.lock().unwrap() = stored_hwnds;

        let sub_lbl = to_wide("Select Window");
        let _ = AppendMenuW(hmenu, MF_POPUP, win_menu.0 as usize, PCWSTR(sub_lbl.as_ptr()));
    }

    // Frame Rate submenu
    if let Ok(fps_menu) = CreatePopupMenu() {
        for (id, fps, txt) in [
            (ID_FPS_15, 15, "15 FPS (Light)"),
            (ID_FPS_24, 24, "24 FPS (Smooth)"),
            (ID_FPS_30, 30, "30 FPS (Best)"),
        ] {
            let w = to_wide(txt);
            let f = if settings.fps == fps { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(fps_menu, f, id, PCWSTR(w.as_ptr()));
        }
        let lbl = to_wide("Frame Rate");
        let _ = AppendMenuW(hmenu, MF_POPUP, fps_menu.0 as usize, PCWSTR(lbl.as_ptr()));
    }

    // Resolution submenu
    if let Ok(res_menu) = CreatePopupMenu() {
        for (id, mw, txt) in [
            (ID_RES_640, 640, "640px (Fastest)"),
            (ID_RES_960, 960, "960px (Balanced)"),
            (ID_RES_1280, 1280, "1280px (HD 720p)"),
            (ID_RES_1920, 1920, "1920px (Full HD)"),
        ] {
            let w = to_wide(txt);
            let f = if settings.max_width == mw { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(res_menu, f, id, PCWSTR(w.as_ptr()));
        }
        let lbl = to_wide("Resolution");
        let _ = AppendMenuW(hmenu, MF_POPUP, res_menu.0 as usize, PCWSTR(lbl.as_ptr()));
    }

    // Capture Engine submenu
    if let Ok(eng_menu) = CreatePopupMenu() {
        for (id, key, txt) in [
            (ID_ENG_PW, "printwindow", "PrintWindow (Recommended)"),
            (ID_ENG_WGC, "wgc", "Windows Graphics Capture"),
        ] {
            let w = to_wide(txt);
            let f = if settings.backend == key { MF_STRING | MF_CHECKED } else { MF_STRING };
            let _ = AppendMenuW(eng_menu, f, id, PCWSTR(w.as_ptr()));
        }
        let lbl = to_wide("Capture Engine");
        let _ = AppendMenuW(hmenu, MF_POPUP, eng_menu.0 as usize, PCWSTR(lbl.as_ptr()));
    }

    // Webcam Crop submenu (pure native, no browser needed)
    if let Ok(crop_menu) = CreatePopupMenu() {
        let is_full = settings.crop.is_none();
        let w_full = to_wide("Full Window");
        let w_trim = to_wide("Trim Discord Top/Bottom Bars");
        let w_pick = to_wide("Click-to-Crop Webcam...");
        let _ = AppendMenuW(
            crop_menu,
            if is_full { MF_STRING | MF_CHECKED } else { MF_STRING },
            ID_CROP_FULL,
            PCWSTR(w_full.as_ptr()),
        );
        let _ = AppendMenuW(
            crop_menu,
            if !is_full { MF_STRING | MF_CHECKED } else { MF_STRING },
            ID_CROP_TRIM_BARS,
            PCWSTR(w_trim.as_ptr()),
        );
        let _ = AppendMenuW(crop_menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(crop_menu, MF_STRING, ID_OPEN_CROPPER, PCWSTR(w_pick.as_ptr()));
        let lbl = to_wide("Webcam Crop");
        let _ = AppendMenuW(hmenu, MF_POPUP, crop_menu.0 as usize, PCWSTR(lbl.as_ptr()));
    }

    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());

    // Native QR Code Window + Copy URL
    let qr_lbl = to_wide("Show QR Code Window...");
    let copy_lbl = to_wide(&format!("Copy Phone URL ({})", ctx.state.phone_url));
    let _ = AppendMenuW(hmenu, MF_STRING, ID_SHOW_QR, PCWSTR(qr_lbl.as_ptr()));
    let _ = AppendMenuW(hmenu, MF_STRING, ID_COPY_URL, PCWSTR(copy_lbl.as_ptr()));

    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
    let quit_lbl = to_wide("Quit Discord CamCast");
    let _ = AppendMenuW(hmenu, MF_STRING, ID_QUIT, PCWSTR(quit_lbl.as_ptr()));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(
        hmenu,
        TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(hmenu);
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAYICON => {
            let ev = (lparam.0 & 0xFFFF) as u32;
            // Both left-click and right-click open the tray control menu!
            if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP {
                if let Some(ctx) = TRAY_CTX.get() {
                    show_context_menu(hwnd, ctx);
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_STATUS_ID {
                if let Some(ctx) = TRAY_CTX.get() {
                    update_tray_tooltip(hwnd, ctx);
                }
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = wparam.0 & 0xFFFF;
            if let Some(ctx) = TRAY_CTX.get() {
                if cmd >= ID_WIN_BASE && cmd < ID_WIN_BASE + MAX_MENU_WINDOWS {
                    let idx = cmd - ID_WIN_BASE;
                    if let Some(&target_hwnd) = ctx.menu_hwnds.lock().unwrap().get(idx) {
                        ctx.state.capture.select_window(target_hwnd);
                        update_tray_tooltip(hwnd, ctx);
                    }
                } else {
                    match cmd {
                        ID_SHOW_QR => show_qr_popup(ctx),
                        ID_COPY_URL => copy_text_to_clipboard(hwnd, &ctx.state.phone_url),
                        ID_CROP_FULL => {
                            ctx.state.capture.settings.write().unwrap().crop = None;
                        }
                        ID_CROP_TRIM_BARS => {
                            ctx.state.capture.settings.write().unwrap().crop = Some(CropRect {
                                x: 0.01,
                                y: 0.08,
                                w: 0.98,
                                h: 0.80,
                            });
                        }
                        ID_OPEN_CROPPER => {
                            let _ = open::that(&ctx.host_url);
                        }
                        ID_FPS_15 => ctx.state.capture.settings.write().unwrap().fps = 15,
                        ID_FPS_24 => ctx.state.capture.settings.write().unwrap().fps = 24,
                        ID_FPS_30 => ctx.state.capture.settings.write().unwrap().fps = 30,
                        ID_RES_640 => ctx.state.capture.settings.write().unwrap().max_width = 640,
                        ID_RES_960 => ctx.state.capture.settings.write().unwrap().max_width = 960,
                        ID_RES_1280 => ctx.state.capture.settings.write().unwrap().max_width = 1280,
                        ID_RES_1920 => ctx.state.capture.settings.write().unwrap().max_width = 1920,
                        ID_ENG_PW => {
                            ctx.state.capture.settings.write().unwrap().backend =
                                "printwindow".to_string();
                            ctx.state.capture.restart_capture();
                        }
                        ID_ENG_WGC => {
                            ctx.state.capture.settings.write().unwrap().backend =
                                "wgc".to_string();
                            ctx.state.capture.restart_capture();
                        }
                        ID_QUIT => {
                            let nid = NOTIFYICONDATAW {
                                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                                hWnd: hwnd,
                                uID: 1,
                                ..Default::default()
                            };
                            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                            if ctx.icon_handle != 0 {
                                let _ = DestroyIcon(HICON(ctx.icon_handle as *mut _));
                            }
                            PostQuitMessage(0);
                        }
                        _ => {}
                    }
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run_tray_loop(state: Arc<AppState>, host_url: String) {
    unsafe {
        let hinstance = GetModuleHandleW(None).unwrap_or_default();
        let class_name = to_wide("DiscordCamCastTrayClass");

        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinstance.into(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(class_name.as_ptr()),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            None,
        ) else {
            return;
        };

        let hicon = create_tray_icon();
        let _ = TRAY_CTX.set(TrayContext {
            state,
            host_url,
            icon_handle: hicon.0 as isize,
            menu_hwnds: Mutex::new(Vec::new()),
            qr_hwnd: Mutex::new(0),
        });

        let ctx = TRAY_CTX.get().unwrap();
        let (tip, _) = build_status_summary(ctx);

        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAYICON,
            hIcon: hicon,
            ..Default::default()
        };
        fill_tip(&mut nid.szTip, &tip);
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);

        SetTimer(hwnd, TIMER_STATUS_ID, 2000, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, HWND::default(), 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
