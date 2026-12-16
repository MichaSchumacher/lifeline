//! Bildschirmaufnahme am Host (läuft in der Lifeline-App in der Benutzersitzung).
//!
//! Pro Bildschirmfenster des Supporters ein Aufnahme-Thread: Bild holen,
//! verkleinern, nur bei Änderung als JPEG schicken. Flusskontrolle: höchstens
//! zwei unbestätigte Bilder unterwegs – bei langsamer Leitung sinkt die
//! Bildrate statt dass sich Bilder stauen.

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use lifeline_protocol::{
    local::{encode_helper_media, HelperOut},
    session::{encode_frame, MonitorInfo, Msg},
};
use tokio::sync::mpsc::UnboundedSender;
use xcap::Monitor;

const FRAME_INTERVAL: Duration = Duration::from_millis(66); // ~15 Bilder/s
const MAX_IN_FLIGHT: u32 = 2;
/// Auch ohne Änderung gelegentlich ein Bild (z. B. nach Paketverlust)
const REFRESH: Duration = Duration::from_secs(3);

#[derive(Clone)]
pub struct Params {
    pub monitor: Option<String>,
    pub max_width: u32,
    pub quality: u8,
}

pub struct Capture {
    stop: Arc<AtomicBool>,
    params: Arc<Mutex<Params>>,
    acked: Arc<AtomicU32>,
}

impl Capture {
    pub fn update(&self, p: Params) {
        *self.params.lock().expect("lock") = p;
    }
    pub fn ack(&self, seq: u32) {
        self.acked.fetch_max(seq, Ordering::Relaxed);
    }
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Alle Bildschirme des Geräts
pub fn monitors() -> Vec<MonitorInfo> {
    let Ok(list) = Monitor::all() else { return Vec::new() };
    list.iter()
        .filter_map(|m| {
            Some(MonitorInfo {
                id: m.id().ok()?.to_string(),
                name: m.friendly_name().or_else(|_| m.name()).unwrap_or_default(),
                x: m.x().ok()?,
                y: m.y().ok()?,
                width: m.width().ok()?,
                height: m.height().ok()?,
                scale: m.scale_factor().unwrap_or(1.0),
                primary: m.is_primary().unwrap_or(false),
            })
        })
        .collect()
}

fn find_monitor(id: Option<&str>) -> Option<Monitor> {
    let list = Monitor::all().ok()?;
    if let Some(id) = id {
        if let Some(m) = list.iter().find(|m| m.id().map(|x| x.to_string()).as_deref() == Ok(id)) {
            return Some(m.clone());
        }
    }
    list.iter().find(|m| m.is_primary().unwrap_or(false)).or(list.first()).cloned()
}

/// Startet die Aufnahme; `once` = genau ein Bild in voller Auflösung (Screenshot)
pub fn start(
    session: String,
    stream: u8,
    params: Params,
    out: UnboundedSender<Vec<u8>>,
    once: bool,
) -> Capture {
    let cap = Capture {
        stop: Arc::new(AtomicBool::new(false)),
        params: Arc::new(Mutex::new(params)),
        acked: Arc::new(AtomicU32::new(0)),
    };
    let stop = cap.stop.clone();
    let params = cap.params.clone();
    let acked = cap.acked.clone();
    std::thread::Builder::new()
        .name(format!("lifeline-capture-{stream}"))
        .spawn(move || run(session, stream, params, acked, stop, out, once))
        .expect("Aufnahme-Thread");
    cap
}

fn error(out: &UnboundedSender<Vec<u8>>, session: &str, stream: u8, reason: String) {
    let msg = HelperOut { session: session.to_string(), msg: Msg::ScreenError { stream: Some(stream), reason } };
    if let Ok(bytes) = serde_json::to_vec(&msg) {
        let _ = out.send(bytes);
    }
}

fn run(
    session: String,
    stream: u8,
    params: Arc<Mutex<Params>>,
    acked: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    out: UnboundedSender<Vec<u8>>,
    once: bool,
) {
    if !crate::perm::screen_allowed() {
        crate::perm::request_screen();
        error(&out, &session, stream, crate::perm::SCREEN_HINT.into());
        if !once {
            // warten, bis die Berechtigung erteilt ist
            while !stop.load(Ordering::Relaxed) && !crate::perm::screen_allowed() {
                std::thread::sleep(Duration::from_secs(2));
            }
        }
        if !crate::perm::screen_allowed() {
            return;
        }
    }

    let mut seq: u32 = 0;
    let mut last_hash: u64 = 0;
    let mut last_sent = Instant::now() - REFRESH;
    let mut monitor: Option<(Option<String>, Monitor)> = None;
    let mut failures = 0u32;

    while !stop.load(Ordering::Relaxed) || once {
        let started = Instant::now();
        let p = params.lock().expect("lock").clone();

        // Flusskontrolle
        let deadline = Instant::now() + Duration::from_secs(2);
        while !once && seq.saturating_sub(acked.load(Ordering::Relaxed)) >= MAX_IN_FLIGHT {
            if stop.load(Ordering::Relaxed) || Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if stop.load(Ordering::Relaxed) && !once {
            break;
        }

        if monitor.as_ref().map(|(id, _)| id != &p.monitor).unwrap_or(true) {
            monitor = find_monitor(p.monitor.as_deref()).map(|m| (p.monitor.clone(), m));
        }
        let Some((_, m)) = &monitor else {
            error(&out, &session, stream, "Kein Bildschirm gefunden".into());
            std::thread::sleep(Duration::from_secs(2));
            if once {
                return;
            }
            continue;
        };

        let img = match m.capture_image() {
            Ok(i) => {
                failures = 0;
                i
            }
            Err(e) => {
                failures += 1;
                if failures == 3 || once {
                    error(&out, &session, stream, format!("Bildschirm kann nicht aufgenommen werden: {e}"));
                }
                monitor = None; // Bildschirm neu suchen (z. B. abgesteckt)
                if once {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };

        let (w, h) = (img.width(), img.height());
        let max_w = if once { u32::MAX } else { p.max_width.clamp(320, 7680) };
        let factor = w.div_ceil(max_w).max(1);
        let (data, dw, dh) = downscale(img.as_raw(), w, h, factor);
        let hash = quick_hash(&data);
        if !once && hash == last_hash && last_sent.elapsed() < REFRESH {
            sleep_rest(started);
            continue;
        }

        let quality = if once { 92 } else { p.quality.clamp(30, 95) };
        let mut jpeg = Vec::with_capacity(data.len() / 8);
        let enc = jpeg_encoder::Encoder::new(&mut jpeg, quality);
        if enc.encode(&data, dw as u16, dh as u16, jpeg_encoder::ColorType::Rgba).is_err() {
            sleep_rest(started);
            continue;
        }
        seq = seq.wrapping_add(1);
        let frame = encode_frame(stream, seq, dw as u16, dh as u16, &jpeg);
        if out.send(encode_helper_media(&session, &frame)).is_err() {
            break;
        }
        last_hash = hash;
        last_sent = Instant::now();
        if once {
            break;
        }
        sleep_rest(started);
    }
}

fn sleep_rest(started: Instant) {
    let spent = started.elapsed();
    if spent < FRAME_INTERVAL {
        std::thread::sleep(FRAME_INTERVAL - spent);
    }
}

/// Verkleinert ein RGBA-Bild um einen ganzzahligen Faktor (Mittelwert je Block)
fn downscale(src: &[u8], w: u32, h: u32, f: u32) -> (Vec<u8>, u32, u32) {
    let (dw, dh) = ((w / f).max(1), (h / f).max(1));
    // JPEG-Grenze
    let (dw, dh) = (dw.min(65_000), dh.min(65_000));
    if f == 1 {
        return (src[..(dw * dh * 4) as usize].to_vec(), dw, dh);
    }
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    let n = f * f;
    let stride = (w * 4) as usize;
    for y in 0..dh {
        for x in 0..dw {
            let mut acc = [0u32; 3];
            for yy in 0..f {
                let row = ((y * f + yy) as usize) * stride;
                for xx in 0..f {
                    let i = row + ((x * f + xx) as usize) * 4;
                    acc[0] += src[i] as u32;
                    acc[1] += src[i + 1] as u32;
                    acc[2] += src[i + 2] as u32;
                }
            }
            let o = ((y * dw + x) * 4) as usize;
            out[o] = (acc[0] / n) as u8;
            out[o + 1] = (acc[1] / n) as u8;
            out[o + 2] = (acc[2] / n) as u8;
            out[o + 3] = 255;
        }
    }
    (out, dw, dh)
}

/// Schneller Prüfwert (jedes 13. Byte) – reicht, um unveränderte Bilder zu erkennen
fn quick_hash(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in data.iter().step_by(13) {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h ^ data.len() as u64
}
