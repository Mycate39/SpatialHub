//! Énumération des périphériques audio Windows (MMDevice API) et formats WASAPI.

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IAudioClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    PKEY_AudioEndpoint_FormFactor, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0, eConsole, eRender,
};
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::{KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, WAVE_FORMAT_IEEE_FLOAT};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc, PropVariantToUInt32};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, STGM_READ,
};
use windows::core::{HSTRING, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormFactor {
    Speakers,
    Headphones,
    Headset,
    LineLevel,
    Hdmi,
    Spdif,
    Other,
}

impl FormFactor {
    fn from_raw(v: u32) -> Self {
        match v {
            1 => FormFactor::Speakers,
            2 => FormFactor::LineLevel,
            3 => FormFactor::Headphones,
            5 => FormFactor::Headset,
            8 => FormFactor::Spdif,
            9 => FormFactor::Hdmi,
            _ => FormFactor::Other,
        }
    }

    pub fn is_headphones(self) -> bool {
        matches!(self, FormFactor::Headphones | FormFactor::Headset)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub form_factor: FormFactor,
    /// Câble VB-Audio (la source de SpatialHub).
    pub is_cable: bool,
    /// Périphérique virtuel (câble, Sonar, Voicemeeter…) : jamais choisi automatiquement en sortie.
    pub is_virtual: bool,
    /// Nombre de canaux du format de mixage Windows.
    pub channels: usize,
    pub sample_rate: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamFormat {
    pub channels: usize,
    pub rate: u32,
    pub bits: u16,
    pub float: bool,
    pub mask: u32,
    pub block_align: usize,
}

/// Initialise COM pour le fil courant (sans effet si déjà fait).
pub fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

pub fn get_device(id: &str) -> Result<IMMDevice> {
    unsafe { enumerator()?.GetDevice(&HSTRING::from(id)) }
}

pub fn default_render_id() -> Option<String> {
    unsafe {
        let d = enumerator().ok()?.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        device_id(&d).ok()
    }
}

unsafe fn device_id(d: &IMMDevice) -> Result<String> {
    unsafe {
        let p = d.GetId()?;
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        Ok(s)
    }
}

/// Lit le format de mixage d'un périphérique.
pub fn mix_format(d: &IMMDevice) -> Result<StreamFormat> {
    unsafe {
        let client: IAudioClient = d.Activate(CLSCTX_ALL, None)?;
        let p = client.GetMixFormat()?;
        let f = parse_format(p);
        CoTaskMemFree(Some(p as *const _));
        Ok(f)
    }
}

fn describe(d: &IMMDevice) -> Result<DeviceInfo> {
    unsafe {
        let id = device_id(d)?;
        let store = d.OpenPropertyStore(STGM_READ)?;
        let mut v = store.GetValue(&PKEY_Device_FriendlyName)?;
        let name = match PropVariantToStringAlloc(&v) {
            Ok(p) => {
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as *const _));
                s
            }
            Err(_) => tr!("Périphérique inconnu", "Unknown device").to_string(),
        };
        let _ = PropVariantClear(&mut v);
        let mut ff = store.GetValue(&PKEY_AudioEndpoint_FormFactor)?;
        let form = PropVariantToUInt32(&ff).map(FormFactor::from_raw).unwrap_or(FormFactor::Other);
        let _ = PropVariantClear(&mut ff);
        let lower = name.to_lowercase();
        let is_cable = lower.contains("vb-audio") || lower.starts_with("cable input");
        let is_virtual = is_cable
            || ["virtual", "sonar", "voicemeeter", "steam streaming", "nvidia broadcast", "wave link"]
                .iter()
                .any(|k| lower.contains(k));
        let (channels, sample_rate) = mix_format(d).map(|f| (f.channels, f.rate)).unwrap_or((2, 48000));
        Ok(DeviceInfo { id, name, form_factor: form, is_cable, is_virtual, channels, sample_rate })
    }
}

/// Liste les sorties audio actives.
pub fn list_render_devices() -> Result<Vec<DeviceInfo>> {
    unsafe {
        let col = enumerator()?.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)?;
        let n = col.GetCount()?;
        let mut out = Vec::with_capacity(n as usize);
        for i in 0..n {
            match col.Item(i).and_then(|d| describe(&d)) {
                Ok(info) => out.push(info),
                Err(e) => log::warn!("périphérique {i} ignoré : {e}"),
            }
        }
        Ok(out)
    }
}

/// Décode un WAVEFORMATEX (éventuellement EXTENSIBLE).
pub unsafe fn parse_format(p: *const WAVEFORMATEX) -> StreamFormat {
    unsafe {
        let f = std::ptr::read_unaligned(p);
        let tag = f.wFormatTag as u32;
        let cb = f.cbSize;
        let (float, mask) = if tag == WAVE_FORMAT_EXTENSIBLE && cb >= 22 {
            let ext = std::ptr::read_unaligned(p as *const WAVEFORMATEXTENSIBLE);
            let sub = ext.SubFormat;
            (sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT, ext.dwChannelMask)
        } else {
            (tag == WAVE_FORMAT_IEEE_FLOAT, 0)
        };
        StreamFormat {
            channels: f.nChannels as usize,
            rate: f.nSamplesPerSec,
            bits: f.wBitsPerSample,
            float,
            mask,
            block_align: f.nBlockAlign as usize,
        }
    }
}

/// Format flottant 32 bits entrelacé.
pub fn float_format(channels: usize, rate: u32, mask: u32) -> WAVEFORMATEXTENSIBLE {
    let block = (channels * 4) as u16;
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: channels as u16,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * block as u32,
            nBlockAlign: block,
            wBitsPerSample: 32,
            cbSize: 22,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: 32 },
        dwChannelMask: mask,
        SubFormat: KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
    }
}

/// Convertit des échantillons bruts en f32 (ajoute à `out`).
pub fn convert_to_f32(fmt: &StreamFormat, data: &[u8], frames: usize, out: &mut Vec<f32>) {
    let n = frames * fmt.channels;
    let bytes_per = fmt.block_align / fmt.channels.max(1);
    match (fmt.float, bytes_per) {
        (true, 4) => {
            out.extend(data[..n * 4].as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])))
        }
        (false, 2) => out
            .extend(data[..n * 2].as_chunks::<2>().0.iter().map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)),
        (false, 3) => out.extend(
            data[..n * 3]
                .as_chunks::<3>()
                .0
                .iter()
                .map(|b| i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2_147_483_648.0),
        ),
        (false, 4) => out.extend(
            data[..n * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0),
        ),
        _ => out.extend(std::iter::repeat_n(0.0, n)),
    }
}
