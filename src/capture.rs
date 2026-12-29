use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{ImageBuffer, RgbImage};
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use windows::Win32::Foundation::{BOOL, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ, SRCCOPY,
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
    pub backend: String, // "printwindow" | "wgc" | "auto"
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PixelOrder {
    Bgra,
    Rgba,
}

/// Immutable captured frame shared via Arc so encoding never blocks capture.
pub struct RawFrame {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub order: PixelOrder,
    pub pixels: Vec<u8>,
}

type PhoneCacheKey = (u64, u32, u8, Option<[u32; 4]>);

#[derive(Default)]
struct EncodedCache {
    preview_seq: u64,
    preview_jpeg: Arc<Vec<u8>>,
    phone_key: PhoneCacheKey,
    phone_jpeg: Arc<Vec<u8>>,
}

pub struct CaptureManager {
    pub settings: RwLock<StreamSettings>,
    pub selected_hwnd: RwLock<Option<isize>>,
    pub active_backend: RwLock<String>,
    pub active_viewers: AtomicUsize,
    latest_frame: RwLock<Option<Arc<RawFrame>>>,
    encoded_cache: Mutex<EncodedCache>,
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
            active_viewers: AtomicUsize::new(0),
            latest_frame: RwLock::new(None),
            encoded_cache: Mutex::new(EncodedCache::default()),
            frame_notify: Notify::new(),
            stop_flag: Mutex::new(None),
            seq_counter: AtomicU64::new(0),
        })
    }

    pub fn add_viewer(&self) {
        self.active_viewers.fetch_add(1, Ordering::Relaxed);
    }

    pub fn remove_viewer(&self) {
        self.active_viewers.fetch_sub(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn has_viewers(&self) -> bool {
        self.active_viewers.load(Ordering::Relaxed) > 0
    }

    pub fn latest_raw_frame(&self) -> Option<Arc<RawFrame>> {
        self.latest_frame.read().unwrap().clone()
    }

    pub fn select_window(self: &Arc<Self>, hwnd: isize) {
        *self.selected_hwnd.write().unwrap() = Some(hwnd);
        self.restart_capture();
    }

    pub fn restart_capture(self: &Arc<Self>) {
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
            }

            if !stop.load(Ordering::SeqCst) {
                *mgr.active_backend.write().unwrap() = "printwindow".to_string();
                run_printwindow_loop(hwnd, Arc::clone(&mgr), Arc::clone(&stop));
            }
        });
    }

    pub fn publish_frame(&self, width: u32, height: u32, order: PixelOrder, pixels: Vec<u8>) {
        if width == 0 || height == 0 || pixels.len() < (width * height * 4) as usize {
            return;
        }
        let seq = self.seq_counter.fetch_add(1, Ordering::SeqCst) + 1;
        let frame = Arc::new(RawFrame {
            seq,
            width,
            height,
            order,
            pixels,
        });
        *self.latest_frame.write().unwrap() = Some(frame);
        self.frame_notify.notify_waiters();
    }

    /// Encodes on-demand outside the frame lock, sharing the cached JPEG across viewers.
    pub fn get_encoded_frame(&self, for_phone: bool, last_seq: u64) -> Option<(u64, Arc<Vec<u8>>)> {
        let frame = self.latest_frame.read().unwrap().clone()?;
        if frame.seq == 0 || frame.seq == last_seq {
            return None;
        }

        let settings = self.settings.read().unwrap().clone();
        let seq = frame.seq;

        if !for_phone {
            {
                let cache = self.encoded_cache.lock().unwrap();
                if cache.preview_seq == seq && !cache.preview_jpeg.is_empty() {
                    return Some((seq, Arc::clone(&cache.preview_jpeg)));
                }
            }
            let jpeg = Arc::new(encode_frame_to_jpeg(&frame, None, 960, 72)?);
            let mut cache = self.encoded_cache.lock().unwrap();
            cache.preview_seq = seq;
            cache.preview_jpeg = Arc::clone(&jpeg);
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
            let key = (seq, settings.max_width, settings.quality, crop_key);
            {
                let cache = self.encoded_cache.lock().unwrap();
                if cache.phone_key == key && !cache.phone_jpeg.is_empty() {
                    return Some((seq, Arc::clone(&cache.phone_jpeg)));
                }
            }
            let jpeg = Arc::new(encode_frame_to_jpeg(
                &frame,
                settings.crop,
                settings.max_width,
                settings.quality,
            )?);
            let mut cache = self.encoded_cache.lock().unwrap();
            cache.phone_key = key;
            cache.phone_jpeg = Arc::clone(&jpeg);
            Some((seq, jpeg))
        }
    }
}

/// Fast strided FNV-1a fingerprint to detect unchanged frames in < 5 microseconds.
fn frame_fingerprint(pixels: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    let step = (pixels.len() / 1024).max(64);
    let mut i = 0;
    while i + 4 <= pixels.len() {
        let word = u32::from_ne_bytes([pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]);
        hash ^= word as u64;
        hash = hash.wrapping_mul(0x100000001b3);
        i += step;
    }
    hash
}

/// Crops directly from BGRA/RGBA into tight RGB (skipping uncropped pixels & alpha),
/// downscales only if needed, and encodes JPEG.
fn encode_frame_to_jpeg(
    frame: &RawFrame,
    crop: Option<CropRect>,
    max_width: u32,
    quality: u8,
) -> Option<Vec<u8>> {
    let w = frame.width;
    let h = frame.height;

    let (cx, cy, cw, ch) = if let Some(c) = crop {
        let x0 = ((c.x.clamp(0.0, 0.98)) * w as f32) as u32;
        let y0 = ((c.y.clamp(0.0, 0.98)) * h as f32) as u32;
        let rw = (((c.w.clamp(0.02, 1.0)) * w as f32) as u32).min(w.saturating_sub(x0));
        let rh = (((c.h.clamp(0.02, 1.0)) * h as f32) as u32).min(h.saturating_sub(y0));
        if rw >= 16 && rh >= 16 {
            (x0, y0, rw, rh)
        } else {
            (0, 0, w, h)
        }
    } else {
        (0, 0, w, h)
    };

    // Extract cropped region directly to tightly packed RGB
    let mut rgb = Vec::with_capacity((cw * ch * 3) as usize);
    let stride = (w * 4) as usize;
    let row_bytes = (cw * 4) as usize;
    let x_off = (cx * 4) as usize;

    match frame.order {
        PixelOrder::Bgra => {
            for y in cy..(cy + ch) {
                let start = (y as usize) * stride + x_off;
                let row = &frame.pixels[start..start + row_bytes];
                for px in row.as_chunks::<4>().0 {
                    rgb.push(px[2]);
                    rgb.push(px[1]);
                    rgb.push(px[0]);
                }
            }
        }
        PixelOrder::Rgba => {
            for y in cy..(cy + ch) {
                let start = (y as usize) * stride + x_off;
                let row = &frame.pixels[start..start + row_bytes];
                for px in row.as_chunks::<4>().0 {
                    rgb.push(px[0]);
                    rgb.push(px[1]);
                    rgb.push(px[2]);
                }
            }
        }
    }

    let (out_w, out_h, final_rgb) = if cw > max_width && max_width >= 160 {
        let new_h = ((ch as f64) * (max_width as f64 / cw as f64))
            .round()
            .max(16.0) as u32;
        let img: RgbImage = ImageBuffer::from_raw(cw, ch, rgb)?;
        let resized = image::imageops::resize(&img, max_width, new_h, FilterType::Triangle);
        (max_width, new_h, resized.into_raw())
    } else {
        (cw, ch, rgb)
    };

    let mut out = Cursor::new(Vec::with_capacity(64 * 1024));
    let mut enc = JpegEncoder::new_with_quality(&mut out, quality.clamp(35, 95));
    enc.encode(&final_rgb, out_w, out_h, image::ExtendedColorType::Rgb8)
        .ok()?;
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

        // Skip all pixel copies when no phone or preview is connected!
        if !self.mgr.has_viewers() {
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
        self.mgr
            .publish_frame(width, height, PixelOrder::Rgba, raw.to_vec());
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
// Backend 2: Win32 PrintWindow with Reusable GDI Surface (Zero Per-Frame Alloc)
// =========================================================================

struct GdiSurface {
    hdc_screen: HDC,
    hdc_mem: HDC,
    hbitmap: HBITMAP,
    old_obj: HGDIOBJ,
    width: i32,
    height: i32,
    scratch_bgra: Vec<u8>,
}

impl GdiSurface {
    fn new() -> Self {
        Self {
            hdc_screen: HDC::default(),
            hdc_mem: HDC::default(),
            hbitmap: HBITMAP::default(),
            old_obj: HGDIOBJ::default(),
            width: 0,
            height: 0,
            scratch_bgra: Vec::new(),
        }
    }

    unsafe fn ensure_size(&mut self, width: i32, height: i32) -> bool {
        if self.width == width && self.height == height && !self.hbitmap.is_invalid() {
            return true;
        }
        self.release();

        let hdc_screen = GetDC(HWND::default());
        if hdc_screen.is_invalid() {
            return false;
        }
        let hdc_mem = CreateCompatibleDC(hdc_screen);
        let hbitmap = CreateCompatibleBitmap(hdc_screen, width, height);
        if hdc_mem.is_invalid() || hbitmap.is_invalid() {
            if !hbitmap.is_invalid() {
                let _ = DeleteObject(hbitmap);
            }
            if !hdc_mem.is_invalid() {
                let _ = DeleteDC(hdc_mem);
            }
            ReleaseDC(HWND::default(), hdc_screen);
            return false;
        }
        let old_obj = SelectObject(hdc_mem, hbitmap);

        self.hdc_screen = hdc_screen;
        self.hdc_mem = hdc_mem;
        self.hbitmap = hbitmap;
        self.old_obj = old_obj;
        self.width = width;
        self.height = height;
        self.scratch_bgra.resize((width * height * 4) as usize, 0);
        true
    }

    unsafe fn capture(&mut self, hwnd: HWND) -> Option<(u32, u32, &[u8])> {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return None;
        }
        let width = rect.right - rect.left;
        let height = rect.bottom - rect.top;
        if width < 16 || height < 16 {
            return None;
        }
        if !self.ensure_size(width, height) {
            return None;
        }

        let ok = PrintWindow(hwnd, self.hdc_mem, PW_RENDERFULLCONTENT).as_bool();
        if !ok {
            let mut client_rect = RECT::default();
            let _ = GetClientRect(hwnd, &mut client_rect);
            let hdc_win = GetDC(hwnd);
            if !hdc_win.is_invalid() {
                let _ = BitBlt(self.hdc_mem, 0, 0, width, height, hdc_win, 0, 0, SRCCOPY);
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

        let lines = GetDIBits(
            self.hdc_mem,
            self.hbitmap,
            0,
            height as u32,
            Some(self.scratch_bgra.as_mut_ptr() as *mut c_void),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        if lines == 0 {
            return None;
        }

        Some((width as u32, height as u32, &self.scratch_bgra))
    }

    unsafe fn release(&mut self) {
        if !self.hdc_mem.is_invalid() {
            if !self.old_obj.is_invalid() {
                SelectObject(self.hdc_mem, self.old_obj);
                self.old_obj = HGDIOBJ::default();
            }
            if !self.hbitmap.is_invalid() {
                let _ = DeleteObject(self.hbitmap);
                self.hbitmap = HBITMAP::default();
            }
            let _ = DeleteDC(self.hdc_mem);
            self.hdc_mem = HDC::default();
        }
        if !self.hdc_screen.is_invalid() {
            ReleaseDC(HWND::default(), self.hdc_screen);
            self.hdc_screen = HDC::default();
        }
        self.width = 0;
        self.height = 0;
    }
}

impl Drop for GdiSurface {
    fn drop(&mut self) {
        unsafe {
            self.release();
        }
    }
}

fn run_printwindow_loop(hwnd_val: isize, mgr: Arc<CaptureManager>, stop: Arc<AtomicBool>) {
    let hwnd = HWND(hwnd_val as *mut c_void);
    let mut surface = GdiSurface::new();
    let mut last_hash: u64 = 0;
    let mut last_publish = Instant::now() - Duration::from_secs(10);

    while !stop.load(Ordering::SeqCst) {
        // Zero-CPU idle mode when no phone or preview is connected!
        if !mgr.has_viewers() {
            last_hash = 0;
            thread::sleep(Duration::from_millis(200));
            continue;
        }

        let start = Instant::now();
        let fps = mgr.settings.read().unwrap().fps.clamp(5, 60);
        let target_interval = Duration::from_secs_f64(1.0 / fps as f64);

        unsafe {
            if !IsWindow(hwnd).as_bool() {
                break;
            }
            if !IsIconic(hwnd).as_bool() {
                if let Some((w, h, bgra)) = surface.capture(hwnd) {
                    let hash = frame_fingerprint(bgra);
                    // Skip publishing identical static frames (refresh at least once/sec for new viewers)
                    if hash != last_hash || last_publish.elapsed() >= Duration::from_secs(1) {
                        last_hash = hash;
                        last_publish = Instant::now();
                        mgr.publish_frame(w, h, PixelOrder::Bgra, bgra.to_vec());
                    }
                }
            }
        }

        let elapsed = start.elapsed();
        if elapsed < target_interval {
            thread::sleep(target_interval - elapsed);
        }
    }
}
