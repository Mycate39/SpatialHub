//! Disposition des canaux (masques WAVEFORMATEXTENSIBLE) et position des haut-parleurs virtuels.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speaker {
    FrontLeft,
    FrontRight,
    FrontCenter,
    Lfe,
    BackLeft,
    BackRight,
    FrontLeftCenter,
    FrontRightCenter,
    BackCenter,
    SideLeft,
    SideRight,
    TopCenter,
    TopFrontLeft,
    TopFrontCenter,
    TopFrontRight,
    TopBackLeft,
    TopBackCenter,
    TopBackRight,
    Unknown,
}

/// Bits de dwChannelMask, dans l'ordre où les canaux apparaissent dans le flux.
const MASK_ORDER: [(u32, Speaker); 18] = [
    (0x1, Speaker::FrontLeft),
    (0x2, Speaker::FrontRight),
    (0x4, Speaker::FrontCenter),
    (0x8, Speaker::Lfe),
    (0x10, Speaker::BackLeft),
    (0x20, Speaker::BackRight),
    (0x40, Speaker::FrontLeftCenter),
    (0x80, Speaker::FrontRightCenter),
    (0x100, Speaker::BackCenter),
    (0x200, Speaker::SideLeft),
    (0x400, Speaker::SideRight),
    (0x800, Speaker::TopCenter),
    (0x1000, Speaker::TopFrontLeft),
    (0x2000, Speaker::TopFrontCenter),
    (0x4000, Speaker::TopFrontRight),
    (0x8000, Speaker::TopBackLeft),
    (0x10000, Speaker::TopBackCenter),
    (0x20000, Speaker::TopBackRight),
];

pub fn default_mask(channels: usize) -> u32 {
    match channels {
        1 => 0x4,
        2 => 0x3,
        3 => 0x7,
        4 => 0x33,
        5 => 0x37,
        6 => 0x3F,
        7 => 0x13F,
        8 => 0x63F,
        _ => 0,
    }
}

/// Construit la liste des haut-parleurs à partir du masque (ou d'un masque par défaut).
pub fn layout_from_mask(channels: usize, mask: u32) -> Vec<Speaker> {
    let mask = if mask == 0 || mask.count_ones() as usize != channels { default_mask(channels) } else { mask };
    let mut out: Vec<Speaker> = MASK_ORDER.iter().filter(|(bit, _)| mask & bit != 0).map(|(_, s)| *s).collect();
    out.truncate(channels);
    while out.len() < channels {
        out.push(Speaker::Unknown);
    }
    out
}

pub fn layout_name(layout: &[Speaker]) -> String {
    let has = |s: Speaker| layout.contains(&s);
    match layout.len() {
        1 => "Mono".into(),
        2 => tr!("Stéréo", "Stereo").into(),
        6 if has(Speaker::Lfe) => "5.1".into(),
        8 if has(Speaker::Lfe) => "7.1".into(),
        n => tr!(format!("{n} canaux"), format!("{n} channels")),
    }
}

/// Rôle d'un canal pour l'analyse du contenu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    FrontL,
    FrontR,
    Center,
    Lfe,
    Surround,
}

pub fn role(s: Speaker) -> Role {
    match s {
        Speaker::FrontLeft | Speaker::FrontLeftCenter => Role::FrontL,
        Speaker::FrontRight | Speaker::FrontRightCenter => Role::FrontR,
        Speaker::FrontCenter | Speaker::TopFrontCenter | Speaker::TopCenter => Role::Center,
        Speaker::Lfe => Role::Lfe,
        _ => Role::Surround,
    }
}

/// Direction (azimut, élévation) en degrés ; azimut positif vers la droite, 0 = devant.
/// `width` ∈ [0, 1] élargit la scène avant. Renvoie None pour le caisson de basses.
pub fn direction(s: Speaker, layout: &[Speaker], width: f32) -> Option<(f32, f32)> {
    let front = 20.0 + 25.0 * width.clamp(0.0, 1.0);
    let has_sides = layout.contains(&Speaker::SideLeft);
    // En 5.1 « back », les canaux arrière jouent le rôle de surround (±110°).
    let back = if has_sides { 145.0 } else { 112.0 };
    let side = 95.0 + 10.0 * width;
    let d = match s {
        Speaker::FrontLeft => (-front, 0.0),
        Speaker::FrontRight => (front, 0.0),
        Speaker::FrontCenter => (0.0, 0.0),
        Speaker::Lfe => return None,
        Speaker::BackLeft => (-back, 0.0),
        Speaker::BackRight => (back, 0.0),
        Speaker::FrontLeftCenter => (-front * 0.5, 0.0),
        Speaker::FrontRightCenter => (front * 0.5, 0.0),
        Speaker::BackCenter => (180.0, 0.0),
        Speaker::SideLeft => (-side, 0.0),
        Speaker::SideRight => (side, 0.0),
        Speaker::TopCenter => (0.0, 80.0),
        Speaker::TopFrontLeft => (-front, 40.0),
        Speaker::TopFrontCenter => (0.0, 40.0),
        Speaker::TopFrontRight => (front, 40.0),
        Speaker::TopBackLeft => (-135.0, 40.0),
        Speaker::TopBackCenter => (180.0, 40.0),
        Speaker::TopBackRight => (135.0, 40.0),
        Speaker::Unknown => (0.0, 0.0),
    };
    Some(d)
}

/// Gains de réduction stéréo classiques (chemin « sec », sans spatialisation).
pub fn downmix_gains(s: Speaker) -> (f32, f32) {
    const H: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match s {
        Speaker::FrontLeft | Speaker::TopFrontLeft => (1.0, 0.0),
        Speaker::FrontRight | Speaker::TopFrontRight => (0.0, 1.0),
        Speaker::FrontCenter | Speaker::TopFrontCenter | Speaker::TopCenter | Speaker::Unknown => (H, H),
        Speaker::Lfe => (0.5, 0.5),
        Speaker::BackLeft | Speaker::SideLeft | Speaker::TopBackLeft => (H, 0.0),
        Speaker::BackRight | Speaker::SideRight | Speaker::TopBackRight => (0.0, H),
        Speaker::FrontLeftCenter => (0.92, 0.38),
        Speaker::FrontRightCenter => (0.38, 0.92),
        Speaker::BackCenter | Speaker::TopBackCenter => (0.5, 0.5),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_71() {
        let l = layout_from_mask(8, 0x63F);
        assert_eq!(l[2], Speaker::FrontCenter);
        assert_eq!(l[6], Speaker::SideLeft);
        assert_eq!(layout_name(&l), "7.1");
    }

    #[test]
    fn bad_mask_falls_back() {
        let l = layout_from_mask(2, 0);
        assert_eq!(l, vec![Speaker::FrontLeft, Speaker::FrontRight]);
    }
}
