//! Volume de Windows : le curseur (et les touches de volume) règlent le câble virtuel, que
//! SpatialHub capture avant tout volume. On recopie donc volume et muet du câble sur la vraie
//! sortie — et inversement quand on règle la vraie sortie directement — pour que le curseur de
//! Windows agisse comme avant (y compris sur les applis en direct, qui jouent sur la vraie sortie).

use super::devices;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::core::Result;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Level {
    scalar: f32,
    mute: bool,
}

impl Level {
    fn differs(self, other: Level) -> bool {
        self.mute != other.mute || (self.scalar - other.scalar).abs() > 0.004
    }
}

fn open(id: &str) -> Result<IAudioEndpointVolume> {
    let d = devices::get_device(id)?;
    unsafe { d.Activate(CLSCTX_ALL, None) }
}

fn read(v: &IAudioEndpointVolume) -> Result<Level> {
    unsafe { Ok(Level { scalar: v.GetMasterVolumeLevelScalar()?, mute: v.GetMute()?.as_bool() }) }
}

fn write(v: &IAudioEndpointVolume, l: Level) -> Result<()> {
    unsafe {
        v.SetMasterVolumeLevelScalar(l.scalar.clamp(0.0, 1.0), std::ptr::null())?;
        v.SetMute(l.mute, std::ptr::null())
    }
}

struct Pair {
    cable_id: String,
    out_id: String,
    cable: IAudioEndpointVolume,
    out: IAudioEndpointVolume,
    last_cable: Level,
    last_out: Level,
}

/// À appeler régulièrement depuis un fil où COM est initialisé (le superviseur).
#[derive(Default)]
pub struct VolumeSync {
    pair: Option<Pair>,
    /// Couple qui a échoué : on ne réessaie pas (ni ne journalise) à chaque passage.
    failed: Option<(String, String)>,
}

impl VolumeSync {
    pub fn tick(&mut self, cable_id: Option<&str>, out_id: Option<&str>, enabled: bool) {
        let (Some(cable_id), Some(out_id)) = (cable_id, out_id) else {
            self.pair = None;
            return;
        };
        if !enabled {
            self.pair = None;
            return;
        }
        if self.pair.as_ref().is_some_and(|p| p.cable_id != cable_id || p.out_id != out_id) {
            self.pair = None;
        }
        if self.pair.is_none() {
            if self.failed.as_ref().is_some_and(|(c, o)| c == cable_id && o == out_id) {
                return;
            }
            match Self::connect(cable_id, out_id) {
                Ok(p) => {
                    self.failed = None;
                    self.pair = Some(p);
                }
                Err(e) => {
                    log::warn!("synchronisation du volume impossible : {e}");
                    self.failed = Some((cable_id.to_string(), out_id.to_string()));
                    return;
                }
            }
        }
        let p = self.pair.as_mut().unwrap();
        if let Err(e) = Self::sync(p) {
            log::warn!("synchronisation du volume : {e}");
            self.pair = None;
        }
    }

    /// Volume actuel de la vraie sortie (0..1), si la synchronisation est active.
    pub fn output_volume(&self) -> Option<f32> {
        self.pair.as_ref().map(|p| p.last_out.scalar)
    }

    /// Au départ, c'est la vraie sortie qui donne le volume (jamais de saut de volume brutal).
    fn connect(cable_id: &str, out_id: &str) -> Result<Pair> {
        let cable = open(cable_id)?;
        let out = open(out_id)?;
        let level = read(&out)?;
        write(&cable, level)?;
        log::info!("volume de Windows relié à la vraie sortie ({:.0} %{})", level.scalar * 100.0, mute_label(level));
        Ok(Pair {
            cable_id: cable_id.to_string(),
            out_id: out_id.to_string(),
            last_cable: read(&cable)?,
            last_out: level,
            cable,
            out,
        })
    }

    fn sync(p: &mut Pair) -> Result<()> {
        let c = read(&p.cable)?;
        let o = read(&p.out)?;
        if c.differs(p.last_cable) {
            // Curseur de Windows ou touches de volume (ils agissent sur le câble).
            write(&p.out, c)?;
            p.last_cable = c;
            p.last_out = read(&p.out)?;
        } else if o.differs(p.last_out) {
            // Volume de la vraie sortie réglé ailleurs (mélangeur, pilote…) : on aligne le câble.
            write(&p.cable, o)?;
            p.last_out = o;
            p.last_cable = read(&p.cable)?;
        }
        Ok(())
    }
}

fn mute_label(l: Level) -> &'static str {
    if l.mute { ", muet" } else { "" }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Relie le câble à la vraie sortie (comme l'app) et affiche les deux volumes.
    #[test]
    #[ignore]
    fn diag_volume() {
        devices::com_init();
        let list = devices::list_render_devices().unwrap();
        let cable = list.iter().find(|d| d.is_cable).expect("câble");
        let out = list.iter().find(|d| !d.is_virtual).expect("sortie");
        let mut sync = VolumeSync::default();
        sync.tick(Some(&cable.id), Some(&out.id), true);
        let p = sync.pair.as_ref().expect("synchronisation");
        println!("{} : {:?}", cable.name, read(&p.cable).unwrap());
        println!("{} : {:?}", out.name, read(&p.out).unwrap());
    }
}
