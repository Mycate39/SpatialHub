//! Convolution multicanal → stéréo, partitionnée uniformément dans le domaine fréquentiel
//! (UPOLS, overlap-save). Les filtres peuvent être remplacés à chaud avec un fondu enchaîné
//! sur un bloc, sans clic : la ligne à retard fréquentielle ne dépend pas du filtre.

use realfft::num_complex::Complex;
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex};
use std::sync::Arc;

/// Filtres découpés en partitions et passés dans le domaine fréquentiel.
pub struct PartitionedFilters {
    pub block: usize,
    pub n_inputs: usize,
    pub n_parts: usize,
    /// Index : ((entrée * 2 + oreille) * n_parts + partition), chaque spectre a block+1 points.
    spectra: Vec<Vec<Complex<f32>>>,
}

impl PartitionedFilters {
    pub fn new(irs: &[[Vec<f32>; 2]], block: usize) -> Self {
        let max_len = irs.iter().flat_map(|e| e.iter()).map(|v| v.len()).max().unwrap_or(1);
        let n_parts = max_len.div_ceil(block).max(1);
        let mut planner = RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(2 * block);
        let scale = 1.0 / (2 * block) as f32;
        let mut spectra = Vec::with_capacity(irs.len() * 2 * n_parts);
        let mut tmp = vec![0.0; 2 * block];
        for ears in irs {
            for ir in ears.iter() {
                for p in 0..n_parts {
                    tmp.iter_mut().for_each(|v| *v = 0.0);
                    let start = p * block;
                    if start < ir.len() {
                        let end = (start + block).min(ir.len());
                        for (d, s) in tmp.iter_mut().zip(ir[start..end].iter()) {
                            *d = s * scale;
                        }
                    }
                    let mut out = fft.make_output_vec();
                    fft.process(&mut tmp, &mut out).expect("fft");
                    spectra.push(out);
                }
            }
        }
        Self { block, n_inputs: irs.len(), n_parts, spectra }
    }

    #[inline]
    fn get(&self, input: usize, ear: usize, part: usize) -> &[Complex<f32>] {
        &self.spectra[(input * 2 + ear) * self.n_parts + part]
    }
}

pub struct Convolver {
    block: usize,
    n_inputs: usize,
    max_parts: usize,
    fwd: Arc<dyn RealToComplex<f32>>,
    inv: Arc<dyn ComplexToReal<f32>>,
    /// Ligne à retard fréquentielle : [entrée][partition] (anneau).
    fdl: Vec<Vec<Vec<Complex<f32>>>>,
    fdl_pos: usize,
    /// Fenêtre glissante de 2 blocs par entrée.
    in_win: Vec<Vec<f32>>,
    time_tmp: Vec<f32>,
    acc: [Vec<Complex<f32>>; 2],
    out_tmp: [Vec<f32>; 2],
    filters: Arc<PartitionedFilters>,
    pending: Option<Arc<PartitionedFilters>>,
    fft_scratch: Vec<Complex<f32>>,
}

impl Convolver {
    pub fn new(filters: Arc<PartitionedFilters>, max_parts: usize) -> Self {
        let block = filters.block;
        let n_inputs = filters.n_inputs;
        let max_parts = max_parts.max(filters.n_parts);
        let mut planner = RealFftPlanner::<f32>::new();
        let fwd = planner.plan_fft_forward(2 * block);
        let inv = planner.plan_fft_inverse(2 * block);
        let bins = block + 1;
        let scratch_len = fwd.get_scratch_len().max(inv.get_scratch_len());
        Self {
            block,
            n_inputs,
            max_parts,
            fwd,
            inv,
            fdl: vec![vec![vec![Complex::default(); bins]; max_parts]; n_inputs],
            fdl_pos: 0,
            in_win: vec![vec![0.0; 2 * block]; n_inputs],
            time_tmp: vec![0.0; 2 * block],
            acc: [vec![Complex::default(); bins], vec![Complex::default(); bins]],
            out_tmp: [vec![0.0; 2 * block], vec![0.0; 2 * block]],
            filters,
            pending: None,
            fft_scratch: vec![Complex::default(); scratch_len],
        }
    }

    /// Programme un nouveau jeu de filtres (appliqué au prochain bloc, en fondu).
    /// Ignoré si sa forme ne correspond pas.
    pub fn set_filters(&mut self, f: Arc<PartitionedFilters>) -> bool {
        if f.block != self.block || f.n_inputs != self.n_inputs || f.n_parts > self.max_parts {
            return false;
        }
        self.pending = Some(f);
        true
    }

    fn accumulate(&mut self, f: &PartitionedFilters, out: &mut [Vec<f32>; 2]) {
        for ear in 0..2 {
            let acc = &mut self.acc[ear];
            acc.iter_mut().for_each(|c| *c = Complex::default());
            for input in 0..self.n_inputs {
                for p in 0..f.n_parts {
                    let slot = (self.fdl_pos + self.max_parts - p) % self.max_parts;
                    let x = &self.fdl[input][slot];
                    let h = f.get(input, ear, p);
                    for ((a, xv), hv) in acc.iter_mut().zip(x.iter()).zip(h.iter()) {
                        *a += xv * hv;
                    }
                }
            }
            acc[0].im = 0.0;
            let last = acc.len() - 1;
            acc[last].im = 0.0;
            self.inv.process_with_scratch(acc, &mut out[ear], &mut self.fft_scratch).expect("ifft");
        }
    }

    /// `inputs[c]` : un bloc par canal. Sortie : `block` échantillons par oreille.
    pub fn process(&mut self, inputs: &[Vec<f32>], out_l: &mut [f32], out_r: &mut [f32]) {
        let b = self.block;
        self.fdl_pos = (self.fdl_pos + 1) % self.max_parts;
        for (c, input) in inputs.iter().enumerate().take(self.n_inputs) {
            let win = &mut self.in_win[c];
            win.copy_within(b.., 0);
            win[b..].copy_from_slice(&input[..b]);
            self.time_tmp.copy_from_slice(win);
            self.fwd
                .process_with_scratch(&mut self.time_tmp, &mut self.fdl[c][self.fdl_pos], &mut self.fft_scratch)
                .expect("fft");
        }

        let mut out = std::mem::take(&mut self.out_tmp);
        let current = self.filters.clone();
        self.accumulate(&current, &mut out);
        out_l.copy_from_slice(&out[0][b..]);
        out_r.copy_from_slice(&out[1][b..]);

        if let Some(next) = self.pending.take() {
            self.accumulate(&next, &mut out);
            for i in 0..b {
                let t = (i as f32 + 0.5) / b as f32;
                out_l[i] = out_l[i] * (1.0 - t) + out[0][b + i] * t;
                out_r[i] = out_r[i] * (1.0 - t) + out[1][b + i] * t;
            }
            self.filters = next;
        }
        self.out_tmp = out;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_direct_convolution() {
        let block = 8;
        let ir_l: Vec<f32> = (0..20).map(|i| ((i * 7 % 5) as f32 - 2.0) * 0.1).collect();
        let ir_r: Vec<f32> = (0..20).map(|i| if i == 3 { 1.0 } else { 0.0 }).collect();
        let filters = Arc::new(PartitionedFilters::new(&[[ir_l.clone(), ir_r.clone()]], block));
        let mut conv = Convolver::new(filters, 4);
        let input: Vec<f32> = (0..64).map(|i| ((i * 13 % 11) as f32 - 5.0) * 0.1).collect();
        let mut got_l = vec![];
        let mut got_r = vec![];
        for chunk in input.chunks(block) {
            let mut l = vec![0.0; block];
            let mut r = vec![0.0; block];
            conv.process(&[chunk.to_vec()], &mut l, &mut r);
            got_l.extend(l);
            got_r.extend(r);
        }
        for n in 0..input.len() {
            let mut el = 0.0;
            for k in 0..ir_l.len() {
                if n >= k {
                    el += ir_l[k] * input[n - k];
                }
            }
            assert!((got_l[n] - el).abs() < 1e-4, "n={n} {} vs {}", got_l[n], el);
            let er = if n >= 3 { input[n - 3] } else { 0.0 };
            assert!((got_r[n] - er).abs() < 1e-4);
        }
    }
}
