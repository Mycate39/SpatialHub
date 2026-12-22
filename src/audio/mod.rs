//! Service audio : un fil « superviseur » choisit les périphériques, démarre/redémarre
//! la capture et la lecture, applique les réglages et le mode automatique.

pub mod devices;
pub mod pipeline;
pub mod routing;
pub mod volume;
pub mod wasapi;

use crate::auto::{AutoController, AutoDecision};
use crate::config::{Config, OutputMode, Preset};
use crate::dsp::analysis::SharedFeatures;
use crate::dsp::engine::{self, Engine, LiveParams};
use crate::dsp::layout;
use crate::dsp::room::FilterParams;
use devices::DeviceInfo;
use pipeline::{Pipeline, PipelineStats};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub enum EngineState {
    Starting,
    Running,
    /// Aucun câble VB-Audio trouvé.
    NoCable,
    /// Aucune vraie sortie disponible.
    NoOutput,
    Error(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputKind {
    Casque,
    Enceintes,
}

impl OutputKind {
    pub fn label(self) -> &'static str {
        match self {
            OutputKind::Casque => tr!("Casque", "Headphones"),
            OutputKind::Enceintes => tr!("Enceintes", "Speakers"),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Status {
    pub state: EngineState,
    pub devices: Vec<DeviceInfo>,
    pub source: Option<DeviceInfo>,
    pub output: Option<DeviceInfo>,
    pub output_kind: OutputKind,
    pub input_desc: String,
    pub output_desc: String,
    /// Windows envoie bien son audio vers le câble.
    pub cable_is_default: bool,
    pub passthrough: bool,
    pub latency_ms: f32,
    pub cpu: f32,
    pub underruns: u64,
    pub drift_ppm: f32,
    /// Préréglage réellement appliqué.
    pub preset: Preset,
    pub auto: Option<AutoDecision>,
    /// Raccourci actif (ex. « Ctrl+Win+Alt+C ») ou message d'erreur ; vide au démarrage.
    pub hotkey: String,
    pub routing: routing::RoutingInfo,
}

impl Default for Status {
    fn default() -> Self {
        Self {
            state: EngineState::Starting,
            devices: vec![],
            source: None,
            output: None,
            output_kind: OutputKind::Casque,
            input_desc: String::new(),
            output_desc: String::new(),
            cable_is_default: false,
            passthrough: false,
            latency_ms: 0.0,
            cpu: 0.0,
            underruns: 0,
            drift_ppm: 0.0,
            preset: Preset::Film,
            auto: None,
            hotkey: String::new(),
            routing: Default::default(),
        }
    }
}

/// État partagé entre l'interface et le service audio.
pub struct Shared {
    config: Mutex<Config>,
    config_gen: AtomicU64,
    pub status: Mutex<Status>,
    pub live: Arc<LiveParams>,
    pub features: SharedFeatures,
    /// Raccourci clavier actif, ou message d'erreur (écrit par le fil du raccourci).
    pub hotkey_status: Mutex<String>,
    /// Applis en direct (écrit par le fil de routage).
    pub routing: Mutex<routing::RoutingInfo>,
    quit: AtomicBool,
}

impl Shared {
    pub fn config(&self) -> Config {
        self.config.lock().unwrap().clone()
    }

    /// Modifie la configuration ; le superviseur l'applique dans les 100 ms.
    pub fn update_config(&self, f: impl FnOnce(&mut Config)) {
        let mut c = self.config.lock().unwrap();
        let before = c.clone();
        f(&mut c);
        if *c != before {
            self.config_gen.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn config_generation(&self) -> u64 {
        self.config_gen.load(Ordering::Relaxed)
    }

    pub fn status(&self) -> Status {
        let mut st = self.status.lock().unwrap().clone();
        st.hotkey = self.hotkey_status.lock().unwrap().clone();
        st.routing = self.routing.lock().unwrap().clone();
        st
    }

    pub fn is_quitting(&self) -> bool {
        self.quit.load(Ordering::Relaxed)
    }
}

pub struct AudioService {
    pub shared: Arc<Shared>,
    handle: Option<JoinHandle<()>>,
    router: Option<JoinHandle<()>>,
}

impl AudioService {
    pub fn start(config: Config) -> Self {
        let live = Arc::new(LiveParams::default());
        live.enabled.store(config.enabled, Ordering::Relaxed);
        let shared = Arc::new(Shared {
            config: Mutex::new(config),
            config_gen: AtomicU64::new(1),
            status: Mutex::new(Status::default()),
            live,
            features: Arc::new(Mutex::new(Default::default())),
            hotkey_status: Mutex::new(String::new()),
            routing: Mutex::new(Default::default()),
            quit: AtomicBool::new(false),
        });
        let s = shared.clone();
        let handle = std::thread::Builder::new()
            .name("spatialhub-superviseur".into())
            .spawn(move || supervisor(s))
            .expect("fil superviseur");
        let r = shared.clone();
        let router = std::thread::Builder::new()
            .name("spatialhub-routage".into())
            .spawn(move || routing::run(r))
            .expect("fil de routage");
        Self { shared, handle: Some(handle), router: Some(router) }
    }

    pub fn stop(&mut self) {
        self.shared.quit.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        // Le fil de routage remet les applis sur la sortie par défaut avant de finir.
        if let Some(h) = self.router.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AudioService {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
struct StreamKey {
    source: String,
    output: String,
    passthrough: bool,
}

struct Running {
    key: StreamKey,
    stop: Arc<AtomicBool>,
    errors: wasapi::ErrorSlot,
    threads: Vec<JoinHandle<()>>,
    builder: Sender<FilterParams>,
    last_params: FilterParams,
    stats: Arc<PipelineStats>,
    latency_ms: f32,
    input_desc: String,
    output_desc: String,
    passthrough: bool,
}

impl Running {
    fn shutdown(self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads {
            let _ = t.join();
        }
    }

    fn error(&self) -> Option<String> {
        self.errors.lock().ok().and_then(|e| e.clone())
    }
}

fn start_streams(
    source: &DeviceInfo,
    output: &DeviceInfo,
    key: StreamKey,
    fp: FilterParams,
    shared: &Shared,
) -> Result<Running, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let errors: wasapi::ErrorSlot = Arc::new(Mutex::new(None));
    let (cap_thread, cfmt, prod_tx) = wasapi::spawn_capture(source.id.clone(), stop.clone(), errors.clone())
        .map_err(|e| format!("capture du câble impossible : {e}"))?;
    let layout = layout::layout_from_mask(cfmt.channels, cfmt.mask);
    let n_in = cfmt.channels;

    let want_passthrough = key.passthrough && n_in > 2;
    let (out_ch_req, out_mask) = if want_passthrough {
        (n_in, if cfmt.mask != 0 { cfmt.mask } else { layout::default_mask(n_in) })
    } else {
        (2, 0x3)
    };
    let (ren_thread, rfmt, pipe_tx) =
        match wasapi::spawn_render(output.id.clone(), out_ch_req, cfmt.rate, out_mask, stop.clone(), errors.clone()) {
            Ok(v) => v,
            Err(e) => {
                stop.store(true, Ordering::Relaxed);
                drop(prod_tx);
                let _ = cap_thread.join();
                return Err(tr!(
                    format!("ouverture de « {} » impossible : {e}", output.name),
                    format!("cannot open \"{}\": {e}", output.name)
                ));
            }
        };

    let fs_out = rfmt.rate as f32;
    let block = engine::block_size(fs_out);
    let initial = engine::make_filters(&layout, fs_out, block, &fp);
    let (builder, filters_rx) = engine::spawn_builder(layout.clone(), fs_out, block);
    let passthrough = want_passthrough && rfmt.channels >= n_in;
    let eng = Engine::new(
        &layout,
        fs_out,
        rfmt.channels,
        passthrough,
        initial,
        Some(filters_rx),
        shared.live.clone(),
        shared.features.clone(),
    );
    let stats = Arc::new(PipelineStats::default());
    let (prod, cons) = rtrb::RingBuffer::<f32>::new(n_in * cfmt.rate as usize);
    let pipeline = Pipeline::new(cons, n_in, cfmt.rate, rfmt.rate, eng, stats.clone());
    // Tampons WASAPI : ~10 ms en capture + ~10 ms en sortie.
    let latency_ms = pipeline.latency_ms() + 20.0;
    let _ = pipe_tx.send(pipeline);
    let _ = prod_tx.send(prod);

    let input_desc = format!("{} · {} kHz", layout::layout_name(&layout), cfmt.rate as f32 / 1000.0);
    let output_desc = if passthrough {
        tr!(
            format!("{} canaux directs · {} kHz", rfmt.channels, rfmt.rate as f32 / 1000.0),
            format!("{} direct channels · {} kHz", rfmt.channels, rfmt.rate as f32 / 1000.0)
        )
    } else {
        format!("{} · {} kHz", tr!("Stéréo", "Stereo"), rfmt.rate as f32 / 1000.0)
    };
    log::info!("flux démarrés : {} ({input_desc}) → {} ({output_desc})", source.name, output.name);
    Ok(Running {
        key,
        stop,
        errors,
        threads: vec![cap_thread, ren_thread],
        builder,
        last_params: fp,
        stats,
        latency_ms,
        input_desc,
        output_desc,
        passthrough,
    })
}

fn pick_source(devices: &[DeviceInfo], cfg: &Config) -> Option<DeviceInfo> {
    if let Some(id) = &cfg.source_device
        && let Some(d) = devices.iter().find(|d| &d.id == id)
    {
        return Some(d.clone());
    }
    devices.iter().find(|d| d.is_cable).cloned()
}

fn pick_output(devices: &[DeviceInfo], cfg: &Config, source_id: &str) -> Option<DeviceInfo> {
    if let Some(id) = &cfg.output_device
        && let Some(d) = devices.iter().find(|d| &d.id == id && d.id != source_id)
    {
        return Some(d.clone());
    }
    let candidates: Vec<&DeviceInfo> = devices.iter().filter(|d| !d.is_virtual && d.id != source_id).collect();
    candidates.iter().find(|d| d.form_factor.is_headphones()).or_else(|| candidates.first()).map(|d| (*d).clone())
}

fn supervisor(shared: Arc<Shared>) {
    devices::com_init();
    unsafe {
        windows::Win32::Media::timeBeginPeriod(1);
    }
    let initial_preset = shared.config().preset;
    let mut auto = AutoController::new(initial_preset);
    let mut running: Option<Running> = None;
    let mut device_list: Vec<DeviceInfo> = vec![];
    let mut default_id: Option<String> = None;
    let mut last_scan = Instant::now() - Duration::from_secs(60);
    let mut seen_gen = 0u64;
    let mut retry_at = Instant::now();
    let mut last_error: Option<String> = None;
    let mut volume_sync = volume::VolumeSync::default();

    while !shared.quit.load(Ordering::Relaxed) {
        let cfg = shared.config();
        let generation = shared.config_generation();
        if generation != seen_gen || last_scan.elapsed() > Duration::from_secs(3) {
            match devices::list_render_devices() {
                Ok(list) => device_list = list,
                Err(e) => log::warn!("énumération des périphériques : {e}"),
            }
            default_id = devices::default_render_id();
            last_scan = Instant::now();
            seen_gen = generation;
        }

        // Préréglage effectif et réglages correspondants.
        let decision = if cfg.auto_preset {
            let main_source = shared.routing.lock().unwrap().main_source.clone();
            Some(auto.tick(&cfg, &shared.features, main_source.as_deref()).clone())
        } else {
            None
        };
        let preset = decision.as_ref().map(|d| d.preset).unwrap_or(cfg.preset);
        let sliders = cfg.sliders(preset);

        let source = pick_source(&device_list, &cfg);
        let output = source.as_ref().and_then(|s| pick_output(&device_list, &cfg, &s.id));
        let kind = match &output {
            Some(o) => match cfg.output_mode_for(&o.id) {
                OutputMode::Casque => OutputKind::Casque,
                OutputMode::Enceintes => OutputKind::Enceintes,
                OutputMode::Auto if o.form_factor.is_headphones() => OutputKind::Casque,
                OutputMode::Auto => OutputKind::Enceintes,
            },
            None => OutputKind::Casque,
        };
        let speakers = kind == OutputKind::Enceintes;
        let fp = sliders.filter_params(speakers);

        let live = &shared.live;
        live.enabled.store(cfg.enabled, Ordering::Relaxed);
        live.auto_level.store(cfg.auto_level, Ordering::Relaxed);
        live.reverb_send.set(sliders.reverb_send(speakers));
        live.rt60.set(sliders.rt60());
        live.xtc.set(sliders.xtc(speakers));
        for (slot, g) in live.eq.iter().zip(cfg.eq.gains()) {
            slot.set(g);
        }
        let bass = output.as_ref().map(|o| cfg.bass_for(&o.id)).unwrap_or_default();
        live.bass_amount.set(bass.amount);
        live.bass_small.store(speakers && !bass.subwoofer, Ordering::Relaxed);
        live.bass_loudness.set(crate::dsp::bass::loudness_for_volume(bass.amount, volume_sync.output_volume()));

        let mut state = EngineState::Running;
        match (&source, &output) {
            (None, _) => {
                if let Some(r) = running.take() {
                    r.shutdown();
                }
                state = EngineState::NoCable;
            }
            (Some(_), None) => {
                if let Some(r) = running.take() {
                    r.shutdown();
                }
                state = EngineState::NoOutput;
            }
            (Some(src), Some(out)) => {
                let key = StreamKey {
                    source: src.id.clone(),
                    output: out.id.clone(),
                    passthrough: speakers && out.channels >= 6,
                };
                // Erreur de flux (périphérique débranché…) : on arrête et on réessaie plus tard.
                if let Some(err) = running.as_ref().and_then(|r| r.error()) {
                    running.take().unwrap().shutdown();
                    last_error = Some(err);
                    retry_at = Instant::now() + Duration::from_secs(2);
                    last_scan = Instant::now() - Duration::from_secs(60);
                }
                if running.as_ref().is_some_and(|r| r.key != key) {
                    running.take().unwrap().shutdown();
                }
                if running.is_none() && Instant::now() >= retry_at {
                    match start_streams(src, out, key, fp, &shared) {
                        Ok(r) => {
                            running = Some(r);
                            last_error = None;
                        }
                        Err(e) => {
                            log::warn!("{e}");
                            last_error = Some(e);
                            retry_at = Instant::now() + Duration::from_secs(3);
                        }
                    }
                }
                if let Some(r) = running.as_mut() {
                    if r.last_params != fp {
                        let _ = r.builder.send(fp);
                        r.last_params = fp;
                    }
                } else {
                    state = match &last_error {
                        Some(e) => EngineState::Error(e.clone()),
                        None => EngineState::Starting,
                    };
                }
            }
        }

        volume_sync.tick(
            source.as_ref().map(|s| s.id.as_str()),
            output.as_ref().map(|o| o.id.as_str()),
            cfg.sync_volume,
        );

        {
            let mut st = shared.status.lock().unwrap();
            st.state = state;
            st.devices = device_list.clone();
            st.cable_is_default = source.as_ref().is_some_and(|s| default_id.as_deref() == Some(s.id.as_str()));
            st.source = source;
            st.output = output;
            st.output_kind = kind;
            st.preset = preset;
            st.auto = decision;
            if let Some(r) = &running {
                st.input_desc = r.input_desc.clone();
                st.output_desc = r.output_desc.clone();
                st.passthrough = r.passthrough;
                st.latency_ms = r.latency_ms;
                st.cpu = r.stats.cpu.get();
                st.underruns = r.stats.underruns.load(Ordering::Relaxed);
                st.drift_ppm = r.stats.drift_ppm.get();
            } else {
                st.input_desc.clear();
                st.output_desc.clear();
                st.cpu = 0.0;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if let Some(r) = running.take() {
        r.shutdown();
    }
    unsafe {
        windows::Win32::Media::timeEndPeriod(1);
    }
}
