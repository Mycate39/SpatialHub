//! Le moteur complet : N canaux en entrée → stéréo spatialisée en sortie.
//!
//! entrée ─┬─ analyse (détection du contenu)
//!         ├─ réduction stéréo « sèche » ─────────────────────────────┐
//!         └─ convolution BRIR + réverbération FDN ─ [diaphonie] ─ sonie ┴─ fondu marche/arrêt ─ limiteur

use super::analysis::{Analyzer, SharedFeatures};
use super::bass::{BassEnhancer, BassParams};
use super::convolver::{Convolver, PartitionedFilters};
use super::dynamics::{BassLimiter, Limiter, LoudnessMatcher};
use super::eq::Eq3;
use super::layout::{self, Speaker};
use super::reverb::Fdn;
use super::room::{self, FilterParams};
use super::util::AtomicF32;
use super::xtc::Xtc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

/// Paramètres modifiables en direct sans reconstruire les filtres, et mesures pour l'interface.
#[derive(Debug)]
pub struct LiveParams {
    pub enabled: AtomicBool,
    pub auto_level: AtomicBool,
    pub reverb_send: AtomicF32,
    pub rt60: AtomicF32,
    pub xtc: AtomicF32,
    pub meter_l: AtomicF32,
    pub meter_r: AtomicF32,
    pub limiter_reduction: AtomicF32,
    pub loudness_gain: AtomicF32,
    /// Égaliseur : graves, médiums, aigus, en dB.
    pub eq: [AtomicF32; 3],
    /// Basses franches (voir `bass.rs`) : effet 0..1, petites enceintes, renfort lié au volume (dB).
    pub bass_amount: AtomicF32,
    pub bass_small: AtomicBool,
    pub bass_loudness: AtomicF32,
}

impl Default for LiveParams {
    fn default() -> Self {
        Self {
            enabled: AtomicBool::new(true),
            auto_level: AtomicBool::new(true),
            reverb_send: AtomicF32::new(0.1),
            rt60: AtomicF32::new(0.4),
            xtc: AtomicF32::new(0.0),
            meter_l: AtomicF32::new(0.0),
            meter_r: AtomicF32::new(0.0),
            limiter_reduction: AtomicF32::new(1.0),
            loudness_gain: AtomicF32::new(1.0),
            eq: [AtomicF32::new(0.0), AtomicF32::new(0.0), AtomicF32::new(0.0)],
            bass_amount: AtomicF32::new(0.0),
            bass_small: AtomicBool::new(false),
            bass_loudness: AtomicF32::new(0.0),
        }
    }
}

pub fn block_size(fs: f32) -> usize {
    if fs <= 50_000.0 {
        256
    } else if fs <= 100_000.0 {
        512
    } else {
        1024
    }
}

/// Construit les filtres partitionnés (hors temps réel).
pub fn make_filters(layout: &[Speaker], fs: f32, block: usize, p: &FilterParams) -> Arc<PartitionedFilters> {
    let brirs = room::build(layout, fs, p);
    Arc::new(PartitionedFilters::new(&brirs.irs, block))
}

/// Lance un fil qui reconstruit les filtres à chaque demande (en ne gardant que la dernière).
pub fn spawn_builder(
    layout: Vec<Speaker>,
    fs: f32,
    block: usize,
) -> (Sender<FilterParams>, Receiver<Arc<PartitionedFilters>>) {
    let (req_tx, req_rx) = mpsc::channel::<FilterParams>();
    let (res_tx, res_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("spatialhub-filtres".into())
        .spawn(move || {
            while let Ok(mut p) = req_rx.recv() {
                while let Ok(newer) = req_rx.try_recv() {
                    p = newer;
                }
                let t = std::time::Instant::now();
                let f = make_filters(&layout, fs, block, &p);
                log::debug!("filtres reconstruits en {:?} ({p:?})", t.elapsed());
                if res_tx.send(f).is_err() {
                    break;
                }
            }
        })
        .expect("fil de construction des filtres");
    (req_tx, res_rx)
}

pub struct Engine {
    block: usize,
    n_in: usize,
    out_ch: usize,
    passthrough: bool,
    conv: Convolver,
    filters_rx: Option<Receiver<Arc<PartitionedFilters>>>,
    fdn: Fdn,
    xtc: Xtc,
    bass_limiter: BassLimiter,
    limiter: Limiter,
    loudness: LoudnessMatcher,
    eq: Eq3,
    bass: BassEnhancer,
    analyzer: Analyzer,
    in_bufs: Vec<Vec<f32>>,
    wet: [Vec<f32>; 2],
    dry: [Vec<f32>; 2],
    dry_hist: [Vec<f32>; 2],
    dry_delay: usize,
    down_gains: Vec<(f32, f32)>,
    reverb_mask: Vec<f32>,
    mix: f32,
    mix_step: f32,
    rev_gain: f32,
    live: Arc<LiveParams>,
}

impl Engine {
    pub fn new(
        layout: &[Speaker],
        fs: f32,
        out_ch: usize,
        passthrough: bool,
        initial: Arc<PartitionedFilters>,
        filters_rx: Option<Receiver<Arc<PartitionedFilters>>>,
        live: Arc<LiveParams>,
        features: SharedFeatures,
    ) -> Self {
        let block = initial.block;
        let n_in = layout.len();
        let max_parts = room::ir_len(fs).div_ceil(block) + 1;
        let dry_delay = room::dry_delay(fs);
        let non_lfe = layout.iter().filter(|s| **s != Speaker::Lfe).count().max(1) as f32;
        Self {
            block,
            n_in,
            out_ch,
            passthrough: passthrough && out_ch >= n_in,
            conv: Convolver::new(initial, max_parts),
            filters_rx,
            fdn: Fdn::new(fs, 18.0),
            xtc: Xtc::new(fs, 30.0),
            bass_limiter: BassLimiter::new(fs, block, -4.0),
            limiter: Limiter::new(fs, -1.0),
            loudness: LoudnessMatcher::new(fs, block),
            eq: Eq3::new(fs),
            bass: BassEnhancer::new(fs),
            analyzer: Analyzer::new(layout, fs, features),
            in_bufs: vec![vec![0.0; block]; n_in],
            wet: [vec![0.0; block], vec![0.0; block]],
            dry: [vec![0.0; block], vec![0.0; block]],
            dry_hist: [vec![0.0; dry_delay + block], vec![0.0; dry_delay + block]],
            dry_delay,
            down_gains: layout.iter().map(|s| layout::downmix_gains(*s)).collect(),
            reverb_mask: layout.iter().map(|s| if *s == Speaker::Lfe { 0.0 } else { 1.0 / non_lfe.sqrt() }).collect(),
            mix: if live.enabled.load(Ordering::Relaxed) { 1.0 } else { 0.0 },
            mix_step: 1.0 / (0.03 * fs),
            rev_gain: 0.0,
            live,
        }
    }

    pub fn block(&self) -> usize {
        self.block
    }

    pub fn out_channels(&self) -> usize {
        self.out_ch
    }

    /// Latence ajoutée par le traitement (échantillons), hors tampons.
    pub fn latency(&self) -> usize {
        self.dry_delay + self.bass_limiter.latency() + self.limiter.latency()
    }

    /// Traite un bloc : `input` = block × n_in entrelacé, `output` = block × out_ch entrelacé.
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        let b = self.block;
        let n_in = self.n_in;

        if let Some(rx) = &self.filters_rx {
            let mut latest = None;
            while let Ok(f) = rx.try_recv() {
                latest = Some(f);
            }
            if let Some(f) = latest {
                self.conv.set_filters(f);
            }
        }

        for i in 0..b {
            for c in 0..n_in {
                self.in_bufs[c][i] = input[i * n_in + c];
            }
        }
        self.analyzer.feed(&self.in_bufs, b);

        if self.passthrough {
            self.process_passthrough(input, output);
            return;
        }

        // Chemin sec, retardé pour s'aligner sur le son direct spatialisé.
        let d = self.dry_delay;
        for ear in 0..2 {
            self.dry_hist[ear].copy_within(b.., 0);
        }
        for i in 0..b {
            let (mut l, mut r) = (0.0, 0.0);
            for c in 0..n_in {
                let v = self.in_bufs[c][i];
                l += v * self.down_gains[c].0;
                r += v * self.down_gains[c].1;
            }
            self.dry_hist[0][d + i] = l;
            self.dry_hist[1][d + i] = r;
        }
        for ear in 0..2 {
            self.dry[ear].copy_from_slice(&self.dry_hist[ear][..b]);
        }

        // Chemin spatialisé.
        let [wl, wr] = &mut self.wet;
        self.conv.process(&self.in_bufs, wl, wr);

        self.fdn.set_rt60(self.live.rt60.get());
        let target_rev = self.live.reverb_send.get();
        for i in 0..b {
            self.rev_gain += (target_rev - self.rev_gain) * 0.0005;
            let mut send = 0.0;
            for c in 0..n_in {
                send += self.in_bufs[c][i] * self.reverb_mask[c];
            }
            let (rl, rr) = self.fdn.process(send);
            wl[i] += rl * self.rev_gain;
            wr[i] += rr * self.rev_gain;
        }

        let xtc = self.live.xtc.get();
        self.xtc.set_strength(xtc);
        if xtc > 0.0 {
            self.xtc.process(wl, wr);
        }

        let auto_level = self.live.auto_level.load(Ordering::Relaxed);
        self.loudness.process(&self.dry[0], &self.dry[1], wl, wr, auto_level);

        // Fondu marche/arrêt.
        let target = if self.live.enabled.load(Ordering::Relaxed) { 1.0 } else { 0.0 };
        for i in 0..b {
            if self.mix < target {
                self.mix = (self.mix + self.mix_step).min(target);
            } else if self.mix > target {
                self.mix = (self.mix - self.mix_step).max(target);
            }
            wl[i] = self.mix * wl[i] + (1.0 - self.mix) * self.dry[0][i];
            wr[i] = self.mix * wr[i] + (1.0 - self.mix) * self.dry[1][i];
        }

        let e = &self.live.eq;
        self.eq.set_targets([e[0].get(), e[1].get(), e[2].get()]);
        self.eq.process(0, wl);
        self.eq.process(1, wr);

        let live = &self.live;
        self.bass.set_params(BassParams {
            amount: live.bass_amount.get(),
            small_speakers: live.bass_small.load(Ordering::Relaxed),
            loudness_db: live.bass_loudness.get(),
        });
        self.bass.process(wl, wr);

        self.bass_limiter.process(wl, wr);
        self.limiter.process(wl, wr);

        let (mut pl, mut pr) = (0.0f32, 0.0f32);
        let oc = self.out_ch;
        for i in 0..b {
            pl = pl.max(wl[i].abs());
            pr = pr.max(wr[i].abs());
            let frame = &mut output[i * oc..(i + 1) * oc];
            frame.iter_mut().for_each(|v| *v = 0.0);
            if oc == 1 {
                frame[0] = 0.5 * (wl[i] + wr[i]);
            } else {
                frame[0] = wl[i];
                frame[1] = wr[i];
            }
        }
        self.publish_meters(pl, pr);
    }

    fn update_eq(&mut self) {
        let e = &self.live.eq;
        self.eq.set_targets([e[0].get(), e[1].get(), e[2].get()]);
    }

    fn process_passthrough(&mut self, input: &[f32], output: &mut [f32]) {
        let (n_in, oc) = (self.n_in, self.out_ch);
        self.update_eq();
        let flat = self.eq.is_flat();
        let mut peak = 0.0f32;
        for i in 0..self.block {
            for c in 0..oc {
                let mut v = if c < n_in { input[i * n_in + c] } else { 0.0 };
                if !flat && c < n_in {
                    v = self.eq.process_sample(c, v);
                }
                let v = v.clamp(-1.0, 1.0);
                peak = peak.max(v.abs());
                output[i * oc + c] = v;
            }
        }
        self.publish_meters(peak, peak);
    }

    fn publish_meters(&self, pl: f32, pr: f32) {
        let decay = |old: f32, new: f32| if new > old { new } else { old * 0.93 };
        self.live.meter_l.set(decay(self.live.meter_l.get(), pl));
        self.live.meter_r.set(decay(self.live.meter_r.get(), pr));
        self.live.limiter_reduction.set(self.limiter.last_reduction);
        self.live.loudness_gain.set(self.loudness.gain());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn engine_runs_71_and_stays_finite() {
        let fs = 48000.0;
        let layout = layout::layout_from_mask(8, 0x63F);
        let block = block_size(fs);
        let f = make_filters(&layout, fs, block, &FilterParams::default());
        let live = Arc::new(LiveParams::default());
        let mut e = Engine::new(&layout, fs, 2, false, f, None, live.clone(), Arc::new(Mutex::new(Default::default())));
        let mut input = vec![0.0; block * 8];
        let mut out = vec![0.0; block * 2];
        let mut energy = 0.0;
        for n in 0..100 {
            for i in 0..block {
                for c in 0..8 {
                    input[i * 8 + c] = (((n * block + i) * (c + 3)) as f32 * 0.013).sin() * 0.3;
                }
            }
            e.process(&input, &mut out);
            assert!(out.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
            energy += out.iter().map(|v| v * v).sum::<f32>();
        }
        assert!(energy > 1.0);
    }

    /// Grosse caisse (60 Hz) + témoin aigu continu (8 kHz) avec l'égaliseur poussé : de combien
    /// les aigus baissent-ils à chaque coup de basse ?
    #[test]
    #[ignore]
    fn diag_pumping() {
        let fs = 48000.0;
        let layout = layout::layout_from_mask(2, 0x3);
        let block = block_size(fs);
        let cases = [
            ([0.0, 0.0, 0.0], 0.0, false),
            ([6.0, 0.0, 0.0], 0.0, false),
            ([12.0, 8.0, 4.0], 0.0, false),
            ([0.0, 0.0, 0.0], 1.0, false),
            ([0.0, 0.0, 0.0], 1.0, true),
            ([12.0, 8.0, 4.0], 1.0, true),
        ];
        for (eq, bass, small) in cases {
            let f = make_filters(&layout, fs, block, &FilterParams::default());
            let live = Arc::new(LiveParams::default());
            for (slot, g) in live.eq.iter().zip(eq) {
                slot.set(g);
            }
            live.bass_amount.set(bass);
            live.bass_small.store(small, Ordering::Relaxed);
            let mut e = Engine::new(&layout, fs, 2, false, f, None, live, Arc::new(Mutex::new(Default::default())));
            let total = (fs as usize) * 6;
            let mut input = vec![0.0; block * 2];
            let mut out = vec![0.0; block * 2];
            let mut left = Vec::with_capacity(total);
            let mut n = 0usize;
            while n < total {
                for i in 0..block {
                    let t = (n + i) as f32 / fs;
                    let tk = t % 0.5;
                    let kick = 0.7 * (-tk / 0.12).exp() * (std::f32::consts::TAU * 60.0 * tk).sin();
                    let hat = 0.05 * (std::f32::consts::TAU * 8000.0 * t).sin();
                    input[i * 2] = kick + hat;
                    input[i * 2 + 1] = kick + hat;
                }
                e.process(&input, &mut out);
                left.extend(out.chunks(2).map(|fr| fr[0]));
                n += block;
            }
            // Amplitude du 8 kHz par fenêtres de 5 ms (Goertzel), sur les 3 dernières secondes.
            let win = (0.005 * fs) as usize;
            let k = 2.0 * (std::f32::consts::TAU * 8000.0 / fs).cos();
            let amps: Vec<f32> = left[total / 2..]
                .chunks(win)
                .filter(|c| c.len() == win)
                .map(|c| {
                    let (mut s1, mut s2) = (0.0f32, 0.0f32);
                    // Fenêtre de Hann : sans elle, la grosse caisse « fuit » jusqu'à 8 kHz et fausse la mesure.
                    for (j, &x) in c.iter().enumerate() {
                        let w = 0.5 - 0.5 * (std::f32::consts::TAU * j as f32 / win as f32).cos();
                        let x = x * w;
                        let s0 = x + k * s1 - s2;
                        s2 = s1;
                        s1 = s0;
                    }
                    (s1 * s1 + s2 * s2 - k * s1 * s2).sqrt()
                })
                .collect();
            let max = amps.iter().cloned().fold(0.0, f32::max);
            let min = amps.iter().cloned().fold(f32::MAX, f32::min);
            let peak = left.iter().fold(0.0f32, |a, b| a.max(b.abs()));
            println!(
                "EQ {eq:?} basses {:.0} % {} : aigus de {:.1} dB pendant les coups de basse, crête {:.2} (min {:.4} max {:.4})",
                bass * 100.0,
                if small { "(petites enceintes)" } else { "" },
                20.0 * (min / max).log10(),
                peak,
                min / win as f32,
                max / win as f32
            );
        }
    }

    /// Ligne de basse seule (notes pincées, deux notes qui se chevauchent) : niveau des vraies
    /// basses (40-120 Hz) et de ce qui est fabriqué au-dessus de 450 Hz (grésillement).
    #[test]
    #[ignore]
    fn diag_bass_quality() {
        use std::f32::consts::TAU;
        let fs = 48000.0;
        let layout = layout::layout_from_mask(2, 0x3);
        let block = block_size(fs);
        let total = fs as usize * 6;
        let notes = [55.0f32, 82.4, 61.7, 73.4];
        let bassline = |n: usize| -> f32 {
            let t = n as f32 / fs;
            let mut v = 0.0;
            for k in 0..2 {
                let start = (t / 0.4).floor() - k as f32;
                if start < 0.0 {
                    continue;
                }
                let tt = t - start * 0.4;
                let f = notes[start as usize % 4];
                let env = (-tt / 0.35).exp() * (1.0 - (-tt / 0.004).exp());
                v += 0.45 * env * ((TAU * f * tt).sin() + 0.3 * (TAU * 2.0 * f * tt).sin());
            }
            v
        };
        let band = |sig: &[f32], lo: f32, hi: f32| -> f32 {
            let mut x = sig.to_vec();
            let mut f1 = crate::dsp::util::Biquad::highpass(fs, lo, 0.707);
            let mut f2 = crate::dsp::util::Biquad::highpass(fs, lo, 0.707);
            let mut f3 = crate::dsp::util::Biquad::lowpass(fs, hi, 0.707);
            let mut f4 = crate::dsp::util::Biquad::lowpass(fs, hi, 0.707);
            for v in x.iter_mut() {
                *v = f4.process(f3.process(f2.process(f1.process(*v))));
            }
            let x = &x[x.len() / 3..];
            10.0 * (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).max(1e-20).log10()
        };
        let input: Vec<f32> = (0..total).map(bassline).collect();
        println!(
            "entrée : basses {:.1} dB, au-dessus de 450 Hz {:.1} dB",
            band(&input, 40.0, 120.0),
            band(&input, 450.0, 8000.0)
        );
        for (amount, small) in [(0.0, false), (0.5, false), (1.0, false), (0.5, true), (1.0, true)] {
            let f = make_filters(&layout, fs, block, &FilterParams::default());
            let live = Arc::new(LiveParams::default());
            live.bass_amount.set(amount);
            live.bass_small.store(small, Ordering::Relaxed);
            let mut e = Engine::new(&layout, fs, 2, false, f, None, live, Arc::new(Mutex::new(Default::default())));
            let mut inb = vec![0.0; block * 2];
            let mut out = vec![0.0; block * 2];
            let mut left = Vec::with_capacity(total);
            let mut n = 0;
            while n + block <= total {
                for i in 0..block {
                    inb[i * 2] = input[n + i];
                    inb[i * 2 + 1] = input[n + i];
                }
                e.process(&inb, &mut out);
                left.extend(out.chunks(2).map(|fr| fr[0]));
                n += block;
            }
            println!(
                "basses {:>3.0} % {:<20}: 40-120 Hz {:.1} dB, 120-450 Hz {:.1} dB, au-dessus de 450 Hz {:.1} dB",
                amount * 100.0,
                if small { "petites enceintes" } else { "" },
                band(&left, 40.0, 120.0),
                band(&left, 120.0, 450.0),
                band(&left, 450.0, 8000.0)
            );
        }
    }
}
