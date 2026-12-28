use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{ImageBuffer, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use windows::Win32::Foundation::{BOOL, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HDC, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowRect, IsIconic, IsWindow,
};
use windows_capture::capture::{Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_capture::window::Window;

const PW_RENDERFULLCONTENT: u32 = 0x00000002;

#[link(name = "user32")]
extern "system" {
    fn PrintWindow(hwnd: HWND, hdc_blt: HDC, n_flags: u32) -> BOOL;
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct CropRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamSettings {
    pub fps: u32,
    pub max_width: u32,
    pub quality: u8,
    pub crop: Option<CropRect>,
    pub backend: String, // "auto" | "wgc" | "printwindow"
}

impl Default for StreamSettings {
    fn default() -> Self {
        Self {
            fps: 30,
            max_width: 1280,
            quality: 78,
            crop: None,
            backend: "printwindow".to_string(),
        }
    }
}

pub struct FrameSlot {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub cached_preview_seq: u64,
    pub cached_preview_jpeg: Vec<u8>,
    pub cached_phone_seq: u64,
    pub cached_phone_key: (u32, u8, Option<[u32; 4]>),
    pub cached_phone_jpeg: Vec<u8>,
}

impl Default for FrameSlot {
    fn default() -> Self {
        Self {
            seq: 0,
            width: 0,
            height: 0,
            rgba: Vec::new(),
            cached_preview_seq: 0,
            cached_preview_jpeg: Vec::new(),
            cached_phone_seq: 0,
            cached_phone_key: (0, 0, None),
            cached_phone_jpeg: Vec::new(),
        }
    }
}

pub struct CaptureManager {
    pub settings: RwLock<StreamSettings>,
    pub selected_hwnd: RwLock<Option<isize>>,
    pub active_backend: RwLock<String>,
    pub frame_slot: Mutex<FrameSlot>,
    pub frame_notify: Notify,
    stop_flag: Mutex<Option<Arc<AtomicBool>>>,
    seq_counter: AtomicU64,
}

impl CaptureManager {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            settings: RwLock::new(StreamSettings::default()),
            selected_hwnd: RwLock::new(None),
            active_backend: RwLock::new("idle".to_string()),
            frame_slot: Mutex::new(FrameSlot::default()),
            frame_notify: Notify::new(),
            stop_flag: Mutex::new(None),
            seq_counter: AtomicU64::new(0),
        })
    }

    pub fn select_window(self: &Arc<Self>, hwnd: isize) {
        *self.selected_hwnd.write().unwrap() = Some(hwnd);
        self.restart_capture();
    }

    pub fn restart_capture(self: &Arc<Self>) {
        // Stop existing worker if any
        if let Some(old_flag) = self.stop_flag.lock().unwrap().take() {
            old_flag.store(true, Ordering::SeqCst);
        }

        let Some(hwnd) = *self.selected_hwnd.read().unwrap() else {
            *self.active_backend.write().unwrap() = "idle".to_string();
            return;
        };

        let stop = Arc::new(AtomicBool::new(false));
        *self.stop_flag.lock().unwrap() = Some(stop.clone());

        let mgr = Arc::clone(self);
        let backend_pref = self.settings.read().unwrap().backend.clone();

        thread::spawn(move || {
            let try_wgc = backend_pref == "auto" || backend_pref == "wgc";
            if try_wgc {
                *mgr.active_backend.write().unwrap() = "wgc".to_string();
                let res = run_wgc_loop(hwnd, Arc::clone(&mgr), Arc::clone(&stop));
                if res.is_ok() || stop.load(Ordering::SeqCst) || backend_pref == "wgc" {
                    return;
                }
                eprintln!("[capture] WGC failed ({:?}), falling back to PrintWindow", res.err());
            }

            if !stop.load(Ordering::SeqCst) {
                *mgr.active_backend.write().unwrap() = "printwindow".to_string();
                run_printwindow_loop(hwnd, Arc::clone(&mgr), Arc::clone(&stop));
            }
        });
    }

    pub fn publish_rgba(&self, width: u32, height: u32, rgba: Vec<u8>) {
        if width == 0 || height == 0 || rgba.len() < (width * height * 4) as usize {
            return;
        }
        let seq = self.seq_counter.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut slot = self.frame_slot.lock().unwrap();
            slot.seq = seq;
            slot.width = width;
            slot.height = height;
            slot.rgba = rgba;
        }
        self.frame_notify.notify_waiters();
    }

    pub fn get_encoded_frame(&self, for_phone: bool, last_seq: u64) -> Option<(u64, Vec<u8>)> {
        let settings = self.settings.read().unwrap().clone();
        let mut slot = self.frame_slot.lock().unwrap();
        if slot.seq == 0 || slot.seq == last_seq || slot.rgba.is_empty() {
            return None;
        }

        let seq = slot.seq;
        if !for_phone {
            if slot.cached_preview_seq == seq && !slot.cached_preview_jpeg.is_empty() {
                return Some((seq, slot.cached_preview_jpeg.clone()));
            }
            let jpeg = encode_rgba_to_jpeg(
                &slot.rgba,
                slot.width,
                slot.height,
                None,
                960,
                72,
            )?;
            slot.cached_preview_seq = seq;
            slot.cached_preview_jpeg = jpeg.clone();
            Some((seq, jpeg))
        } else {
            let crop_key = settings.crop.map(|c| {
                [
                    (c.x * 1000.0) as u32,
                    (c.y * 1000.0) as u32,
                    (c.w * 1000.0) as u32,
                    (c.h * 1000.0) as u32,
                ]
            });
            let key = (settings.max_width, settings.quality, crop_key);
            if slot.cached_phone_seq == seq
                && slot.cached_phone_key == key
                && !slot.cached_phone_jpeg.is_empty()
            {
                return Some((seq, slot.cached_phone_jpeg.clone()));
            }
            let jpeg = encode_rgba_to_jpeg(
                &slot.rgba,
                slot.width,
                slot.height,
                settings.crop,
                settings.max_width,
                settings.quality,
            )?;
            slot.cached_phone_seq = seq;
            slot.cached_phone_key = key;
            slot.cached_phone_jpeg = jpeg.clone();
            Some((seq, jpeg))
        }
    }
}

fn encode_rgba_to_jpeg(
    rgba: &[u8],
    width: u32,
    height: u32,
    crop: Option<CropRect>,
    max_width: u32,
    quality: u8,
) -> Option<Vec<u8>> {
    let img: RgbaImage = ImageBuffer::from_raw(width, height, rgba.to_vec())?;

    // Optional crop
    let cropped = if let Some(c) = crop {
        let cx = ((c.x.clamp(0.0, 0.98)) * width as f32) as u32;
        let cy = ((c.y.clamp(0.0, 0.98)) * height as f32) as u32;
        let cw = (((c.w.clamp(0.02, 1.0)) * width as f32) as u32).min(width.saturating_sub(cx));
        let ch = (((c.h.clamp(0.02, 1.0)) * height as f32) as u32).min(height.saturating_sub(cy));
        if cw >= 16 && ch >= 16 {
            image::imageops::crop_imm(&img, cx, cy, cw, ch).to_image()
        } else {
            img
        }
    } else {
        img
    };

    // Optional downscale
    let resized = if cropped.width() > max_width && max_width >= 160 {
        let new_h = ((cropped.height() as f64) * (max_width as f64 / cropped.width() as f64))
            .round()
            .max(16.0) as u32;
        image::imageops::resize(&cropped, max_width, new_h, FilterType::Triangle)
    } else {
        cropped
    };

    // Convert RGBA -> RGB for JPEG
    let w = resized.width();
    let h = resized.height();
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for Rgba([r, g, b, _]) in resized.pixels() {
        rgb.push(*r);
        rgb.push(*g);
        rgb.push(*b);
    }

    let mut out = Cursor::new(Vec::with_capacity(64 * 1024));
    let mut enc = JpegEncoder::new_with_quality(&mut out, quality.clamp(35, 95));
    enc.encode(&rgb, w, h, image::ExtendedColorType::Rgb8).ok()?;
    Some(out.into_inner())
}

// =========================================================================
// Backend 1: Windows Graphics Capture (WGC) via `windows-capture`
// =========================================================================

struct WgcFlags {
    mgr: Arc<CaptureManager>,
    stop: Arc<AtomicBool>,
}

struct WgcHandler {
    mgr: Arc<CaptureManager>,
    stop: Arc<AtomicBool>,
    last_emit: Instant,
}

impl GraphicsCaptureApiHandler for WgcHandler {
    type Flags = WgcFlags;
    type Error = Box<dyn std::error::Error + Send + Sync>;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            mgr: ctx.flags.mgr,
            stop: ctx.flags.stop,
            last_emit: Instant::now() - Duration::from_secs(1),
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        capture_control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        if self.stop.load(Ordering::SeqCst) {
            capture_control.stop();
            return Ok(());
        }

        let fps = self.mgr.settings.read().unwrap().fps.clamp(5, 60);
        let min_interval = Duration::from_secs_f64(1.0 / fps as f64);
        if self.last_emit.elapsed() < min_interval {
            return Ok(());
        }
        self.last_emit = Instant::now();

        let width = frame.width();
        let height = frame.height();
        if width == 0 || height == 0 {
            return Ok(());
        }

        let mut buffer = frame.buffer()?;
        let raw = buffer.as_nopadding_buffer()?;
        // ColorFormat::Rgba8 gives tightly packed RGBA bytes
        self.mgr.publish_rgba(width, height, raw.to_vec());
        Ok(())
    }

    fn on_closed(&mut self) -> Result<(), Self::Error> {
        Ok(())
    }
}

fn run_wgc_loop(
    hwnd: isize,
    mgr: Arc<CaptureManager>,
    stop: Arc<AtomicBool>,
) -> Result<(), String> {
    let window = Window::from_raw_hwnd(hwnd as *mut c_void);
    let settings = Settings::new(
        window,
        CursorCaptureSettings::WithoutCursor,
        DrawBorderSettings::WithoutBorder,
        SecondaryWindowSettings::Default,
        MinimumUpdateIntervalSettings::Default,
        DirtyRegionSettings::Default,
        ColorFormat::Rgba8,
        WgcFlags { mgr, stop },
    );
    WgcHandler::start(settings).map_err(|e| format!("{e:?}"))
}

// =========================================================================
// Backend 2: Win32 PrintWindow (PW_RENDERFULLCONTENT) Fallback
// =========================================================================

fn run_printwindow_loop(hwnd_val: isize, mgr: Arc<CaptureManager>, stop: Arc<AtomicBool>) {
    let hwnd = HWND(hwnd_val as *mut c_void);

    while !stop.load(Ordering::SeqCst) {
        let start = Instant::now();
        let fps = mgr.settings.read().unwrap().fps.clamp(5, 60);
        let target_interval = Duration::from_secs_f64(1.0 / fps as f64);

        unsafe {
            if !IsWindow(hwnd).as_bool() {
                break;
            }
            if !IsIconic(hwnd).as_bool() {
                if let Some((w, h, rgba)) = capture_window_printwindow(hwnd) {
                    mgr.publish_rgba(w, h, rgba);
                }
            }
        }

        let elapsed = start.elapsed();
        if elapsed < target_interval {
            thread::sleep(target_interval - elapsed);
        }
    }
}

unsafe fn capture_window_printwindow(hwnd: HWND) -> Option<(u32, u32, Vec<u8>)> {
    let mut rect = RECT::default();
    if GetWindowRect(hwnd, &mut rect).is_err() {
        return None;
    }
    let width = rect.right - rect.left;
    let height = rect.bottom - rect.top;
    if width < 16 || height < 16 {
        return None;
    }

    let hdc_screen = GetDC(HWND::default());
    if hdc_screen.is_invalid() {
        return None;
    }
    let hdc_mem = CreateCompatibleDC(hdc_screen);
    let hbitmap = CreateCompatibleBitmap(hdc_screen, width, height);
    let old_obj = SelectObject(hdc_mem, hbitmap);

    let ok = PrintWindow(hwnd, hdc_mem, PW_RENDERFULLCONTENT).as_bool();
    if !ok {
        let mut client_rect = RECT::default();
        let _ = GetClientRect(hwnd, &mut client_rect);
        let hdc_win = GetDC(hwnd);
        if !hdc_win.is_invalid() {
            let _ = BitBlt(hdc_mem, 0, 0, width, height, hdc_win, 0, 0, SRCCOPY);
            ReleaseDC(hwnd, hdc_win);
        }
    }

    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bgra = vec![0u8; (width * height * 4) as usize];
    let lines = GetDIBits(
        hdc_mem,
        hbitmap,
        0,
        height as u32,
        Some(bgra.as_mut_ptr() as *mut c_void),
        &mut bmi,
        DIB_RGB_COLORS,
    );

    SelectObject(hdc_mem, old_obj);
    let _ = DeleteObject(hbitmap);
    let _ = DeleteDC(hdc_mem);
    ReleaseDC(HWND::default(), hdc_screen);

    if lines == 0 {
        return None;
    }

    // Convert BGRA -> RGBA in place
    for chunk in bgra.chunks_exact_mut(4) {
        chunk.swap(0, 2);
        chunk[3] = 255;
    }

    Some((width as u32, height as u32, bgra))
}
