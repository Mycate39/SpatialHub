//! Icône dessinée par le code : un auditeur au centre et des ondes de part et d'autre.

fn smooth(edge0: f32, edge1: f32, x: f32) -> f32 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Pixels RGBA (non prémultipliés) d'une icône carrée.
pub fn rgba(size: u32, enabled: bool) -> Vec<u8> {
    let s = size as f32;
    let bg = if enabled { [43u8, 179, 163] } else { [110u8, 116, 125] };
    let aa = 1.0 / s * 1.5;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let u = (x as f32 + 0.5) / s - 0.5;
            let v = (y as f32 + 0.5) / s - 0.5;
            let r = (u * u + v * v).sqrt();
            let disc = 1.0 - smooth(0.47 - aa, 0.47 + aa, r);
            // Motif blanc : point central + deux anneaux limités aux côtés gauche/droit.
            let dot = 1.0 - smooth(0.085 - aa, 0.085 + aa, r);
            let side = smooth(0.45, 0.65, (u.abs() / r.max(1e-6)).min(1.0));
            let ring = |radius: f32| (1.0 - smooth(0.035 - aa, 0.035 + aa, (r - radius).abs())) * side;
            let white = dot.max(ring(0.2)).max(ring(0.32));
            let a = disc;
            let mix = |c: u8| (c as f32 * (1.0 - white) + 255.0 * white).round() as u8;
            out.extend_from_slice(&[mix(bg[0]), mix(bg[1]), mix(bg[2]), (a * 255.0).round() as u8]);
        }
    }
    out
}
