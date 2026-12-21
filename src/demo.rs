//! Démo hors ligne : génère un fichier WAV où un bruit fait le tour des 7 haut-parleurs
//! virtuels, d'abord avec l'effet, puis sans (pour comparer). À écouter au casque.

use crate::config::{Preset, Sliders};
use crate::dsp::engine::{self, Engine, LiveParams};
use crate::dsp::layout::{self, Speaker};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

const ORDER: [Speaker; 7] = [
    Speaker::FrontLeft,
    Speaker::FrontCenter,
    Speaker::FrontRight,
    Speaker::SideRight,
    Speaker::BackRight,
    Speaker::BackLeft,
    Speaker::SideLeft,
];

/// Bruit rose (filtre de Paul Kellet) avec un générateur pseudo-aléatoire simple.
struct Pink {
    seed: u32,
    b: [f32; 7],
}

impl Pink {
    fn next(&mut self) -> f32 {
        self.seed = self.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let w = (self.seed >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0;
        let b = &mut self.b;
        b[0] = 0.99886 * b[0] + w * 0.0555179;
        b[1] = 0.99332 * b[1] + w * 0.0750759;
        b[2] = 0.96900 * b[2] + w * 0.153_852;
        b[3] = 0.86650 * b[3] + w * 0.3104856;
        b[4] = 0.55000 * b[4] + w * 0.5329522;
        b[5] = -0.7616 * b[5] - w * 0.0168980;
        let out = b[0] + b[1] + b[2] + b[3] + b[4] + b[5] + b[6] + w * 0.5362;
        b[6] = w * 0.115926;
        out * 0.11
    }
}

pub fn render(path: &Path, speakers: bool) -> std::io::Result<()> {
    let fs = 48000.0;
    let layout = layout::layout_from_mask(8, 0x63F);
    let block = engine::block_size(fs);
    let sliders = Sliders::defaults(Preset::Film);
    let filters = engine::make_filters(&layout, fs, block, &sliders.filter_params(speakers));
    let live = Arc::new(LiveParams::default());
    live.reverb_send.set(sliders.reverb_send(speakers));
    live.rt60.set(sliders.rt60());
    live.xtc.set(sliders.xtc(speakers));
    let mut eng =
        Engine::new(&layout, fs, 2, false, filters, None, live.clone(), Arc::new(Mutex::new(Default::default())));

    let seg = (1.2 * fs) as usize;
    let pass_len = seg * ORDER.len();
    let gap = fs as usize;
    let total = (2 * pass_len + gap).div_ceil(block) * block;
    let mut pink = Pink { seed: 12345, b: [0.0; 7] };
    let mut out = Vec::with_capacity(total * 2);
    let mut input = vec![0.0f32; block * 8];
    let mut output = vec![0.0f32; block * 2];
    let mut n = 0usize;
    while n < total {
        let second_pass = n >= pass_len + gap;
        live.enabled.store(!second_pass, Ordering::Relaxed);
        for i in 0..block {
            input[i * 8..(i + 1) * 8].iter_mut().for_each(|v| *v = 0.0);
            let t = n + i;
            let local = if second_pass { t - pass_len - gap } else { t };
            if t < pass_len || (second_pass && local < pass_len) {
                let which = local / seg;
                let within = local % seg;
                // Trois salves de 0,3 s par haut-parleur.
                let burst = within % (seg / 3);
                let on = burst < (0.3 * fs) as usize;
                let env = if on {
                    (burst as f32 / 240.0).min(1.0) * ((0.3 * fs - burst as f32) / 240.0).min(1.0)
                } else {
                    0.0
                };
                let ch = layout.iter().position(|s| *s == ORDER[which]).unwrap();
                input[i * 8 + ch] = pink.next() * env;
            }
        }
        eng.process(&input, &mut output);
        out.extend_from_slice(&output);
        n += block;
    }
    write_wav(path, &out, fs as u32, 2)
}

fn write_wav(path: &Path, samples: &[f32], rate: u32, channels: u16) -> std::io::Result<()> {
    let mut f = std::io::BufWriter::new(std::fs::File::create(path)?);
    let data_len = (samples.len() * 2) as u32;
    f.write_all(b"RIFF")?;
    f.write_all(&(36 + data_len).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&channels.to_le_bytes())?;
    f.write_all(&rate.to_le_bytes())?;
    f.write_all(&(rate * channels as u32 * 2).to_le_bytes())?;
    f.write_all(&(channels * 2).to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_len.to_le_bytes())?;
    for s in samples {
        f.write_all(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())?;
    }
    f.flush()
}
