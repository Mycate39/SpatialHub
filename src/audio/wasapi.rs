//! Fils de capture (loopback du câble virtuel) et de lecture (vraie sortie) en WASAPI partagé.

use super::devices::{self, StreamFormat};
use super::pipeline::Pipeline;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioCaptureClient, IAudioClient, IAudioRenderClient, WAVEFORMATEX,
};
use windows::Win32::System::Com::{CLSCTX_ALL, CoTaskMemFree};
use windows::Win32::System::Threading::{AvSetMmThreadCharacteristicsW, CreateEventW, WaitForSingleObject};
use windows::core::{PCWSTR, w};

pub type ErrorSlot = Arc<Mutex<Option<String>>>;

fn describe_error(e: &windows::core::Error) -> String {
    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
        tr!("périphérique déconnecté", "device disconnected").to_string()
    } else {
        tr!(
            format!("erreur audio {:#010x} : {}", e.code().0, e.message()),
            format!("audio error {:#010x}: {}", e.code().0, e.message())
        )
    }
}

fn report(slot: &ErrorSlot, msg: String) {
    log::warn!("{msg}");
    if let Ok(mut s) = slot.lock() {
        s.get_or_insert(msg);
    }
}

struct EventHandle(HANDLE);

impl EventHandle {
    fn new() -> windows::core::Result<Self> {
        unsafe { Ok(Self(CreateEventW(None, false, false, PCWSTR::null())?)) }
    }
}

impl Drop for EventHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn boost_thread() {
    unsafe {
        let mut idx = 0u32;
        if let Err(e) = AvSetMmThreadCharacteristicsW(w!("Pro Audio"), &mut idx) {
            log::debug!("priorité MMCSS indisponible : {e}");
        }
    }
}

/// Démarre la capture en boucle locale (loopback) d'une sortie Windows.
/// Renvoie le format capturé et un canal pour lui transmettre la file de destination.
pub fn spawn_capture(
    device_id: String,
    stop: Arc<AtomicBool>,
    errors: ErrorSlot,
) -> Result<(JoinHandle<()>, StreamFormat, Sender<rtrb::Producer<f32>>), String> {
    let (fmt_tx, fmt_rx) = mpsc::channel::<Result<StreamFormat, String>>();
    let (prod_tx, prod_rx) = mpsc::channel::<rtrb::Producer<f32>>();
    let handle = std::thread::Builder::new()
        .name("spatialhub-capture".into())
        .spawn(move || {
            devices::com_init();
            boost_thread();
            if let Err(e) = capture_thread(&device_id, &stop, fmt_tx, prod_rx) {
                report(
                    &errors,
                    tr!(format!("capture : {}", describe_error(&e)), format!("capture: {}", describe_error(&e))),
                );
            }
        })
        .map_err(|e| e.to_string())?;
    match fmt_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(fmt)) => Ok((handle, fmt, prod_tx)),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(tr!("la capture ne répond pas", "capture is not responding").into()),
    }
}

fn capture_thread(
    device_id: &str,
    stop: &AtomicBool,
    fmt_tx: Sender<Result<StreamFormat, String>>,
    prod_rx: Receiver<rtrb::Producer<f32>>,
) -> windows::core::Result<()> {
    let setup = || -> windows::core::Result<(IAudioClient, IAudioCaptureClient, StreamFormat, Option<EventHandle>)> {
        unsafe {
            let dev = devices::get_device(device_id)?;
            let mut client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
            let pfmt = client.GetMixFormat()?;
            let fmt = devices::parse_format(pfmt);
            let event = EventHandle::new()?;
            let mut used_event = true;
            let r = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                200_000,
                0,
                pfmt,
                None,
            );
            if r.is_err() {
                // Anciennes versions de Windows : pas d'évènement en loopback, on interroge.
                used_event = false;
                client = dev.Activate(CLSCTX_ALL, None)?;
                client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, 200_000, 0, pfmt, None)?;
            }
            CoTaskMemFree(Some(pfmt as *const _));
            if used_event {
                client.SetEventHandle(event.0)?;
            }
            let capture: IAudioCaptureClient = client.GetService()?;
            Ok((client, capture, fmt, used_event.then_some(event)))
        }
    };
    let (client, capture, fmt, event) = match setup() {
        Ok(v) => v,
        Err(e) => {
            let _ = fmt_tx.send(Err(describe_error(&e)));
            return Ok(());
        }
    };
    let _ = fmt_tx.send(Ok(fmt));
    let Ok(mut producer) = prod_rx.recv_timeout(Duration::from_secs(5)) else {
        return Ok(());
    };
    log::info!("capture démarrée : {} canaux, {} Hz, {} bits", fmt.channels, fmt.rate, fmt.bits);

    let mut scratch: Vec<f32> = Vec::with_capacity(fmt.channels * 4800);
    unsafe {
        client.Start()?;
        while !stop.load(Ordering::Relaxed) {
            match &event {
                Some(ev) => {
                    WaitForSingleObject(ev.0, 20);
                }
                None => std::thread::sleep(Duration::from_millis(3)),
            }
            loop {
                let packet = capture.GetNextPacketSize()?;
                if packet == 0 {
                    break;
                }
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                scratch.clear();
                let frames_us = frames as usize;
                if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                    scratch.resize(frames_us * fmt.channels, 0.0);
                } else {
                    let bytes = std::slice::from_raw_parts(data, frames_us * fmt.block_align);
                    devices::convert_to_f32(&fmt, bytes, frames_us, &mut scratch);
                }
                capture.ReleaseBuffer(frames)?;
                // On ne pousse que des trames complètes ; si la file est pleine, on jette.
                let free = producer.slots();
                let n = scratch.len().min(free - free % fmt.channels);
                let _ = producer.push_partial_slice(&scratch[..n]);
            }
        }
        let _ = client.Stop();
    }
    Ok(())
}

/// Format réellement obtenu en sortie.
#[derive(Clone, Copy, Debug)]
pub struct RenderFormat {
    pub rate: u32,
    pub channels: usize,
}

/// Ouvre la sortie. On demande `channels` canaux flottants à `rate` Hz ; si le pilote refuse,
/// on se rabat sur son format de mixage. Le pipeline est envoyé ensuite par le canal renvoyé.
pub fn spawn_render(
    device_id: String,
    channels: usize,
    rate: u32,
    mask: u32,
    stop: Arc<AtomicBool>,
    errors: ErrorSlot,
) -> Result<(JoinHandle<()>, RenderFormat, Sender<Pipeline>), String> {
    let (fmt_tx, fmt_rx) = mpsc::channel::<Result<RenderFormat, String>>();
    let (pipe_tx, pipe_rx) = mpsc::channel::<Pipeline>();
    let handle = std::thread::Builder::new()
        .name("spatialhub-lecture".into())
        .spawn(move || {
            devices::com_init();
            boost_thread();
            if let Err(e) = render_thread(&device_id, channels, rate, mask, &stop, fmt_tx, pipe_rx) {
                report(
                    &errors,
                    tr!(format!("sortie : {}", describe_error(&e)), format!("output: {}", describe_error(&e))),
                );
            }
        })
        .map_err(|e| e.to_string())?;
    match fmt_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(fmt)) => Ok((handle, fmt, pipe_tx)),
        Ok(Err(e)) => Err(e),
        Err(_) => Err(tr!("la sortie ne répond pas", "output is not responding").into()),
    }
}

fn render_thread(
    device_id: &str,
    channels: usize,
    rate: u32,
    mask: u32,
    stop: &AtomicBool,
    fmt_tx: Sender<Result<RenderFormat, String>>,
    pipe_rx: Receiver<Pipeline>,
) -> windows::core::Result<()> {
    let setup = || -> windows::core::Result<(IAudioClient, IAudioRenderClient, RenderFormat, EventHandle, u32)> {
        unsafe {
            let dev = devices::get_device(device_id)?;
            let mut client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
            let wanted = devices::float_format(channels, rate, mask);
            let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            let mut fmt = RenderFormat { rate, channels };
            let r = client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                100_000,
                0,
                &wanted as *const _ as *const WAVEFORMATEX,
                None,
            );
            if let Err(e) = r {
                log::warn!("sortie : format demandé refusé ({e}), format de mixage utilisé");
                client = dev.Activate(CLSCTX_ALL, None)?;
                let pmix = client.GetMixFormat()?;
                let mix = devices::parse_format(pmix);
                let res = if mix.float && mix.bits == 32 {
                    client.Initialize(
                        AUDCLNT_SHAREMODE_SHARED,
                        AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                        100_000,
                        0,
                        pmix,
                        None,
                    )
                } else {
                    Err(e)
                };
                CoTaskMemFree(Some(pmix as *const _));
                res?;
                fmt = RenderFormat { rate: mix.rate, channels: mix.channels };
            }
            let event = EventHandle::new()?;
            client.SetEventHandle(event.0)?;
            let frames = client.GetBufferSize()?;
            let render: IAudioRenderClient = client.GetService()?;
            Ok((client, render, fmt, event, frames))
        }
    };
    let (client, render, fmt, event, buffer_frames) = match setup() {
        Ok(v) => v,
        Err(e) => {
            let _ = fmt_tx.send(Err(describe_error(&e)));
            return Ok(());
        }
    };
    let _ = fmt_tx.send(Ok(fmt));
    let Ok(mut pipeline) = pipe_rx.recv_timeout(Duration::from_secs(5)) else {
        return Ok(());
    };
    log::info!(
        "sortie démarrée : {} canaux, {} Hz, tampon {} trames ({:.1} ms)",
        fmt.channels,
        fmt.rate,
        buffer_frames,
        buffer_frames as f32 / fmt.rate as f32 * 1000.0
    );
    let ch = pipeline.out_channels();
    unsafe {
        // Préremplissage silencieux.
        render.GetBuffer(buffer_frames)?;
        render.ReleaseBuffer(buffer_frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)?;
        client.Start()?;
        while !stop.load(Ordering::Relaxed) {
            WaitForSingleObject(event.0, 200);
            let padding = client.GetCurrentPadding()?;
            let avail = buffer_frames.saturating_sub(padding);
            if avail == 0 {
                continue;
            }
            let ptr = render.GetBuffer(avail)? as *mut f32;
            let out = std::slice::from_raw_parts_mut(ptr, avail as usize * ch);
            pipeline.render(out, avail as usize);
            render.ReleaseBuffer(avail, 0)?;
        }
        let _ = client.Stop();
    }
    Ok(())
}
