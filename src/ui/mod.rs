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

/// Après une mise à jour : lance la nouvelle version (qui attend notre fermeture) puis quitte.
fn restart_updated(service: &ServiceSlot, exe: std::path::PathBuf, show_window: bool) -> ! {
    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("--after-update");
    if show_window {
        cmd.arg("--window");
    }
    if let Err(e) = cmd.spawn() {
        log::error!("relance après mise à jour : {e}");
    }
    quit(service)
}

/// `screenshot` : enregistre une capture de la fenêtre puis quitte (vérification visuelle).
pub fn run(service: AudioService, start_hidden: bool, screenshot: Option<std::path::PathBuf>) -> eframe::Result {
    let icon = egui::IconData { rgba: icon::rgba(64, true), width: 64, height: 64 };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("SpatialHub")
            .with_inner_size([400.0, if screenshot.is_some() { 1350.0 } else { 640.0 }])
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
    updater: crate::update::Updater,
    /// Vrai après un clic sur « Installer » : une erreur est alors affichée en évidence.
    update_tried: bool,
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
                    tray::ID_OPEN | tray::ID_UPDATE => window.show(),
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
            updater: Default::default(),
            update_tried: false,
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
        if self.screenshot.is_none() {
            let c = ctx.clone();
            self.updater.tick(cfg.check_updates, move || c.request_repaint());
        }
        let update = self.updater.state();
        if let Some(t) = self.tray.as_mut() {
            t.sync(&cfg, status.preset, status.output_kind);
            t.set_update(match &update {
                crate::update::State::Available(r) => Some(r.version.as_str()),
                _ => None,
            });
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
                self.update_notice(ui);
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
fn segmented(ui: &mut egui::Ui, labels: &[&str], selected: Option<usize>, first_hint: &str) -> Option<usize> {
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
            let mut resp = ui.add(b);
            if i == 0 && !first_hint.is_empty() {
                resp = resp.on_hover_text(first_hint);
            }
            if resp.clicked() {
                clicked = Some(i);
            }
        }
    });
    clicked
}

fn state_line(status: &Status) -> (Color32, String) {
    match &status.state {
        EngineState::Running => {
            let mut s = tr!(
                format!("En marche · {}", status.output_kind.label()),
                format!("Running · {}", status.output_kind.label())
            );
            if !status.input_desc.is_empty() {
                s.push_str(&format!(" · {}", status.input_desc));
            }
            (ACCENT, s)
        }
        EngineState::Starting => (WARN, tr!("Démarrage…", "Starting…").into()),
        EngineState::NoCable => (ERROR, tr!("Câble virtuel introuvable", "Virtual cable not found").into()),
        EngineState::NoOutput => (ERROR, tr!("Aucune sortie audio", "No audio output").into()),
        EngineState::Error(_) => (ERROR, tr!("Erreur audio", "Audio error").into()),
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
                toggle_switch(ui, &mut cfg.enabled)
                    .on_hover_text(tr!("Activer / désactiver le son spatial", "Turn spatial sound on / off"));
            });
        });
        ui.add_space(6.0);
    }

    fn install_update(&mut self, ctx: &egui::Context, rel: crate::update::Release) {
        self.update_tried = true;
        let c = ctx.clone();
        let service = self.service.clone();
        let visible = self.window.visible.clone();
        self.updater.install(
            rel,
            move || c.request_repaint(),
            move |exe| restart_updated(&service, exe, visible.load(Ordering::Relaxed)),
        );
    }

    fn update_notice(&mut self, ui: &mut egui::Ui) {
        use crate::update::State;
        let state = self.updater.state();
        let frame = |ui: &mut egui::Ui, add: &mut dyn FnMut(&mut egui::Ui)| {
            egui::Frame::new()
                .fill(ACCENT.gamma_multiply(0.16))
                .stroke(Stroke::new(1.0, ACCENT.gamma_multiply(0.6)))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    add(ui);
                });
            ui.add_space(4.0);
        };
        match state {
            State::Available(rel) => {
                let mut install = false;
                frame(ui, &mut |ui| {
                    ui.label(
                        RichText::new(tr!(
                            format!("Nouvelle version disponible : {}", rel.version),
                            format!("New version available: {}", rel.version)
                        ))
                        .strong()
                        .color(ACCENT),
                    );
                    ui.label(tr!(
                        format!("Tu as la version {}.", crate::update::current_version()),
                        format!("You have version {}.", crate::update::current_version())
                    ));
                    ui.horizontal(|ui| {
                        install = ui.button(tr!("Installer et redémarrer", "Install and restart")).clicked();
                        if ui.button(tr!("Nouveautés", "What's new")).clicked() {
                            open_external(&rel.page, None);
                        }
                    });
                });
                if install {
                    self.install_update(&ui.ctx().clone(), rel);
                }
            }
            State::Downloading(p) => frame(ui, &mut |ui| {
                ui.label(tr!("Téléchargement de la mise à jour…", "Downloading the update…"));
                ui.add(egui::ProgressBar::new(p).show_percentage());
            }),
            State::Restarting => frame(ui, &mut |ui| {
                ui.label(tr!("Mise à jour installée : redémarrage…", "Update installed: restarting…"));
            }),
            State::Failed(e) if self.update_tried => frame(ui, &mut |ui| {
                ui.label(RichText::new(tr!("La mise à jour a échoué", "The update failed")).strong().color(ERROR));
                ui.label(&e);
            }),
            _ => {}
        }
    }

    fn update_settings(&mut self, ui: &mut egui::Ui, cfg: &mut Config) {
        use crate::update::State;
        ui.checkbox(
            &mut cfg.check_updates,
            tr!("Rechercher les mises à jour automatiquement", "Check for updates automatically"),
        );
        ui.horizontal_wrapped(|ui| {
            let state = self.updater.state();
            let text = match &state {
                State::Checking => tr!("recherche…", "checking…").to_string(),
                State::UpToDate => tr!("à jour", "up to date").to_string(),
                State::Available(r) => tr!(format!("{} disponible", r.version), format!("{} available", r.version)),
                State::Failed(e) => tr!(format!("échec : {e}"), format!("failed: {e}")),
                _ => String::new(),
            };
            let mut line = format!("Version {}", crate::update::current_version());
            if !text.is_empty() {
                line.push_str(&format!(" · {text}"));
            }
            ui.label(RichText::new(line).small().color(MUTED));
            if ui.small_button(tr!("Rechercher maintenant", "Check now")).clicked() {
                let c = ui.ctx().clone();
                self.updater.check_now(move || c.request_repaint());
            }
        });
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
                    tr!("Installe VB-Audio Virtual Cable", "Install VB-Audio Virtual Cable"),
                    tr!(
                        "SpatialHub récupère le son de Windows grâce à ce câble virtuel gratuit. \
                         Installe-le, redémarre le PC, puis choisis « CABLE Input » comme sortie par défaut.",
                        "SpatialHub captures the sound of Windows through this free virtual cable. \
                         Install it, restart the PC, then pick \"CABLE Input\" as the default output."
                    ),
                );
                if ui.button(tr!("Télécharger VB-Cable (site officiel)", "Download VB-Cable (official site)")).clicked()
                {
                    open_external(VB_CABLE_URL, None);
                }
            }
            EngineState::NoOutput => {
                notice(
                    ui,
                    ERROR,
                    tr!("Aucune sortie", "No output"),
                    tr!("Branche un casque ou des enceintes.", "Plug in headphones or speakers."),
                );
            }
            EngineState::Error(e) => {
                notice(
                    ui,
                    ERROR,
                    tr!("Problème audio (nouvel essai automatique)", "Audio problem (retrying automatically)"),
                    e,
                );
            }
            EngineState::Running if !status.cable_is_default => {
                notice(
                    ui,
                    WARN,
                    tr!(
                        "Windows n'envoie pas son audio vers SpatialHub",
                        "Windows isn't sending its sound to SpatialHub"
                    ),
                    tr!(
                        "Choisis « CABLE Input » comme périphérique de sortie dans les paramètres son de Windows.",
                        "Pick \"CABLE Input\" as the output device in the Windows sound settings."
                    ),
                );
                if ui.button(tr!("Ouvrir les paramètres son", "Open sound settings")).clicked() {
                    open_external("ms-settings:sound", None);
                }
            }
            EngineState::Running if status.input_desc.starts_with(tr!("Stéréo", "Stereo")) => {
                notice(
                    ui,
                    WARN,
                    tr!("Astuce : passe le câble en 7.1", "Tip: switch the cable to 7.1"),
                    tr!(
                        "Panneau Son > Lecture > CABLE Input > Configurer > 7.1 Surround. \
                         Les jeux et films enverront alors un vrai son multicanal.",
                        "Sound panel > Playback > CABLE Input > Configure > 7.1 Surround. \
                         Games and movies will then send true multichannel sound."
                    ),
                );
                if ui.button(tr!("Ouvrir le panneau Son", "Open the Sound panel")).clicked() {
                    open_external("control.exe", Some("mmsys.cpl"));
                }
            }
            _ => {}
        }
    }

    fn advanced(&mut self, ui: &mut egui::Ui, cfg: &mut Config, status: &Status) {
        egui::CollapsingHeader::new(RichText::new(tr!("Avancé", "Advanced")).strong())
            .default_open(self.screenshot.is_some())
            .show(ui, |ui| {
                ui.checkbox(
                    &mut cfg.detect_app,
                    tr!("Choisir le préréglage selon l'application", "Pick the preset from the app in use"),
                );
                ui.checkbox(
                    &mut cfg.detect_content,
                    tr!("Analyser le son pour choisir le préréglage", "Analyze the sound to pick the preset"),
                );

                ui.checkbox(
                    &mut cfg.osd_presets,
                    tr!(
                        "Afficher un indicateur quand le préréglage change",
                        "Show an indicator when the preset changes"
                    ),
                )
                .on_hover_text(tr!(
                    "Petite bulle « Film », « Musique » ou « Jeu » en bas de l'écran pendant 1,5 s",
                    "Small \"Movie\", \"Music\" or \"Game\" bubble at the bottom of the screen for 1.5 s"
                ));

                ui.checkbox(
                    &mut cfg.sync_volume,
                    tr!("Le volume de Windows règle la vraie sortie", "Windows volume controls the real output"),
                )
                .on_hover_text(tr!(
                    "Le curseur et les touches de volume agissent sur le câble virtuel : SpatialHub recopie \
                     ce volume (et le muet) sur la vraie sortie",
                    "The volume slider and keys act on the virtual cable: SpatialHub copies that volume \
                     (and mute) to the real output"
                ));

                let mut autostart = self.autostart;
                if ui
                    .checkbox(&mut autostart, tr!("Lancer SpatialHub avec Windows", "Start SpatialHub with Windows"))
                    .changed()
                {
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
                self.update_settings(ui, cfg);
                if !cfg.ignored_apps.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(tr!(
                                format!("Applis ignorées : {}", cfg.ignored_apps.join(", ")),
                                format!("Ignored apps: {}", cfg.ignored_apps.join(", "))
                            ))
                            .small(),
                        );
                        if ui.small_button(tr!("Tout réactiver", "Re-enable all")).clicked() {
                            cfg.ignored_apps.clear();
                        }
                    });
                }

                ui.add_space(4.0);
                ui.label(tr!("Source (câble virtuel)", "Source (virtual cable)"));
                let current = cfg
                    .source_device
                    .as_ref()
                    .and_then(|id| status.devices.iter().find(|d| &d.id == id))
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| tr!("VB-Audio (automatique)", "VB-Audio (automatic)").into());
                egui::ComboBox::from_id_salt("source")
                    .selected_text(current)
                    .width(ui.available_width() - 8.0)
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut cfg.source_device,
                            None,
                            tr!("VB-Audio (automatique)", "VB-Audio (automatic)"),
                        );
                        for d in status.devices.iter().filter(|d| d.is_virtual) {
                            ui.selectable_value(&mut cfg.source_device, Some(d.id.clone()), &d.name);
                        }
                    });

                ui.add_space(6.0);
                meters(ui, &self.shared);
                let mut info = tr!(
                    format!("Latence ~{:.0} ms · CPU {:.1} %", status.latency_ms, status.cpu * 100.0),
                    format!("Latency ~{:.0} ms · CPU {:.1}%", status.latency_ms, status.cpu * 100.0)
                );
                if status.state == EngineState::Running {
                    info.push_str(&tr!(
                        format!(" · dérive {:+.0} ppm · coupures {}", status.drift_ppm, status.underruns),
                        format!(" · drift {:+.0} ppm · dropouts {}", status.drift_ppm, status.underruns)
                    ));
                }
                ui.label(RichText::new(info).small().color(MUTED));
                if !status.output_desc.is_empty() {
                    ui.label(
                        RichText::new(tr!(
                            format!("Sortie : {}", status.output_desc),
                            format!("Output: {}", status.output_desc)
                        ))
                        .small()
                        .color(MUTED),
                    );
                }
                ui.horizontal(|ui| {
                    if ui.small_button(tr!("Dossier des réglages", "Settings folder")).clicked() {
                        open_external(&crate::config::data_dir().display().to_string(), None);
                    }
                    if ui.small_button(tr!("Réinitialiser tout", "Reset everything")).clicked() {
                        *cfg = Config::default();
                    }
                });
            });
    }
}

fn preset_section(ui: &mut egui::Ui, cfg: &mut Config, status: &Status) {
    section_title(ui, tr!("Préréglage", "Preset"));
    let labels = ["Auto", Preset::Film.label(), Preset::Musique.label(), Preset::Jeu.label()];
    let selected = if cfg.auto_preset { 0 } else { 1 + Preset::ALL.iter().position(|p| *p == cfg.preset).unwrap_or(0) };
    if let Some(i) = segmented(ui, &labels, Some(selected), "") {
        if i == 0 {
            cfg.auto_preset = true;
        } else {
            cfg.auto_preset = false;
            cfg.preset = Preset::ALL[i - 1];
        }
    }
    if cfg.auto_preset {
        let text = match &status.auto {
            Some(d) => tr!(
                format!("Choisi : {} · {}", d.preset.label(), d.reason),
                format!("Chosen: {} · {}", d.preset.label(), d.reason)
            ),
            None => tr!("Analyse en cours…", "Analyzing…").into(),
        };
        ui.label(RichText::new(text).color(MUTED));
        // Permet de corriger une mauvaise déduction (ex. une appli prise pour un jeu).
        if let Some(exe) = status.auto.as_ref().and_then(|d| d.decided_by_app.clone())
            && ui.small_button(tr!(format!("Ne pas tenir compte de {exe}"), format!("Ignore {exe}"))).clicked()
            && !cfg.ignored_apps.contains(&exe)
        {
            cfg.ignored_apps.push(exe);
        }
    }
}

fn sliders_section(ui: &mut egui::Ui, cfg: &mut Config, status: &Status) {
    let preset = if cfg.auto_preset { status.preset } else { cfg.preset };
    ui.horizontal(|ui| {
        section_title(ui, &tr!(format!("Réglages « {} »", preset.label()), format!("\"{}\" settings", preset.label())));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button(tr!("Par défaut", "Default")).clicked() {
                *cfg.sliders_mut(preset) = Sliders::defaults(preset);
            }
        });
    });
    let s = cfg.sliders_mut(preset);
    slider_row(
        ui,
        tr!("Intensité", "Intensity"),
        tr!("Force de l'effet : 0 = stéréo normale", "Effect strength: 0 = plain stereo"),
        &mut s.intensity,
    );
    slider_row(
        ui,
        tr!("Pièce", "Room"),
        tr!("Taille et présence de la pièce virtuelle", "Size and presence of the virtual room"),
        &mut s.room,
    );
    slider_row(
        ui,
        tr!("Largeur", "Width"),
        tr!("Écartement des sons devant toi", "How wide the sounds in front of you are spread"),
        &mut s.width,
    );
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
        section_title(ui, tr!("Égaliseur", "Equalizer"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add_enabled(cfg.eq != Default::default(), egui::Button::new(tr!("À plat", "Flat")).small()).clicked()
            {
                cfg.eq = Default::default();
            }
        });
    });
    let r = crate::dsp::eq::RANGE_DB;
    eq_row(
        ui,
        tr!("Graves", "Low"),
        tr!("Basses fréquences (autour de 120 Hz et en dessous)", "Low frequencies (around 120 Hz and below)"),
        &mut cfg.eq.low,
        r,
    );
    eq_row(
        ui,
        tr!("Médiums", "Mid"),
        tr!("Voix et instruments (autour de 1 kHz)", "Voices and instruments (around 1 kHz)"),
        &mut cfg.eq.mid,
        r,
    );
    eq_row(
        ui,
        tr!("Aigus", "High"),
        tr!("Brillance et détails (6 kHz et au-dessus)", "Brilliance and detail (6 kHz and above)"),
        &mut cfg.eq.high,
        r,
    );
    if let Some(out) = &status.output {
        bass_row(ui, cfg, &out.id, status.output_kind == OutputKind::Enceintes);
    }
}

/// Basses franches : réglage mémorisé pour la sortie en cours.
fn bass_row(ui: &mut egui::Ui, cfg: &mut Config, out_id: &str, speakers: bool) {
    let mut bp = cfg.bass_for(out_id);
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_sized([70.0, 20.0], egui::Label::new(tr!("Basses", "Bass"))).on_hover_text(tr!(
            "Basses franches et distinctes : grave renforcé et resserré, bas-médium éclairci, et plus \
             de basses quand le volume est bas. Réglage mémorisé pour cette sortie.",
            "Tight, distinct bass: stronger and firmer low end, cleaner low mids, and more bass when \
             the volume is low. Saved for this output."
        ));
        let mut pct = (bp.amount * 100.0).round();
        let resp = ui.add(egui::Slider::new(&mut pct, 0.0..=100.0).step_by(5.0).show_value(false));
        if resp.double_clicked() {
            pct = 0.0;
        }
        bp.amount = pct / 100.0;
        let text = if pct < 0.5 { tr!("Non", "Off").to_string() } else { format!("{pct:.0} %") };
        ui.label(RichText::new(text).color(MUTED));
    });
    if speakers {
        ui.checkbox(&mut bp.subwoofer, tr!("Caisson de basses sur cette sortie", "Subwoofer on this output"))
            .on_hover_text(tr!(
                "Sans caisson, SpatialHub fait entendre les basses trop graves pour de petites enceintes \
                 en ajoutant leurs harmoniques (l'oreille reconstitue la note).",
                "Without a subwoofer, SpatialHub makes bass too deep for small speakers audible by \
                 adding its harmonics (the ear fills in the note)."
            ));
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
    section_title(ui, tr!("Sortie", "Output"));
    let auto_name = match &status.output {
        Some(o) if cfg.output_device.is_none() => {
            tr!(format!("Automatique ({})", o.name), format!("Automatic ({})", o.name))
        }
        _ => tr!("Automatique", "Automatic").into(),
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
        let detected =
            if out.form_factor.is_headphones() { tr!("casque", "headphones") } else { tr!("enceintes", "speakers") };
        // En anglais « Auto (headphones) » ne tient pas : le type détecté passe dans l'infobulle.
        let auto_label = tr!(format!("Auto ({detected})"), "Auto".to_string());
        let labels = [auto_label.as_str(), OutputKind::Casque.label(), OutputKind::Enceintes.label()];
        let mode = cfg.output_mode_for(&out.id);
        let sel = modes.iter().position(|m| *m == mode);
        if let Some(i) = segmented(
            ui,
            &labels,
            sel,
            &tr!(format!("Détecté par Windows : {detected}"), format!("Detected by Windows: {detected}")),
        ) {
            cfg.set_output_mode(&out.id, modes[i]);
        }
        let hint = if mode == OutputMode::Auto && out.form_factor.is_headphones() {
            tr!(
                "Windows annonce une prise casque. Si tu y as branché des enceintes, choisis « Enceintes ».",
                "Windows reports a headphone jack. If speakers are plugged into it, choose \"Speakers\"."
            )
        } else {
            tr!("Choix mémorisé pour cette sortie.", "Saved for this output.")
        };
        ui.label(RichText::new(hint).small().color(MUTED));
        let hk = status_hotkey(status);
        if !hk.is_empty() {
            let ok = hk == cfg.hotkey;
            let text = if ok { tr!(format!("Bascule rapide : {hk}"), format!("Quick switch: {hk}")) } else { hk };
            ui.label(RichText::new(text).small().color(if ok { MUTED } else { WARN }));
        }
    }
    if status.output_kind == OutputKind::Enceintes && status.passthrough {
        ui.label(
            RichText::new(tr!(
                "Système multicanal détecté : canaux envoyés directement.",
                "Multichannel system detected: channels sent directly."
            ))
            .small()
            .color(MUTED),
        );
    }
    ui.checkbox(
        &mut cfg.auto_level,
        tr!(
            "Niveau automatique (évite saturation et sauts de volume)",
            "Automatic level (avoids clipping and volume jumps)"
        ),
    );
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
    ui.label(RichText::new(tr!("Applis en direct", "Direct apps")).strong());
    ui.label(
        RichText::new(tr!(
            "Elles sortent directement sur ta sortie, sans effet ni égaliseur : idéal pour la musique pendant un jeu.",
            "They play straight to your output, without effect or equalizer: ideal for music during a game."
        ))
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
            let hint = if active {
                tr!("Redirigée en ce moment. Clic : retirer", "Redirected right now. Click: remove")
            } else {
                tr!("Pas lancée. Clic : retirer", "Not running. Click: remove")
            };
            if ui.small_button(text).on_hover_text(hint).clicked() {
                remove = Some(i);
            }
        }
        let listed = |exe: &str| cfg.direct_apps.iter().any(|x| x.eq_ignore_ascii_case(exe));
        let candidates: Vec<&String> = r.cable_apps.iter().filter(|e| !listed(e)).collect();
        let mut chosen = None;
        egui::ComboBox::from_id_salt("add_direct").selected_text(tr!("+ Ajouter", "+ Add")).width(120.0).show_ui(
            ui,
            |ui| {
                if candidates.is_empty() {
                    ui.label(
                        RichText::new(tr!(
                            "Lance ta musique : elle apparaîtra ici.",
                            "Start your music: it will show up here."
                        ))
                        .small()
                        .color(MUTED),
                    );
                }
                for exe in candidates {
                    let music = crate::audio::routing::MUSIC_APPS.contains(&exe.as_str());
                    let label = if music {
                        tr!(format!("{} (musique)", app_label(exe)), format!("{} (music)", app_label(exe)))
                    } else {
                        app_label(exe)
                    };
                    if ui.selectable_label(false, label).clicked() {
                        chosen = Some(exe.clone());
                    }
                }
            },
        );
        if let Some(exe) = chosen {
            cfg.direct_apps.push(exe);
        }
    });
    if let Some(i) = remove {
        cfg.direct_apps.remove(i);
    }
    if !cfg.direct_apps.is_empty() {
        ui.checkbox(&mut cfg.direct_only_in_game, tr!("Seulement pendant un jeu", "Only during a game")).on_hover_text(
            tr!(
                "Le reste du temps, ces applis passent par SpatialHub (effet + égaliseur). \
                 Après avoir quitté le jeu, la bascule se fait au bout de 15 s.",
                "The rest of the time, these apps go through SpatialHub (effect + equalizer). \
                 After you quit the game, they switch back after 15 s."
            ),
        );
        if cfg.direct_only_in_game {
            let text = match &r.game {
                Some(g) => tr!(
                    format!("Jeu détecté ({}) : applis en direct.", app_label(g)),
                    format!("Game detected ({}): apps played directly.", app_label(g))
                ),
                None => {
                    tr!("Pas de jeu : ces applis passent par SpatialHub.", "No game: these apps go through SpatialHub.")
                        .into()
                }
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
    for (name, v) in [(tr!("G", "L"), live.meter_l.get()), (tr!("D", "R"), live.meter_r.get())] {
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
        ui.label(
            RichText::new(tr!(
                format!("Limiteur : -{:.1} dB", -20.0 * red.log10()),
                format!("Limiter: -{:.1} dB", -20.0 * red.log10())
            ))
            .small()
            .color(WARN),
        );
    }
}
