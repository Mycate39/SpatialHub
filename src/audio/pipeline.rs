//! Chaîne côté lecture : file de capture → rééchantillonneur (dérive d'horloge) →
//! moteur DSP par blocs → petite file de sortie → tampon WASAPI.

use crate::dsp::engine::Engine;
use crate::dsp::resampler::Resampler;
use crate::dsp::util::AtomicF32;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

#[derive(Debug, Default)]
pub struct PipelineStats {
    /// Remplissage moyen de la file d'entrée (ms).
    pub fill_ms: AtomicF32,
    /// Correction de dérive en parties par million.
    pub drift_ppm: AtomicF32,
    /// Charge CPU du fil audio (0..1).
    pub cpu: AtomicF32,
    pub underruns: AtomicU64,
}

pub struct Pipeline {
    cons: rtrb::Consumer<f32>,
    in_ch: usize,
    out_ch: usize,
    in_rate: f64,
    out_rate: f64,
    resampler: Resampler,
    base_ratio: f64,
    ratio: f64,
    engine: Engine,
    block_in: Vec<f32>,
    block_out: Vec<f32>,
    fifo: Vec<f32>,
    fifo_pos: usize,
    target_fill: f64,
    fill_ema: f64,
    priming: bool,
    stats: Arc<PipelineStats>,
}

impl Pipeline {
    pub fn new(
        cons: rtrb::Consumer<f32>,
        in_ch: usize,
        in_rate: u32,
        out_rate: u32,
        engine: Engine,
        stats: Arc<PipelineStats>,
    ) -> Self {
        let block = engine.block();
        let out_ch = engine.out_channels();
        let base_ratio = in_rate as f64 / out_rate as f64;
        let target_fill = 0.012 * in_rate as f64 + block as f64 * base_ratio;
        Self {
            cons,
            in_ch,
            out_ch,
            in_rate: in_rate as f64,
            out_rate: out_rate as f64,
            resampler: Resampler::new(in_ch, base_ratio),
            base_ratio,
            ratio: base_ratio,
            engine,
            block_in: vec![0.0; block * in_ch],
            block_out: vec![0.0; block * out_ch],
            fifo: Vec::with_capacity(block * out_ch * 8),
            fifo_pos: 0,
            target_fill,
            fill_ema: target_fill,
            priming: true,
            stats,
        }
    }

    pub fn out_channels(&self) -> usize {
        self.out_ch
    }

    /// Latence estimée de la chaîne (ms), hors tampons WASAPI.
    pub fn latency_ms(&self) -> f32 {
        let fill = self.target_fill / self.in_rate;
        let dsp = (self.engine.block() + self.engine.latency()) as f64 / self.out_rate;
        ((fill + dsp) * 1000.0) as f32
    }

    fn pull_input(&mut self) {
        let avail = self.cons.slots();
        let n = avail - avail % self.in_ch;
        if n == 0 {
            return;
        }
        if let Ok(chunk) = self.cons.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            self.resampler.push(a);
            self.resampler.push(b);
            chunk.commit_all();
        }
    }

    fn produce_block(&mut self) {
        let block = self.engine.block();
        self.pull_input();
        let fill = self.resampler.available();

        // Trop de retard accumulé (ex. après un blocage) : on se recale.
        if fill > self.target_fill + 0.15 * self.in_rate {
            self.resampler.skip((fill - self.target_fill) as usize);
            self.fill_ema = self.target_fill;
        }
        let fill = self.resampler.available();
        if self.priming && fill >= self.target_fill {
            self.priming = false;
            self.fill_ema = fill;
        }

        if !self.priming && self.resampler.can_produce(block, self.ratio) {
            // Régulation proportionnelle du rapport sur le remplissage moyen.
            self.fill_ema += 0.01 * (fill - self.fill_ema);
            let err = (self.fill_ema - self.target_fill) / (0.01 * self.in_rate);
            let corr = (err * 0.001).clamp(-0.005, 0.005);
            self.ratio = self.base_ratio * (1.0 + corr);
            self.resampler.produce(&mut self.block_in, block, self.ratio);
            self.stats.drift_ppm.set((corr * 1e6) as f32);
        } else {
            if !self.priming {
                self.priming = true;
                self.stats.underruns.fetch_add(1, Ordering::Relaxed);
            }
            self.block_in.iter_mut().for_each(|v| *v = 0.0);
        }
        self.stats.fill_ms.set((fill / self.in_rate * 1000.0) as f32);
        self.engine.process(&self.block_in, &mut self.block_out);
        self.fifo.extend_from_slice(&self.block_out);
    }

    /// Remplit `out` (`frames` trames entrelacées de `out_ch` canaux).
    pub fn render(&mut self, out: &mut [f32], frames: usize) {
        let t0 = Instant::now();
        let need = frames * self.out_ch;
        while self.fifo.len() - self.fifo_pos < need {
            self.produce_block();
        }
        out[..need].copy_from_slice(&self.fifo[self.fifo_pos..self.fifo_pos + need]);
        self.fifo_pos += need;
        if self.fifo_pos * 2 > self.fifo.len() {
            self.fifo.drain(..self.fifo_pos);
            self.fifo_pos = 0;
        }
        let budget = frames as f64 / self.out_rate;
        let load = (t0.elapsed().as_secs_f64() / budget.max(1e-6)) as f32;
        let old = self.stats.cpu.get();
        self.stats.cpu.set(old + 0.05 * (load - old));
    }
}
