use crate::capture::{CropRect, PixelOrder, RawFrame};
use crate::server::AppState;
use crate::windows_enum::{list_windows, WindowInfo};
use eframe::egui::{
    self, Color32, ColorImage, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use qrcode::{Color, QrCode};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

const BG_DARK: Color32 = Color32::from_rgb(30, 31, 34);
const BG_PANEL: Color32 = Color32::from_rgb(43, 45, 49);
const BG_CARD: Color32 = Color32::from_rgb(49, 51, 56);
const BORDER: Color32 = Color32::from_rgb(63, 65, 71);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(242, 243, 245);
const TEXT_MUTED: Color32 = Color32::from_rgb(181, 186, 193);
const ACCENT: Color32 = Color32::from_rgb(88, 101, 242);
const GREEN: Color32 = Color32::from_rgb(35, 165, 90);
const AMBER: Color32 = Color32::from_rgb(240, 178, 50);

pub fn build_app_icon() -> egui::IconData {
    let size = 64usize;
    let mut rgba = vec![0u8; size * size * 4];
    let s = size as f32;
    for y in 0..size {
        for x in 0..size {
            let nx = x as f32 / s;
            let ny = y as f32 / s;
            let idx = (y * size + x) * 4;

            let dx = (nx - 0.5).abs() - 0.32;
            let dy = (ny - 0.5).abs() - 0.32;
            if dx.max(0.0).hypot(dy.max(0.0)) > 0.18 {
                continue;
            }

            let mut r = (88.0 + 38.0 * nx) as u8;
            let mut g = (101.0 - 24.0 * ny) as u8;
            let mut b = (242.0 - 18.0 * ny) as u8;

            let in_body = (0.20..=0.64).contains(&nx) && (0.31..=0.69).contains(&ny);
            let in_cone = (0.66..=0.84).contains(&nx)
                && (ny - 0.50).abs() <= (0.06 + (nx - 0.66) * 0.72);
            let lens_d = (nx - 0.42).hypot(ny - 0.50);

            if in_body || in_cone {
                r = 255;
                g = 255;
                b = 255;
            }
            if (0.065..=0.125).contains(&lens_d) {
                r = 88;
                g = 101;
                b = 242;
            }

            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }
    egui::IconData {
        rgba,
        width: size as u32,
        height: size as u32,
    }
}

pub fn run_desktop_app(state: Arc<AppState>) {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Discord CamCast")
            .with_inner_size([1120.0, 720.0])
            .with_min_inner_size([860.0, 580.0])
            .with_icon(Arc::new(build_app_icon())),
        ..Default::default()
    };

    let _ = eframe::run_native(
        "Discord CamCast",
        options,
        Box::new(move |cc| {
            configure_theme(&cc.egui_ctx);
            Ok(Box::new(CamCastApp::new(state)))
        }),
    );
}

fn configure_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_DARK;
    visuals.panel_fill = BG_DARK;
    visuals.faint_bg_color = BG_PANEL;
    visuals.extreme_bg_color = Color32::from_rgb(17, 18, 20);
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.bg_fill = BG_CARD;
    visuals.widgets.inactive.weak_bg_fill = BG_CARD;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(64, 67, 74);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(64, 67, 74);
    visuals.widgets.active.bg_fill = ACCENT;
    visuals.widgets.active.weak_bg_fill = ACCENT;
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    ctx.set_visuals(visuals);
}

struct CamCastApp {
    state: Arc<AppState>,
    windows: Vec<WindowInfo>,
    last_win_refresh: Instant,
    qr_tex: Option<TextureHandle>,
    preview_tex: Option<TextureHandle>,
    last_frame_seq: u64,
    last_raw: Option<Arc<RawFrame>>,
    viewer_registered: bool,
    drag_start: Option<Pos2>,
    drag_current: Option<Pos2>,
    status_hint: String,
    copied_until: Option<Instant>,
}

impl CamCastApp {
    fn new(state: Arc<AppState>) -> Self {
        let windows = list_windows();
        Self {
            state,
            windows,
            last_win_refresh: Instant::now(),
            qr_tex: None,
            preview_tex: None,
            last_frame_seq: 0,
            last_raw: None,
            viewer_registered: false,
            drag_start: None,
            drag_current: None,
            status_hint: "Click any webcam to auto-crop, or click & drag for a custom box."
                .to_string(),
            copied_until: None,
        }
    }

    fn ensure_qr_texture(&mut self, ctx: &egui::Context) {
        if self.qr_tex.is_some() {
            return;
        }
        let Ok(code) = QrCode::new(self.state.phone_url.as_bytes()) else {
            return;
        };
        let qr_w = code.width();
        let quiet = 3usize;
        let total = qr_w + quiet * 2;
        let mut rgba = vec![255u8; total * total * 4];
        for y in 0..qr_w {
            for x in 0..qr_w {
                if code[(x, y)] == Color::Dark {
                    let idx = ((y + quiet) * total + (x + quiet)) * 4;
                    rgba[idx] = 20;
                    rgba[idx + 1] = 20;
                    rgba[idx + 2] = 24;
                    rgba[idx + 3] = 255;
                }
            }
        }
        let img = ColorImage::from_rgba_unmultiplied([total, total], &rgba);
        self.qr_tex = Some(ctx.load_texture("phone_qr", img, TextureOptions::NEAREST));
    }

    fn refresh_preview_texture(&mut self, ctx: &egui::Context) {
        let Some(frame) = self.state.capture.latest_raw_frame() else {
            return;
        };
        if frame.seq == self.last_frame_seq {
            return;
        }
        self.last_frame_seq = frame.seq;

        // Downsample smoothly for preview if larger than 960px wide
        let w = frame.width as usize;
        let h = frame.height as usize;
        let step = if w > 960 { (w / 960).max(2) } else { 1 };
        let pw = (w / step).max(1);
        let ph = (h / step).max(1);

        let mut rgba = Vec::with_capacity(pw * ph * 4);
        match frame.order {
            PixelOrder::Bgra => {
                for py in 0..ph {
                    let sy = (py * step).min(h - 1);
                    let row_off = sy * w * 4;
                    for px in 0..pw {
                        let sx = (px * step).min(w - 1);
                        let i = row_off + sx * 4;
                        rgba.push(frame.pixels[i + 2]);
                        rgba.push(frame.pixels[i + 1]);
                        rgba.push(frame.pixels[i]);
                        rgba.push(255);
                    }
                }
            }
            PixelOrder::Rgba => {
                for py in 0..ph {
                    let sy = (py * step).min(h - 1);
                    let row_off = sy * w * 4;
                    for px in 0..pw {
                        let sx = (px * step).min(w - 1);
                        let i = row_off + sx * 4;
                        rgba.push(frame.pixels[i]);
                        rgba.push(frame.pixels[i + 1]);
                        rgba.push(frame.pixels[i + 2]);
                        rgba.push(255);
                    }
                }
            }
        }

        let img = ColorImage::from_rgba_unmultiplied([pw, ph], &rgba);
        if let Some(tex) = &mut self.preview_tex {
            tex.set(img, TextureOptions::LINEAR);
        } else {
            self.preview_tex = Some(ctx.load_texture("preview", img, TextureOptions::LINEAR));
        }
        self.last_raw = Some(frame);
    }
}

impl Drop for CamCastApp {
    fn drop(&mut self) {
        if self.viewer_registered {
            self.state.capture.remove_viewer();
        }
    }
}

impl eframe::App for CamCastApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));

        // Pause preview viewer registration while minimized -> 0% idle CPU when no phone is connected!
        if !minimized && !self.viewer_registered {
            self.state.capture.add_viewer();
            self.viewer_registered = true;
        } else if minimized && self.viewer_registered {
            self.state.capture.remove_viewer();
            self.viewer_registered = false;
        }

        if self.last_win_refresh.elapsed() > Duration::from_secs(4) {
            self.windows = list_windows();
            self.last_win_refresh = Instant::now();
        }

        self.ensure_qr_texture(ctx);
        if !minimized {
            self.refresh_preview_texture(ctx);
            ctx.request_repaint_after(Duration::from_millis(33));
        } else {
            ctx.request_repaint_after(Duration::from_millis(400));
        }

        let selected_hwnd = *self.state.capture.selected_hwnd.read().unwrap();
        let active_backend = self.state.capture.active_backend.read().unwrap().clone();
        let phones = self.state.phone_clients.load(Ordering::Relaxed);
        let mut settings = self.state.capture.settings.read().unwrap().clone();
        let mut settings_dirty = false;
        let mut restart_capture = false;

        // Top Header Bar
        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::new()
                    .fill(BG_PANEL)
                    .inner_margin(egui::Margin::symmetric(18, 12))
                    .stroke(Stroke::new(1.0, BORDER)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Discord CamCast")
                            .font(FontId::proportional(19.0))
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(10.0);

                    let (dot_col, status_txt) = if selected_hwnd.is_some() {
                        (GREEN, format!("Streaming ({active_backend})"))
                    } else {
                        (AMBER, "Select a Discord window".to_string())
                    };
                    pill(ui, dot_col, &status_txt);

                    let phone_col = if phones > 0 { GREEN } else { TEXT_MUTED };
                    let phone_txt = format!(
                        "{phones} phone{} connected",
                        if phones == 1 { "" } else { "s" }
                    );
                    pill(ui, phone_col, &phone_txt);
                });
            });

        // Right Sidebar: QR Code, Window Picker, Stream Settings
        egui::SidePanel::right("sidebar")
            .resizable(false)
            .exact_width(330.0)
            .frame(
                egui::Frame::new()
                    .fill(BG_DARK)
                    .inner_margin(egui::Margin::symmetric(14, 14)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    // Card 1: Phone QR Code
                    card_frame().show(ui, |ui| {
                        ui.label(
                            RichText::new("1. Open on Your Phone")
                                .strong()
                                .size(14.5)
                                .color(TEXT_PRIMARY),
                        );
                        ui.add_space(6.0);
                        ui.vertical_centered(|ui| {
                            if let Some(tex) = &self.qr_tex {
                                egui::Frame::new()
                                    .fill(Color32::WHITE)
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(6.0)
                                    .show(ui, |ui| {
                                        ui.add(
                                            egui::Image::new(tex)
                                                .fit_to_exact_size(Vec2::splat(146.0)),
                                        );
                                    });
                            }
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new("Scan with phone camera (same Wi-Fi)")
                                    .size(12.0)
                                    .color(TEXT_MUTED),
                            );
                        });
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&self.state.phone_url)
                                        .monospace()
                                        .size(11.5)
                                        .color(TEXT_PRIMARY),
                                )
                                .truncate(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let copied = self
                                        .copied_until
                                        .is_some_and(|t| Instant::now() < t);
                                    let lbl = if copied { "Copied!" } else { "Copy" };
                                    if ui.button(lbl).clicked() {
                                        ctx.copy_text(self.state.phone_url.clone());
                                        self.copied_until =
                                            Some(Instant::now() + Duration::from_secs(2));
                                    }
                                },
                            );
                        });
                    });

                    ui.add_space(10.0);

                    // Card 2: Window Picker
                    card_frame().show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("2. Select Discord Window")
                                    .strong()
                                    .size(14.5)
                                    .color(TEXT_PRIMARY),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button("Refresh").clicked() {
                                        self.windows = list_windows();
                                        self.last_win_refresh = Instant::now();
                                    }
                                },
                            );
                        });
                        ui.add_space(4.0);

                        egui::ScrollArea::vertical()
                            .id_salt("win_list")
                            .max_height(175.0)
                            .show(ui, |ui| {
                                for w in &self.windows {
                                    let is_active = Some(w.hwnd) == selected_hwnd;
                                    let mut label = w.title.clone();
                                    if w.is_discord {
                                        label = format!("[Discord] {label}");
                                    }
                                    if w.is_minimized {
                                        label.push_str(" (Minimized)");
                                    }
                                    let btn = egui::Button::new(
                                        RichText::new(label)
                                            .size(12.5)
                                            .color(if is_active {
                                                Color32::WHITE
                                            } else {
                                                TEXT_PRIMARY
                                            }),
                                    )
                                    .fill(if is_active { ACCENT } else { BG_CARD })
                                    .min_size(Vec2::new(ui.available_width(), 28.0));

                                    if ui.add(btn).clicked() {
                                        self.state.capture.select_window(w.hwnd);
                                    }
                                }
                            });
                    });

                    ui.add_space(10.0);

                    // Card 3: Stream Settings
                    card_frame().show(ui, |ui| {
                        ui.label(
                            RichText::new("3. Stream Settings")
                                .strong()
                                .size(14.5)
                                .color(TEXT_PRIMARY),
                        );
                        ui.add_space(6.0);

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("FPS:").color(TEXT_MUTED));
                            for fps in [15u32, 24, 30] {
                                if ui
                                    .selectable_label(settings.fps == fps, format!("{fps}"))
                                    .clicked()
                                {
                                    settings.fps = fps;
                                    settings_dirty = true;
                                }
                            }
                        });

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Size:").color(TEXT_MUTED));
                            for (mw, lbl) in
                                [(640u32, "640"), (960, "960"), (1280, "720p"), (1920, "1080p")]
                            {
                                if ui
                                    .selectable_label(settings.max_width == mw, lbl)
                                    .clicked()
                                {
                                    settings.max_width = mw;
                                    settings_dirty = true;
                                }
                            }
                        });

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Quality:").color(TEXT_MUTED));
                            if ui
                                .add(egui::Slider::new(&mut settings.quality, 45..=95).suffix("%"))
                                .changed()
                            {
                                settings_dirty = true;
                            }
                        });

                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Engine:").color(TEXT_MUTED));
                            for (key, lbl) in
                                [("printwindow", "PrintWindow (Best)"), ("wgc", "WGC")]
                            {
                                if ui
                                    .selectable_label(settings.backend == key, lbl)
                                    .clicked()
                                    && settings.backend != key
                                {
                                    settings.backend = key.to_string();
                                    settings_dirty = true;
                                    restart_capture = true;
                                }
                            }
                        });
                    });
                });
            });

        // Main Center Panel: Live Preview + Click-to-Auto-Crop
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG_DARK)
                    .inner_margin(egui::Margin {
                        left: 16,
                        right: 4,
                        top: 14,
                        bottom: 14,
                    }),
            )
            .show(ctx, |ui| {
                // Helpful tip banner
                egui::Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(88, 101, 242, 34))
                    .stroke(Stroke::new(
                        1.0,
                        Color32::from_rgba_unmultiplied(88, 101, 242, 95),
                    ))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(12, 9))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(
                                "Tip: Put YouTube or your game fullscreen over Discord — just leave Discord behind it (don't minimize Discord). Click any webcam below to auto-crop!",
                            )
                            .size(12.5)
                            .color(Color32::from_rgb(220, 226, 255)),
                        );
                    });

                ui.add_space(10.0);

                // Preview Header + Crop Buttons
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Live Window Preview & Webcam Crop")
                            .strong()
                            .size(15.0)
                            .color(TEXT_PRIMARY),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Reset Crop (Full)").clicked() {
                            settings.crop = None;
                            settings_dirty = true;
                            self.status_hint = "Showing full window on phone.".to_string();
                        }
                        if ui.button("Trim Discord Bars").clicked() {
                            settings.crop = Some(CropRect {
                                x: 0.01,
                                y: 0.08,
                                w: 0.98,
                                h: 0.80,
                            });
                            settings_dirty = true;
                            self.status_hint = "Trimmed Discord top & bottom bars.".to_string();
                        }
                    });
                });

                ui.add_space(8.0);

                // Preview Canvas Area
                let avail = Vec2::new(ui.available_width(), (ui.available_height() - 28.0).max(200.0));
                egui::Frame::new()
                    .fill(Color32::from_rgb(14, 15, 18))
                    .stroke(Stroke::new(1.0, BORDER))
                    .corner_radius(CornerRadius::same(10))
                    .show(ui, |ui| {
                        let (outer_rect, _) = ui.allocate_exact_size(avail, Sense::hover());

                        if let Some(tex) = &self.preview_tex {
                            let tsize = tex.size_vec2();
                            let scale = (outer_rect.width() / tsize.x)
                                .min(outer_rect.height() / tsize.y);
                            let draw_size = tsize * scale;
                            let img_rect = Rect::from_center_size(outer_rect.center(), draw_size);

                            // Paint live video texture
                            ui.painter().image(
                                tex.id(),
                                img_rect,
                                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                Color32::WHITE,
                            );

                            // Handle click (auto-crop) and drag (manual crop)
                            let resp = ui.interact(
                                img_rect,
                                ui.id().with("preview_crop"),
                                Sense::click_and_drag(),
                            );

                            let norm = |p: Pos2| -> Pos2 {
                                Pos2::new(
                                    ((p.x - img_rect.min.x) / img_rect.width()).clamp(0.0, 1.0),
                                    ((p.y - img_rect.min.y) / img_rect.height()).clamp(0.0, 1.0),
                                )
                            };

                            if resp.drag_started() {
                                if let Some(p) = resp.interact_pointer_pos() {
                                    self.drag_start = Some(norm(p));
                                    self.drag_current = Some(norm(p));
                                }
                            } else if resp.dragged() {
                                if let Some(p) = resp.interact_pointer_pos() {
                                    self.drag_current = Some(norm(p));
                                }
                            } else if resp.drag_stopped() {
                                if let (Some(a), Some(b)) = (self.drag_start, self.drag_current) {
                                    let x = a.x.min(b.x);
                                    let y = a.y.min(b.y);
                                    let w = (a.x - b.x).abs();
                                    let h = (a.y - b.y).abs();
                                    if w > 0.04 && h > 0.04 {
                                        settings.crop = Some(CropRect { x, y, w, h });
                                        settings_dirty = true;
                                        self.status_hint = format!(
                                            "Custom crop applied ({}% × {}%).",
                                            (w * 100.0).round() as u32,
                                            (h * 100.0).round() as u32
                                        );
                                    }
                                }
                                self.drag_start = None;
                                self.drag_current = None;
                            } else if resp.clicked() {
                                if let Some(p) = resp.interact_pointer_pos() {
                                    let np = norm(p);
                                    if let Some(raw) = &self.last_raw {
                                        if let Some(detected) =
                                            auto_detect_webcam_tile(raw, np.x, np.y)
                                        {
                                            settings.crop = Some(detected);
                                            settings_dirty = true;
                                            self.status_hint =
                                                "Auto-cropped to clicked webcam! Click another webcam or Reset Crop."
                                                    .to_string();
                                        } else {
                                            self.status_hint =
                                                "Couldn't detect a tile edge there — try clicking the center of a webcam or dragging a box."
                                                    .to_string();
                                        }
                                    }
                                }
                            }

                            // Draw crop overlay (dimmed outside + blurple outline)
                            let preview_crop = match (self.drag_start, self.drag_current) {
                                (Some(a), Some(b)) => Some(CropRect {
                                    x: a.x.min(b.x),
                                    y: a.y.min(b.y),
                                    w: (a.x - b.x).abs(),
                                    h: (a.y - b.y).abs(),
                                }),
                                _ => settings.crop,
                            };

                            if let Some(c) = preview_crop {
                                if c.w > 0.01 && c.h > 0.01 {
                                    let cr = Rect::from_min_size(
                                        Pos2::new(
                                            img_rect.min.x + c.x * img_rect.width(),
                                            img_rect.min.y + c.y * img_rect.height(),
                                        ),
                                        Vec2::new(c.w * img_rect.width(), c.h * img_rect.height()),
                                    );
                                    let dim = Color32::from_rgba_unmultiplied(0, 0, 0, 135);
                                    let painter = ui.painter();
                                    // Top, bottom, left, right dim bands
                                    painter.rect_filled(
                                        Rect::from_min_max(
                                            img_rect.min,
                                            Pos2::new(img_rect.max.x, cr.min.y),
                                        ),
                                        0.0,
                                        dim,
                                    );
                                    painter.rect_filled(
                                        Rect::from_min_max(
                                            Pos2::new(img_rect.min.x, cr.max.y),
                                            img_rect.max,
                                        ),
                                        0.0,
                                        dim,
                                    );
                                    painter.rect_filled(
                                        Rect::from_min_max(
                                            Pos2::new(img_rect.min.x, cr.min.y),
                                            Pos2::new(cr.min.x, cr.max.y),
                                        ),
                                        0.0,
                                        dim,
                                    );
                                    painter.rect_filled(
                                        Rect::from_min_max(
                                            Pos2::new(cr.max.x, cr.min.y),
                                            Pos2::new(img_rect.max.x, cr.max.y),
                                        ),
                                        0.0,
                                        dim,
                                    );
                                    painter.rect_stroke(
                                        cr,
                                        2.0,
                                        Stroke::new(2.5, ACCENT),
                                        StrokeKind::Outside,
                                    );
                                }
                            }
                        } else {
                            ui.painter().text(
                                outer_rect.center(),
                                egui::Align2::CENTER_CENTER,
                                "Select a Discord window on the right to start live preview",
                                FontId::proportional(15.0),
                                TEXT_MUTED,
                            );
                        }
                    });

                ui.add_space(6.0);
                ui.label(RichText::new(&self.status_hint).size(12.0).color(TEXT_MUTED));
            });

        if settings_dirty {
            *self.state.capture.settings.write().unwrap() = settings;
        }
        if restart_capture {
            self.state.capture.restart_capture();
        }
    }
}

fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(BG_PANEL)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(12))
}

fn pill(ui: &mut egui::Ui, dot_color: Color32, text: &str) {
    egui::Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(egui::Margin::symmetric(10, 4))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter().circle_filled(rect.center(), 4.0, dot_color);
                ui.label(RichText::new(text).size(12.0).color(TEXT_MUTED));
            });
        });
}

// =========================================================================
// Native Click-to-Auto-Crop Webcam Tile Detector
// =========================================================================

fn is_gutter_pixel(pixels: &[u8], idx: usize, order: PixelOrder) -> bool {
    let (r, g, b) = match order {
        PixelOrder::Bgra => (pixels[idx + 2], pixels[idx + 1], pixels[idx]),
        PixelOrder::Rgba => (pixels[idx], pixels[idx + 1], pixels[idx + 2]),
    };
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    max_c < 64 && (max_c - min_c) < 18
}

fn is_row_gutter(frame: &RawFrame, y: usize, x0: usize, x1: usize) -> bool {
    let w = frame.width as usize;
    let step = ((x1.saturating_sub(x0)) / 140).max(1);
    let mut gutter = 0usize;
    let mut total = 0usize;
    let mut x = x0;
    while x <= x1 {
        total += 1;
        if is_gutter_pixel(&frame.pixels, (y * w + x) * 4, frame.order) {
            gutter += 1;
        }
        x += step;
    }
    total > 0 && (gutter * 100 / total) >= 90
}

fn is_col_gutter(frame: &RawFrame, x: usize, y0: usize, y1: usize) -> bool {
    let w = frame.width as usize;
    let step = ((y1.saturating_sub(y0)) / 140).max(1);
    let mut gutter = 0usize;
    let mut total = 0usize;
    let mut y = y0;
    while y <= y1 {
        total += 1;
        if is_gutter_pixel(&frame.pixels, (y * w + x) * 4, frame.order) {
            gutter += 1;
        }
        y += step;
    }
    total > 0 && (gutter * 100 / total) >= 90
}

fn auto_detect_webcam_tile(frame: &RawFrame, norm_x: f32, norm_y: f32) -> Option<CropRect> {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w < 64 || h < 64 {
        return None;
    }
    let cx = ((norm_x * w as f32).round() as usize).clamp(2, w - 3);
    let cy = ((norm_y * h as f32).round() as usize).clamp(2, h - 3);
    let run_len = 3usize;

    let scan_left = |start_x: usize, y0: usize, y1: usize| -> usize {
        let mut run = 0;
        for x in (0..=start_x).rev() {
            if is_col_gutter(frame, x, y0, y1) {
                run += 1;
                if run >= run_len {
                    return x + run_len;
                }
            } else {
                run = 0;
            }
        }
        0
    };
    let scan_right = |start_x: usize, y0: usize, y1: usize| -> usize {
        let mut run = 0;
        for x in start_x..w {
            if is_col_gutter(frame, x, y0, y1) {
                run += 1;
                if run >= run_len {
                    return x.saturating_sub(run_len);
                }
            } else {
                run = 0;
            }
        }
        w - 1
    };
    let scan_up = |start_y: usize, x0: usize, x1: usize| -> usize {
        let mut run = 0;
        for y in (0..=start_y).rev() {
            if is_row_gutter(frame, y, x0, x1) {
                run += 1;
                if run >= run_len {
                    return y + run_len;
                }
            } else {
                run = 0;
            }
        }
        0
    };
    let scan_down = |start_y: usize, x0: usize, x1: usize| -> usize {
        let mut run = 0;
        for y in start_y..h {
            if is_row_gutter(frame, y, x0, x1) {
                run += 1;
                if run >= run_len {
                    return y.saturating_sub(run_len);
                }
            } else {
                run = 0;
            }
        }
        h - 1
    };

    let probe_h = ((h as f32 * 0.07) as usize).clamp(20, 70);
    let mut left = scan_left(cx, cy.saturating_sub(probe_h), (cy + probe_h).min(h - 1));
    let mut right = scan_right(cx, cy.saturating_sub(probe_h), (cy + probe_h).min(h - 1));

    let pad_x = (((right.saturating_sub(left)) as f32 * 0.08) as usize).max(4);
    let mut top = scan_up(cy, (left + pad_x).min(cx), right.saturating_sub(pad_x).max(cx));
    let mut bottom = scan_down(cy, (left + pad_x).min(cx), right.saturating_sub(pad_x).max(cx));

    let pad_y = (((bottom.saturating_sub(top)) as f32 * 0.08) as usize).max(4);
    left = scan_left(cx, (top + pad_y).min(cy), bottom.saturating_sub(pad_y).max(cy));
    right = scan_right(cx, (top + pad_y).min(cy), bottom.saturating_sub(pad_y).max(cy));

    let pad_x2 = (((right.saturating_sub(left)) as f32 * 0.06) as usize).max(4);
    top = scan_up(cy, (left + pad_x2).min(cx), right.saturating_sub(pad_x2).max(cx));
    bottom = scan_down(cy, (left + pad_x2).min(cx), right.saturating_sub(pad_x2).max(cx));

    let bw = right.saturating_sub(left);
    let bh = bottom.saturating_sub(top);
    if bw < (w as f32 * 0.08) as usize || bh < (h as f32 * 0.08) as usize {
        return None;
    }
    if bw > (w as f32 * 0.96) as usize && bh > (h as f32 * 0.96) as usize {
        return None;
    }

    Some(CropRect {
        x: (left as f32 / w as f32).clamp(0.0, 1.0),
        y: (top as f32 / h as f32).clamp(0.0, 1.0),
        w: (bw as f32 / w as f32).clamp(0.02, 1.0),
        h: (bh as f32 / h as f32).clamp(0.02, 1.0),
    })
}
