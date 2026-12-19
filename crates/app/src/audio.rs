//! Systemaudio des Hosts mitschneiden und an den Supporter schicken.
//!
//! Windows: WASAPI-Loopback des Standard-Ausgabegeräts. macOS (ab 14.6):
//! Audio-Tap des Standard-Ausgabegeräts (Berechtigung „Systemaudioaufnahme“).
//! Übertragung: 32 kHz Stereo, IMA-ADPCM (~256 kbit/s), Pakete à 40 ms.
#![cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use lifeline_protocol::{
    local::{encode_helper_media, HelperOut},
    session::{Msg, MEDIA_AUDIO},
};
use tokio::sync::mpsc::UnboundedSender;

pub const OUT_RATE: u32 = 32_000;
const PACKET_FRAMES: usize = (OUT_RATE as usize) / 25; // 40 ms

pub struct Audio {
    stop: Arc<AtomicBool>,
}

impl Drop for Audio {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn notice(out: &UnboundedSender<Vec<u8>>, session: &str, text: String) {
    let msg = HelperOut { session: session.to_string(), msg: Msg::Notice { text } };
    if let Ok(bytes) = serde_json::to_vec(&msg) {
        let _ = out.send(bytes);
    }
}

pub fn start(session: String, out: UnboundedSender<Vec<u8>>) -> Audio {
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    std::thread::Builder::new()
        .name("lifeline-audio".into())
        .spawn(move || {
            if let Err(e) = run(&session, &out, &s) {
                notice(&out, &session, format!("Systemaudio nicht verfügbar: {e}"));
            }
        })
        .expect("Audio-Thread");
    Audio { stop }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn run(_session: &str, _out: &UnboundedSender<Vec<u8>>, _stop: &AtomicBool) -> Result<(), String> {
    Err("unter Linux noch nicht unterstützt".into())
}

#[cfg(any(windows, target_os = "macos"))]
fn run(session: &str, out: &UnboundedSender<Vec<u8>>, stop: &AtomicBool) -> Result<(), String> {
    use std::{sync::mpsc, time::Duration};

    use cpal::{
        traits::{DeviceTrait, HostTrait, StreamTrait},
        SampleFormat,
    };

    crate::desk::follow();
    let host = cpal::default_host();
    let device = host.default_output_device().ok_or("kein Ausgabegerät gefunden")?;
    let cfg = device.default_output_config().map_err(|e| e.to_string())?;
    let in_rate = cfg.sample_rate();
    let channels = cfg.channels() as usize;
    let (tx, rx) = mpsc::sync_channel::<Vec<f32>>(64);

    let err_fn = |e| eprintln!("Audiofehler: {e}");
    // Ein Eingabestrom auf dem Ausgabegerät = Mitschnitt dessen, was abgespielt wird
    let stream = match cfg.sample_format() {
        SampleFormat::F32 => {
            let tx = tx.clone();
            device.build_input_stream::<f32, _, _>(
                cfg.config(),
                move |data: &[f32], _| {
                    let _ = tx.try_send(data.to_vec());
                },
                err_fn,
                None,
            )
        }
        SampleFormat::I16 => {
            let tx = tx.clone();
            device.build_input_stream::<i16, _, _>(
                cfg.config(),
                move |data: &[i16], _| {
                    let _ = tx.try_send(data.iter().map(|s| *s as f32 / 32768.0).collect());
                },
                err_fn,
                None,
            )
        }
        SampleFormat::I32 => {
            let tx = tx.clone();
            device.build_input_stream::<i32, _, _>(
                cfg.config(),
                move |data: &[i32], _| {
                    let _ = tx.try_send(data.iter().map(|s| *s as f32 / 2_147_483_648.0).collect());
                },
                err_fn,
                None,
            )
        }
        f => return Err(format!("Tonformat {f:?} nicht unterstützt")),
    }
    .map_err(|e| {
        if cfg!(target_os = "macos") {
            format!("{e} – am Mac ab macOS 14.6 und mit der Berechtigung „Systemaudioaufnahme“ für Lifeline")
        } else {
            e.to_string()
        }
    })?;
    stream.play().map_err(|e| e.to_string())?;
    drop(tx);

    let mut resampler = Resampler::new(in_rate, OUT_RATE);
    let mut pending: Vec<[i16; 2]> = Vec::with_capacity(PACKET_FRAMES * 2);
    let mut enc = [Adpcm::default(), Adpcm::default()];

    while !stop.load(Ordering::Relaxed) {
        let chunk = match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(c) => c,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        // auf Stereo bringen
        let frames = chunk.chunks_exact(channels.max(1)).map(|f| {
            let l = f[0];
            let r = if channels > 1 { f[1] } else { l };
            [l, r]
        });
        resampler.push(frames, &mut pending);
        while pending.len() >= PACKET_FRAMES {
            let packet: Vec<[i16; 2]> = pending.drain(..PACKET_FRAMES).collect();
            let bytes = encode_packet(&packet, &mut enc);
            if out.send(encode_helper_media(session, &bytes)).is_err() {
                return Ok(());
            }
        }
    }
    drop(stream);
    Ok(())
}

/// Lineares Umrechnen der Abtastrate (reicht für Sprache und Systemklänge)
struct Resampler {
    step: f64,
    pos: f64,
    prev: [f32; 2],
}

impl Resampler {
    fn new(in_rate: u32, out_rate: u32) -> Self {
        Resampler { step: in_rate as f64 / out_rate as f64, pos: 0.0, prev: [0.0; 2] }
    }

    fn push(&mut self, frames: impl Iterator<Item = [f32; 2]>, out: &mut Vec<[i16; 2]>) {
        for cur in frames {
            // Ausgabe-Samples zwischen prev (Position 0) und cur (Position 1)
            while self.pos < 1.0 {
                let t = self.pos as f32;
                let s = [
                    self.prev[0] + (cur[0] - self.prev[0]) * t,
                    self.prev[1] + (cur[1] - self.prev[1]) * t,
                ];
                out.push([to_i16(s[0]), to_i16(s[1])]);
                self.pos += self.step;
            }
            self.pos -= 1.0;
            self.prev = cur;
        }
    }
}

fn to_i16(s: f32) -> i16 {
    (s.clamp(-1.0, 1.0) * 32767.0) as i16
}

const STEPS: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66, 73, 80, 88, 97,
    107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449, 494, 544, 598, 658, 724, 796,
    876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871,
    5358, 5894, 6484, 7132, 7845, 8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623,
    27086, 29794, 32767,
];
const INDEX_ADJ: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];

#[derive(Default, Clone, Copy)]
struct Adpcm {
    pred: i32,
    index: i32,
}

impl Adpcm {
    fn encode(&mut self, sample: i16) -> u8 {
        let step = STEPS[self.index as usize];
        let mut diff = sample as i32 - self.pred;
        let mut nib: u8 = 0;
        if diff < 0 {
            nib = 8;
            diff = -diff;
        }
        let mut vpdiff = step >> 3;
        if diff >= step {
            nib |= 4;
            diff -= step;
            vpdiff += step;
        }
        if diff >= step >> 1 {
            nib |= 2;
            diff -= step >> 1;
            vpdiff += step >> 1;
        }
        if diff >= step >> 2 {
            nib |= 1;
            vpdiff += step >> 2;
        }
        self.pred = if nib & 8 != 0 { self.pred - vpdiff } else { self.pred + vpdiff }.clamp(-32768, 32767);
        self.index = (self.index + INDEX_ADJ[nib as usize]).clamp(0, 88);
        nib
    }
}

fn encode_packet(frames: &[[i16; 2]], enc: &mut [Adpcm; 2]) -> Vec<u8> {
    let mut out = Vec::with_capacity(14 + frames.len());
    out.push(MEDIA_AUDIO);
    out.push(2);
    out.extend_from_slice(&OUT_RATE.to_be_bytes());
    out.extend_from_slice(&(frames.len() as u16).to_be_bytes());
    for e in enc.iter() {
        out.extend_from_slice(&(e.pred as i16).to_be_bytes());
        out.push(e.index as u8);
    }
    for f in frames {
        let lo = enc[0].encode(f[0]);
        let hi = enc[1].encode(f[1]);
        out.push(lo | (hi << 4));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adpcm_roundtrip_is_close() {
        let mut enc = Adpcm::default();
        let mut dec = Adpcm::default();
        let mut max_err = 0;
        for i in 0..4000 {
            let s = ((i as f32 * 0.05).sin() * 12000.0) as i16;
            let nib = enc.encode(s);
            // Dekodieren wie im Browser
            let step = STEPS[dec.index as usize];
            let mut vp = step >> 3;
            if nib & 4 != 0 { vp += step; }
            if nib & 2 != 0 { vp += step >> 1; }
            if nib & 1 != 0 { vp += step >> 2; }
            dec.pred = if nib & 8 != 0 { dec.pred - vp } else { dec.pred + vp }.clamp(-32768, 32767);
            dec.index = (dec.index + INDEX_ADJ[nib as usize]).clamp(0, 88);
            if i > 200 { max_err = max_err.max((dec.pred - s as i32).abs()); }
        }
        assert!(max_err < 1500, "max_err {max_err}");
    }
}
