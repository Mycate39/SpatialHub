//! Mesures légères faites dans le fil audio pour la détection automatique du contenu.
//! Toutes les 20 ms on enregistre quelques énergies ; le fil de contrôle lit l'historique.

use super::layout::{Role, Speaker, role};
use super::util::Biquad;
use std::sync::{Arc, Mutex};

pub const FRAME_SECONDS: f32 = 0.02;
pub const HISTORY: usize = 100;

#[derive(Clone, Copy, Default, Debug)]
pub struct FrameFeat {
    pub total: f32,
    pub center: f32,
    pub surround: f32,
    /// Énergie du canal « dialogue » (centre, ou milieu stéréo) dans la bande de la voix.
    pub speech: f32,
    /// Énergie du canal « dialogue » complet.
    pub dialog: f32,
    pub mid: f32,
    pub side: f32,
}

#[derive(Clone, Debug, Default)]
pub struct FeatureHistory {
    /// Du plus ancien au plus récent.
    pub frames: Vec<FrameFeat>,
    pub has_center: bool,
    pub has_surround: bool,
    /// Incrémenté à chaque publication.
    pub serial: u64,
}

pub type SharedFeatures = Arc<Mutex<FeatureHistory>>;

pub struct Analyzer {
    roles: Vec<Role>,
    has_center: bool,
    has_surround: bool,
    hp: Biquad,
    lp: Biquad,
    frame_len: usize,
    n: usize,
    cur: FrameFeat,
    ring: Vec<FrameFeat>,
    head: usize,
    since_publish: usize,
    serial: u64,
    shared: SharedFeatures,
}

impl Analyzer {
    pub fn new(layout: &[Speaker], fs: f32, shared: SharedFeatures) -> Self {
        let roles: Vec<Role> = layout.iter().map(|s| role(*s)).collect();
        Self {
            has_center: roles.contains(&Role::Center),
            has_surround: roles.contains(&Role::Surround),
            roles,
            hp: Biquad::highpass(fs, 300.0, 0.707),
            lp: Biquad::lowpass(fs, 3400.0, 0.707),
            frame_len: (FRAME_SECONDS * fs) as usize,
            n: 0,
            cur: FrameFeat::default(),
            ring: vec![FrameFeat::default(); HISTORY],
            head: 0,
            since_publish: 0,
            serial: 0,
            shared,
        }
    }

    pub fn feed(&mut self, inputs: &[Vec<f32>], frames: usize) {
        for i in 0..frames {
            let (mut l, mut r, mut c, mut total, mut sur) = (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for (ch, role) in self.roles.iter().enumerate() {
                let v = inputs[ch][i];
                total += v * v;
                match role {
                    Role::FrontL => l += v,
                    Role::FrontR => r += v,
                    Role::Center => c += v,
                    Role::Surround => sur += v * v,
                    Role::Lfe => {}
                }
            }
            let mid = 0.5 * (l + r);
            let side = 0.5 * (l - r);
            let dialog = if self.has_center { c } else { mid };
            let sp = self.lp.process(self.hp.process(dialog));
            let f = &mut self.cur;
            f.total += total;
            f.center += c * c;
            f.surround += sur;
            f.mid += mid * mid;
            f.side += side * side;
            f.dialog += dialog * dialog;
            f.speech += sp * sp;
            self.n += 1;
            if self.n >= self.frame_len {
                self.push_frame();
            }
        }
    }

    fn push_frame(&mut self) {
        let inv = 1.0 / self.n.max(1) as f32;
        let mut f = self.cur;
        for v in [&mut f.total, &mut f.center, &mut f.surround, &mut f.speech, &mut f.dialog, &mut f.mid, &mut f.side] {
            *v *= inv;
        }
        self.ring[self.head] = f;
        self.head = (self.head + 1) % HISTORY;
        self.cur = FrameFeat::default();
        self.n = 0;
        self.since_publish += 1;
        if self.since_publish >= 10
            && let Ok(mut s) = self.shared.try_lock()
        {
            s.frames.clear();
            s.frames.extend_from_slice(&self.ring[self.head..]);
            s.frames.extend_from_slice(&self.ring[..self.head]);
            s.has_center = self.has_center;
            s.has_surround = self.has_surround;
            self.serial += 1;
            s.serial = self.serial;
            self.since_publish = 0;
        }
    }
}
