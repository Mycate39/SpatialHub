//! Petite fenêtre de réglages (egui) + icône de la zone de notification.

mod icon;
mod png;
mod tray;

use crate::audio::{AudioService, EngineState, OutputKind, Shared, Status};
use crate::autostart;
use crate::config::{Config, OutputMode, Preset, Sliders};
use eframe::egui::{self, Color32, CornerRadius, RichText, Stroke, Vec2};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tray_icon::menu::MenuEvent;
use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    IsWindowVisible, SW_HIDE, SW_SHOW, SW_SHOWNORMAL, SetForegroundWindow, ShowWindow,
};
use windows::core::{HSTRING, PCWSTR, w};

const ACCENT: Color32 = Color32::from_rgb(43, 179, 163);
const WARN: Color32 = Color32::from_rgb(230, 170, 60);
const ERROR: Color32 = Color32::from_rgb(225, 95, 85);
const MUTED: Color32 = Color32::from_rgb(140, 146, 156);
const CARD: Color32 = Color32::from_rgb(32, 35, 40);
const VB_CABLE_URL: &str = "https://vb-audio.com/Cable/";

/// Fenêtre native : on la cache/affiche nous-mêmes pour la garder vivante dans la zone de notification.
#[derive(Clone)]
struct WindowCtl {
    hwnd: isize,
    visible: Arc<AtomicBool>,
}

impl WindowCtl {
    fn show(&self) {
        if self.hwnd == 0 {
            return;
        }
        unsafe {
            let h = HWND(self.hwnd as *mut _);
            let _ = ShowWindow(h, SW_SHOW);
            let _ = SetForegroundWindow(h);
        }
        self.visible.store(true, Ordering::Relaxed);
    }

    fn hide(&self) {
        if self.hwnd == 0 {
            return;
        }
        unsafe {
            let _ = ShowWindow(HWND(self.hwnd as *mut _), SW_HIDE);
        }
        self.visible.store(false, Ordering::Relaxed);
    }

    /// La fenêtre peut être affichée de l'extérieur (relance de l'app : voir `claim_single_instance`).
    fn refresh(&self) {
        if self.hwnd != 0 {
            let v = unsafe { IsWindowVisible(HWND(self.hwnd as *mut _)).as_bool() };
            self.visible.store(v, Ordering::Relaxed);
        }
    }

    /// Masque le rendu de la fenêtre sans la cacher (DWM) : eframe l'affiche d'office après la
    /// première image, on la cache ensuite sans qu'elle apparaisse à l'écran.
    fn cloak(&self, on: bool) {
        if self.hwnd == 0 {
            return;
        }
        let v = windows::core::BOOL::from(on);
        unsafe {
            let _ = windows::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                HWND(self.hwnd as *mut _),
                windows::Win32::Graphics::Dwm::DWMWA_CLOAK,
                &v as *const _ as *const _,
                size_of::<windows::core::BOOL>() as u32,
            );
        }
    }

    fn toggle(&self) {
        if self.visible.load(Ordering::Relaxed) { self.hide() } else { self.show() }
    }
}

fn open_external(target: &str, args: Option<&str>) {
    unsafe {
        let args_h = args.map(HSTRING::from);
        let args_p = args_h.as_ref().map(|h| PCWSTR(h.as_ptr())).unwrap_or(PCWSTR::null());
        ShellExecuteW(None, w!("open"), &HSTRING::from(target), args_p, PCWSTR::null(), SW_SHOWNORMAL);
    }
}

type ServiceSlot = Arc<Mutex<Option<AudioService>>>;

fn quit(service: &ServiceSlot) -> ! {
    if let Some(mut s) = service.lock().unwrap().take() {
        s.shared.config().save();
        s.stop();
    }
    log::info!("arrêt demandé");
    std::process::exit(0);
}

/// `screenshot` : enregistre une capture de la fenêtre puis quitte (vérification visuelle).
pub fn run(service: AudioService, start_hidden: bool, screenshot: Option<std::path::PathBuf>) -> eframe::Result {
    let icon = egui::IconData { rgba: icon::rgba(64, true), width: 64, height: 64 };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("SpatialHub")
            .with_inner_size([400.0, if screenshot.is_some() { 900.0 } else { 640.0 }])
            .with_min_inner_size([360.0, 420.0])
            .with_icon(icon)
            .with_visible(!start_hidden),
        ..Default::default()
    };
    let listen_quit = screenshot.is_none();
    eframe::run_native(
        "SpatialHub",
        options,
        Box::new(move |cc| {
            let mut app = SpatialApp::new(cc, service, !start_hidden, listen_quit);
            app.screenshot = screenshot.map(|p| (p, Instant::now(), false));
            Ok(Box::new(app))
        }),
    )
}

pub struct SpatialApp {
    shared: Arc<Shared>,
    service: ServiceSlot,
    window: WindowCtl,
    tray: Option<tray::Tray>,
    saved_gen: u64,
    pending_save: Option<Instant>,
    autostart: bool,
    autostart_error: Option<String>,
    screenshot: Option<(std::path::PathBuf, Instant, bool)>,
    /// Fenêtre à cacher dès qu'eframe l'a affichée (après la première image).
    hide_at_start: bool,
    frames: u32,
}

impl SpatialApp {
    fn new(cc: &eframe::CreationContext<'_>, service: AudioService, visible: bool, listen_quit: bool) -> Self {
        setup_style(&cc.egui_ctx);
        let hwnd = match cc.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
            _ => 0,
        };
        let window = WindowCtl { hwnd, visible: Arc::new(AtomicBool::new(visible)) };
        let shared = service.shared.clone();
        let saved_gen = shared.config_generation();
        let service: ServiceSlot = Arc::new(Mutex::new(Some(service)));

        let tray = match tray::Tray::new() {
            Ok(t) => Some(t),
            Err(e) => {
                log::warn!("icône de notification indisponible : {e}");
                None
            }
        };
        // Sans icône de notification, la fenêtre doit rester visible.
        if tray.is_none() {
            window.show();
        }
        // Démarrage en arrière-plan : voir `logic` (caché après la première image).
        let hide_at_start = !visible && tray.is_some();
        if hide_at_start {
            window.cloak(true);
        }

        // Une capture de test tourne à côté de l'app ouverte : elle ne doit pas recevoir son arrêt.
        if listen_quit {
            let service = service.clone();
            crate::autostart::listen_for_quit(move || quit(&service));
        }

        {
            let ctx = cc.egui_ctx.clone();
            let shared = shared.clone();
            let window = window.clone();
            let service = service.clone();
            let dirty = tray.as_ref().map(|t| t.dirty.clone());
            MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
                let id = e.id.0.as_str();
                let set_kind = |mode: OutputMode| {
                    if let Some(out) = shared.status().output {
                        shared.update_config(|c| c.set_output_mode(&out.id, mode));
                    }
                };
                match id {
                    tray::ID_OUT_HEADPHONES => set_kind(OutputMode::Casque),
                    tray::ID_OUT_SPEAKERS => set_kind(OutputMode::Enceintes),
                    tray::ID_OPEN => window.show(),
                    tray::ID_TOGGLE => shared.update_config(|c| c.enabled = !c.enabled),
                    tray::ID_AUTO => shared.update_config(|c| c.auto_preset = true),
                    tray::ID_QUIT => quit(&service),
                    other => {
                        if let Some(p) = tray::preset_from_id(other) {
                            shared.update_config(|c| {
                                c.auto_preset = false;
                                c.preset = p;
                            });
                        }
                    }
                }
                if let Some(d) = &dirty {
                    d.store(true, Ordering::Relaxed);
                }
                ctx.request_repaint();
            })));
        }
        {
            let ctx = cc.egui_ctx.clone();
            let window = window.clone();
            TrayIconEvent::set_event_handler(Some(move |e: TrayIconEvent| {
                if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                    window.toggle();
                    ctx.request_repaint();
                }
            }));
        }

        Self {
            shared,
            service,
            window,
            tray,
            saved_gen,
            pending_save: None,
            autostart: autostart::is_enabled(),
            autostart_error: None,
            screenshot: None,
            hide_at_start,
            frames: 0,
        }
    }
}

fn setup_style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = Color32::from_rgb(22, 24, 28);
    v.window_fill = v.panel_fill;
    v.selection.bg_fill = ACCENT.gamma_multiply(0.85);
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(52, 57, 64);
    v.widgets.inactive.weak_bg_fill = Color32::from_rgb(40, 44, 50);
    v.slider_trailing_fill = true;
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        s.spacing.button_padding = Vec2::new(10.0, 6.0);
        s.spacing.slider_width = 190.0;
    });
}

impl eframe::App for SpatialApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frames = self.frames.saturating_add(1);
        if self.hide_at_start {
            if self.frames >= 2 {
                self.window.hide();
                self.window.cloak(false);
                self.hide_at_start = false;
            } else {
                ctx.request_repaint();
            }
        }
        let cfg = self.shared.config();
        let status = self.shared.status();
        if let Some(t) = self.tray.as_mut() {
            t.sync(&cfg, status.preset, status.output_kind);
        }
        // Sauvegarde différée de la configuration.
        let generation = self.shared.config_generation();
        if generation != self.saved_gen {
            let since = *self.pending_save.get_or_insert_with(Instant::now);
            if since.elapsed() > Duration::from_millis(800) {
                cfg.save();
                self.saved_gen = generation;
                self.pending_save = None;
            }
        }
        self.window.refresh();
        let visible = self.window.visible.load(Ordering::Relaxed);
        ctx.request_repaint_after(if visible { Duration::from_millis(120) } else { Duration::from_millis(700) });
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if ctx.input(|i| i.viewport().close_requested()) && self.tray.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.window.hide();
        }
        let before = self.shared.config();
        let mut cfg = before.clone();
        let status = self.shared.status();
        egui::Frame::central_panel(ui.style()).inner_margin(14.0).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                self.header(ui, &mut cfg, &status);
                self.notices(ui, &status);
                card(ui, |ui| preset_section(ui, &mut cfg, &status));
                card(ui, |ui| sliders_section(ui, &mut cfg, &status));
                card(ui, |ui| eq_section(ui, &mut cfg, &status));
                card(ui, |ui| output_section(ui, &mut cfg, &status));
                self.advanced(ui, &mut cfg, &status);
            });
        });
        if cfg != before {
            self.shared.update_config(|c| *c = cfg);
        }
        if let Some((path, start, requested)) = self.screenshot.as_mut()
            && !*requested
            && start.elapsed() > screenshot_delay()
        {
            *requested = true;
            let path = path.clone();
            let slot = self.service.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |img| {
                let rgba: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                if let Err(e) = png::write(&path, img.width() as u32, img.height() as u32, &rgba) {
                    log::error!("capture : {e}");
                }
                // Arrêt propre : remet notamment les applis en direct sur la sortie par défaut.
                if let Some(mut s) = slot.lock().unwrap().take() {
                    s.stop();
                }
                std::process::exit(0);
            })));
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(mut s) = self.service.lock().unwrap().take() {
            s.shared.config().save();
            s.stop();
        }
    }
}

/// Délai avant la capture de test (`SPATIALHUB_SCREENSHOT_DELAY_MS`, 2,5 s par défaut).
fn screenshot_delay() -> Duration {
    let ms = std::env::var("SPATIALHUB_SCREENSHOT_DELAY_MS").ok().and_then(|v| v.parse().ok()).unwrap_or(2500);
    Duration::from_millis(ms)
}

fn card(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(CARD).corner_radius(CornerRadius::same(10)).inner_margin(12.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
    ui.add_space(4.0);
}

fn section_title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).strong().size(15.0));
}

/// Interrupteur à glissière.
fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = Vec2::new(52.0, 28.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, egui::Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool(resp.id, *on);
    let off = Color32::from_rgb(70, 75, 84);
    let lerp = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t) as u8;
    let bg = Color32::from_rgb(lerp(off.r(), ACCENT.r()), lerp(off.g(), ACCENT.g()), lerp(off.b(), ACCENT.b()));
    let radius = rect.height() / 2.0;
    ui.painter().rect_filled(rect, radius, bg);
    let x = rect.left() + radius + t * (rect.width() - 2.0 * radius);
    ui.painter().circle_filled(egui::pos2(x, rect.center().y), radius - 4.0, Color32::WHITE);
    resp
}

/// Rangée de boutons exclusifs. Renvoie l'index cliqué.
fn segmented(ui: &mut egui::Ui, labels: &[&str], selected: Option<usize>) -> Option<usize> {
    let mut clicked = None;
    let n = labels.len() as f32;
    let spacing = ui.spacing().item_spacing.x;
    let w = ((ui.available_width() - spacing * (n - 1.0)) / n).floor();
    ui.horizontal(|ui| {
        for (i, label) in labels.iter().enumerate() {
            let on = selected == Some(i);
            let text = if on { RichText::new(*label).strong().color(Color32::WHITE) } else { RichText::new(*label) };
            let mut b = egui::Button::new(text).min_size(Vec2::new(w, 34.0)).corner_radius(8.0);
            if on {
                b = b.fill(ACCENT.gamma_multiply(0.85));
            }
            if ui.add(b).clicked() {
                clicked = Some(i);
            }
        }
    });
    clicked
}

fn state_line(status: &Status) -> (Color32, String) {
    match &status.state {
        EngineState::Running => {
            let mut s = format!("En marche · {}", status.output_kind.label());
            if !status.input_desc.is_empty() {
                s.push_str(&format!(" · {}", status.input_desc));
            }
            (ACCENT, s)
        }
        EngineState::Starting => (WARN, "Démarrage…".into()),
        EngineState::NoCable => (ERROR, "Câble virtuel introuvable".into()),
        EngineState::NoOutput => (ERROR, "Aucune sortie audio".into()),
        EngineState::Error(_) => (ERROR, "Erreur audio".into()),
    }
}

impl SpatialApp {
    fn header(&mut self, ui: &mut egui::Ui, cfg: &mut Config, status: &Status) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("SpatialHub").size(22.0).strong());
                let (color, text) = state_line(status);
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.5, color);
                    ui.label(RichText::new(text).color(MUTED));
                });
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                toggle_switch(ui, &mut cfg.enabled).on_hover_text("Activer / désactiver le son spatial");
            });
        });
        ui.add_space(6.0);
    }

    fn notices(&mut self, ui: &mut egui::Ui, status: &Status) {
        let notice = |ui: &mut egui::Ui, color: Color32, title: &str, body: &str| {
            egui::Frame::new()
                .fill(color.gamma_multiply(0.18))
                .stroke(Stroke::new(1.0, color.gamma_multiply(0.6)))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(title).strong().color(color));
                    ui.label(body);
                })
        };
        match &status.state {
            EngineState::NoCable => {
                notice(
                    ui,
                    ERROR,
                    "Installe VB-Audio Virtual Cable",
                    "SpatialHub récupère le son de Windows grâce à ce câble virtuel gratuit. \
                     Installe-le, redémarre le PC, puis choisis « CABLE Input » comme sortie par défaut.",
                );
                if ui.button("Télécharger VB-Cable (site officiel)").clicked() {
                    open_external(VB_CABLE_URL, None);
                }
            }
            EngineState::NoOutput => {
                notice(ui, ERROR, "Aucune sortie", "Branche un casque ou des enceintes.");
            }
            EngineState::Error(e) => {
                notice(ui, ERROR, "Problème audio (nouvel essai automatique)", e);
            }
            EngineState::Running if !status.cable_is_default => {
                notice(
                    ui,
                    WARN,
                    "Windows n'envoie pas son audio vers SpatialHub",
                    "Choisis « CABLE Input » comme périphérique de sortie dans les paramètres son de Windows.",
                );
                if ui.button("Ouvrir les paramètres son").clicked() {
                    open_external("ms-settings:sound", None);
                }
            }
            EngineState::Running if status.input_desc.starts_with("Stéréo") => {
                notice(
                    ui,
                    WARN,
                    "Astuce : passe le câble en 7.1",
                    "Panneau Son > Lecture > CABLE Input > Configurer > 7.1 Surround. \
                     Les jeux et films enverront alors un vrai son multicanal.",
                );
                if ui.button("Ouvrir le panneau Son").clicked() {
                    open_external("control.exe", Some("mmsys.cpl"));
                }
            }
            _ => {}
        }
    }

    fn advanced(&mut self, ui: &mut egui::Ui, cfg: &mut Config, status: &Status) {
        egui::CollapsingHeader::new(RichText::new("Avancé").strong()).default_open(self.screenshot.is_some()).show(
            ui,
            |ui| {
                ui.checkbox(&mut cfg.detect_app, "Choisir le préréglage selon l'application");
                ui.checkbox(&mut cfg.detect_content, "Analyser le son pour choisir le préréglage");

                ui.checkbox(&mut cfg.osd_presets, "Afficher un indicateur quand le préréglage change")
                    .on_hover_text("Petite bulle « Film », « Musique » ou « Jeu » en bas de l'écran pendant 1,5 s");

                ui.checkbox(&mut cfg.sync_volume, "Le volume de Windows règle la vraie sortie").on_hover_text(
                    "Le curseur et les touches de volume agissent sur le câble virtuel : SpatialHub recopie \
                     ce volume (et le muet) sur la vraie sortie",
                );

                let mut autostart = self.autostart;
                if ui.checkbox(&mut autostart, "Lancer SpatialHub avec Windows").changed() {
                    match autostart::set_enabled(autostart) {
                        Ok(()) => {
                            self.autostart = autostart;
                            self.autostart_error = None;
                        }
                        Err(e) => self.autostart_error = Some(e),
                    }
                }
                if let Some(e) = &self.autostart_error {
                    ui.colored_label(ERROR, e);
                }
                if !cfg.ignored_apps.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(format!("Applis ignorées : {}", cfg.ignored_apps.join(", "))).small());
                        if ui.small_button("Tout réactiver").clicked() {
                            cfg.ignored_apps.clear();
                        }
                    });
                }

                ui.add_space(4.0);
                ui.label("Source (câble virtuel)");
                let current = cfg
                    .source_device
                    .as_ref()
                    .and_then(|id| status.devices.iter().find(|d| &d.id == id))
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| "VB-Audio (automatique)".into());
                egui::ComboBox::from_id_salt("source")
                    .selected_text(current)
                    .width(ui.available_width() - 8.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut cfg.source_device, None, "VB-Audio (automatique)");
                        for d in status.devices.iter().filter(|d| d.is_virtual) {
                            ui.selectable_value(&mut cfg.source_device, Some(d.id.clone()), &d.name);
                        }
                    });

                ui.add_space(6.0);
                meters(ui, &self.shared);
                let mut info = format!("Latence ~{:.0} ms · CPU {:.1} %", status.latency_ms, status.cpu * 100.0);
                if status.state == EngineState::Running {
                    info.push_str(&format!(" · dérive {:+.0} ppm · coupures {}", status.drift_ppm, status.underruns));
                }
                ui.label(RichText::new(info).small().color(MUTED));
                if !status.output_desc.is_empty() {
                    ui.label(RichText::new(format!("Sortie : {}", status.output_desc)).small().color(MUTED));
                }
                ui.horizontal(|ui| {
                    if ui.small_button("Dossier des réglages").clicked() {
                        open_external(&crate::config::data_dir().display().to_string(), None);
                    }
                    if ui.small_button("Réinitialiser tout").clicked() {
                        *cfg = Config::default();
                    }
                });
            },
        );
    }
}

fn preset_section(ui: &mut egui::Ui, cfg: &mut Config, status: &Status) {
    section_title(ui, "Préréglage");
    let labels = ["Auto", "Film", "Musique", "Jeu"];
    let selected = if cfg.auto_preset { 0 } else { 1 + Preset::ALL.iter().position(|p| *p == cfg.preset).unwrap_or(0) };
    if let Some(i) = segmented(ui, &labels, Some(selected)) {
        if i == 0 {
            cfg.auto_preset = true;
        } else {
            cfg.auto_preset = false;
            cfg.preset = Preset::ALL[i - 1];
        }
    }
    if cfg.auto_preset {
        let text = match &status.auto {
            Some(d) => format!("Choisi : {} · {}", d.preset.label(), d.reason),
            None => "Analyse en cours…".into(),
        };
        ui.label(RichText::new(text).color(MUTED));
        // Permet de corriger une mauvaise déduction (ex. une appli prise pour un jeu).
        if let Some(exe) = status.auto.as_ref().and_then(|d| d.decided_by_app.clone())
            && ui.small_button(format!("Ne pas tenir compte de {exe}")).clicked()
            && !cfg.ignored_apps.contains(&exe)
        {
            cfg.ignored_apps.push(exe);
        }
    }
}

fn sliders_section(ui: &mut egui::Ui, cfg: &mut Config, status: &Status) {
    let preset = if cfg.auto_preset { status.preset } else { cfg.preset };
    ui.horizontal(|ui| {
        section_title(ui, &format!("Réglages « {} »", preset.label()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("Par défaut").clicked() {
                *cfg.sliders_mut(preset) = Sliders::defaults(preset);
            }
        });
    });
    let s = cfg.sliders_mut(preset);
    slider_row(ui, "Intensité", "Force de l'effet : 0 = stéréo normale", &mut s.intensity);
    slider_row(ui, "Pièce", "Taille et présence de la pièce virtuelle", &mut s.room);
    slider_row(ui, "Largeur", "Écartement des sons devant toi", &mut s.width);
}

fn slider_row(ui: &mut egui::Ui, label: &str, help: &str, value: &mut f32) {
    ui.horizontal(|ui| {
        ui.add_sized([70.0, 20.0], egui::Label::new(label)).on_hover_text(help);
        let mut pct = (*value * 100.0).round();
        let resp = ui.add(egui::Slider::new(&mut pct, 0.0..=100.0).show_value(false).trailing_fill(true));
        if resp.changed() {
            *value = pct / 100.0;
        }
        ui.label(RichText::new(format!("{pct:.0} %")).color(MUTED));
    });
}

fn eq_section(ui: &mut egui::Ui, cfg: &mut Config, status: &Status) {
    ui.horizontal(|ui| {
        section_title(ui, "Égaliseur");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add_enabled(cfg.eq != Default::default(), egui::Button::new("À plat").small()).clicked() {
                cfg.eq = Default::default();
            }
        });
    });
    let r = crate::dsp::eq::RANGE_DB;
    eq_row(ui, "Graves", "Basses fréquences (autour de 120 Hz et en dessous)", &mut cfg.eq.low, r);
    eq_row(ui, "Médiums", "Voix et instruments (autour de 1 kHz)", &mut cfg.eq.mid, r);
    eq_row(ui, "Aigus", "Brillance et détails (6 kHz et au-dessus)", &mut cfg.eq.high, r);
    if let Some(out) = &status.output {
        bass_row(ui, cfg, &out.id, status.output_kind == OutputKind::Enceintes);
    }
}

/// Basses franches : réglage mémorisé pour la sortie en cours.
fn bass_row(ui: &mut egui::Ui, cfg: &mut Config, out_id: &str, speakers: bool) {
    let mut bp = cfg.bass_for(out_id);
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_sized([70.0, 20.0], egui::Label::new("Basses")).on_hover_text(
            "Basses franches et distinctes : grave renforcé et resserré, bas-médium éclairci, et plus \
             de basses quand le volume est bas. Réglage mémorisé pour cette sortie.",
        );
        let mut pct = (bp.amount * 100.0).round();
        let resp = ui.add(egui::Slider::new(&mut pct, 0.0..=100.0).step_by(5.0).show_value(false));
        if resp.double_clicked() {
            pct = 0.0;
        }
        bp.amount = pct / 100.0;
        let text = if pct < 0.5 { "Non".to_string() } else { format!("{pct:.0} %") };
        ui.label(RichText::new(text).color(MUTED));
    });
    if speakers {
        ui.checkbox(&mut bp.subwoofer, "Caisson de basses sur cette sortie").on_hover_text(
            "Sans caisson, SpatialHub fait entendre les basses trop graves pour de petites enceintes \
             en ajoutant leurs harmoniques (l'oreille reconstitue la note).",
        );
    }
    if bp != cfg.bass_for(out_id) {
        cfg.set_bass(out_id, bp);
    }
}

fn eq_row(ui: &mut egui::Ui, label: &str, help: &str, value: &mut f32, range: f32) {
    ui.horizontal(|ui| {
        ui.add_sized([70.0, 20.0], egui::Label::new(label)).on_hover_text(help);
        let mut db = (*value * 2.0).round() / 2.0;
        let resp = ui.add(egui::Slider::new(&mut db, -range..=range).step_by(0.5).show_value(false));
        // Double-clic : retour à 0.
        if resp.double_clicked() {
            db = 0.0;
        }
        if db != *value {
            *value = db;
        }
        let text = if db.abs() < 0.05 { "0 dB".to_string() } else { format!("{db:+.1} dB") };
        ui.label(RichText::new(text).color(MUTED));
    });
}

fn output_section(ui: &mut egui::Ui, cfg: &mut Config, status: &Status) {
    section_title(ui, "Sortie");
    let auto_name = match &status.output {
        Some(o) if cfg.output_device.is_none() => format!("Automatique ({})", o.name),
        _ => "Automatique".into(),
    };
    let current = cfg
        .output_device
        .as_ref()
        .and_then(|id| status.devices.iter().find(|d| &d.id == id))
        .map(|d| d.name.clone())
        .unwrap_or_else(|| auto_name.clone());
    egui::ComboBox::from_id_salt("output").selected_text(current).width(ui.available_width() - 8.0).show_ui(ui, |ui| {
        ui.selectable_value(&mut cfg.output_device, None, auto_name);
        for d in status.devices.iter().filter(|d| !d.is_cable) {
            ui.selectable_value(&mut cfg.output_device, Some(d.id.clone()), &d.name);
        }
    });
    if let Some(out) = &status.output {
        // Le choix est mémorisé pour cette sortie uniquement.
        let modes = [OutputMode::Auto, OutputMode::Casque, OutputMode::Enceintes];
        let detected = if out.form_factor.is_headphones() { "casque" } else { "enceintes" };
        let auto_label = format!("Auto ({detected})");
        let labels = [auto_label.as_str(), "Casque", "Enceintes"];
        let mode = cfg.output_mode_for(&out.id);
        let sel = modes.iter().position(|m| *m == mode);
        if let Some(i) = segmented(ui, &labels, sel) {
            cfg.set_output_mode(&out.id, modes[i]);
        }
        let hint = if mode == OutputMode::Auto && out.form_factor.is_headphones() {
            "Windows annonce une prise casque. Si tu y as branché des enceintes, choisis « Enceintes »."
        } else {
            "Choix mémorisé pour cette sortie."
        };
        ui.label(RichText::new(hint).small().color(MUTED));
        let hk = status_hotkey(status);
        if !hk.is_empty() {
            let ok = hk == cfg.hotkey;
            let text = if ok { format!("Bascule rapide : {hk}") } else { hk };
            ui.label(RichText::new(text).small().color(if ok { MUTED } else { WARN }));
        }
    }
    if status.output_kind == OutputKind::Enceintes && status.passthrough {
        ui.label(RichText::new("Système multicanal détecté : canaux envoyés directement.").small().color(MUTED));
    }
    ui.checkbox(&mut cfg.auto_level, "Niveau automatique (évite saturation et sauts de volume)");
    direct_apps_ui(ui, cfg, status);
}

/// « Spotify.exe » -> « Spotify ».
fn app_label(exe: &str) -> String {
    let base = exe.strip_suffix(".exe").or_else(|| exe.strip_suffix(".EXE")).unwrap_or(exe);
    let mut c = base.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

fn direct_apps_ui(ui: &mut egui::Ui, cfg: &mut Config, status: &Status) {
    let r = &status.routing;
    ui.add_space(8.0);
    ui.label(RichText::new("Applis en direct").strong());
    ui.label(
        RichText::new(
            "Elles sortent directement sur ta sortie, sans effet ni égaliseur : idéal pour la musique pendant un jeu.",
        )
        .small()
        .color(MUTED),
    );
    if let Some(e) = &r.error {
        ui.colored_label(WARN, e);
        return;
    }
    let mut remove = None;
    ui.horizontal_wrapped(|ui| {
        for (i, exe) in cfg.direct_apps.iter().enumerate() {
            let active = r.routed.iter().any(|x| x.eq_ignore_ascii_case(exe));
            let mut text = RichText::new(format!("{}  ×", app_label(exe)));
            if active {
                text = text.color(ACCENT);
            }
            let hint = if active { "Redirigée en ce moment. Clic : retirer" } else { "Pas lancée. Clic : retirer" };
            if ui.small_button(text).on_hover_text(hint).clicked() {
                remove = Some(i);
            }
        }
        let listed = |exe: &str| cfg.direct_apps.iter().any(|x| x.eq_ignore_ascii_case(exe));
        let candidates: Vec<&String> = r.cable_apps.iter().filter(|e| !listed(e)).collect();
        let mut chosen = None;
        egui::ComboBox::from_id_salt("add_direct").selected_text("+ Ajouter").width(120.0).show_ui(ui, |ui| {
            if candidates.is_empty() {
                ui.label(RichText::new("Lance ta musique : elle apparaîtra ici.").small().color(MUTED));
            }
            for exe in candidates {
                let music = crate::audio::routing::MUSIC_APPS.contains(&exe.as_str());
                let label = if music { format!("{} (musique)", app_label(exe)) } else { app_label(exe) };
                if ui.selectable_label(false, label).clicked() {
                    chosen = Some(exe.clone());
                }
            }
        });
        if let Some(exe) = chosen {
            cfg.direct_apps.push(exe);
        }
    });
    if let Some(i) = remove {
        cfg.direct_apps.remove(i);
    }
    if !cfg.direct_apps.is_empty() {
        ui.checkbox(&mut cfg.direct_only_in_game, "Seulement pendant un jeu").on_hover_text(
            "Le reste du temps, ces applis passent par SpatialHub (effet + égaliseur). \
             Après avoir quitté le jeu, la bascule se fait au bout de 15 s.",
        );
        if cfg.direct_only_in_game {
            let text = match &r.game {
                Some(g) => format!("Jeu détecté ({}) : applis en direct.", app_label(g)),
                None => "Pas de jeu : ces applis passent par SpatialHub.".into(),
            };
            ui.label(RichText::new(text).small().color(MUTED));
        }
    }
}

fn status_hotkey(status: &Status) -> String {
    status.hotkey.clone()
}

fn meters(ui: &mut egui::Ui, shared: &Shared) {
    let live = &shared.live;
    for (name, v) in [("G", live.meter_l.get()), ("D", live.meter_r.get())] {
        ui.horizontal(|ui| {
            ui.label(RichText::new(name).small().color(MUTED));
            let w = ui.available_width() - 8.0;
            let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 6.0), egui::Sense::hover());
            ui.painter().rect_filled(rect, 3.0, Color32::from_rgb(45, 49, 56));
            let db = 20.0 * v.max(1e-5).log10();
            let frac = ((db + 60.0) / 60.0).clamp(0.0, 1.0);
            let mut fill = rect;
            fill.set_width(rect.width() * frac);
            let color = if db > -3.0 { WARN } else { ACCENT };
            ui.painter().rect_filled(fill, 3.0, color);
        });
    }
    let red = live.limiter_reduction.get();
    if red < 0.97 {
        ui.label(RichText::new(format!("Limiteur : -{:.1} dB", -20.0 * red.log10())).small().color(WARN));
    }
}
