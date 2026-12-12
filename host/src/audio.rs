//! Captures what the PC is playing (WASAPI loopback on the default speakers) as 48 kHz stereo
//! 16-bit PCM, cut into 10 ms packets and compressed with Opus.
//!
//! Opus in its low-delay mode at 128 kbit/s sounds the same as the raw 1.5 Mbit/s PCM for
//! listening, adds 2.5 ms of codec delay, and leaves the bandwidth to the video on mobile data.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u8 = 2;
/// 10 ms of 48 kHz stereo s16: 480 frames * 4 bytes.
pub const PACKET_BYTES: usize = 480 * 4;
pub const OPUS_BITRATE: i32 = 128_000;
/// Samples (per channel, at 48 kHz) the decoder must skip at the start: the encoder's lookahead.
pub const OPUS_PRE_SKIP: u16 = 120;

/// Wraps libopus for 10 ms stereo packets.
pub struct OpusPacker {
    enc: opus::Encoder,
    out: Vec<u8>,
}

impl OpusPacker {
    pub fn new() -> Result<OpusPacker, String> {
        let mut enc = opus::Encoder::new(SAMPLE_RATE, opus::Channels::Stereo, opus::Application::LowDelay)
            .map_err(|e| format!("Opus encoder: {e}"))?;
        enc.set_bitrate(opus::Bitrate::Bits(OPUS_BITRATE)).map_err(|e| format!("Opus bitrate: {e}"))?;
        Ok(OpusPacker { enc, out: vec![0u8; 4000] })
    }

    /// Compresses one 10 ms packet of little-endian s16 stereo PCM.
    pub fn encode(&mut self, pcm_le: &[u8]) -> Result<Vec<u8>, String> {
        let samples: Vec<i16> = pcm_le.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
        let n = self.enc.encode(&samples, &mut self.out).map_err(|e| format!("Opus encode: {e}"))?;
        Ok(self.out[..n].to_vec())
    }
}

pub struct AudioCapture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub packets: Receiver<Vec<u8>>,
}

impl AudioCapture {
    /// Starts capturing on a background thread. Problems are reported through `log`, and the
    /// stream simply continues without sound.
    pub fn start(log: impl Fn(String) + Send + 'static) -> AudioCapture {
        let stop = Arc::new(AtomicBool::new(false));
        // ~200 ms of slack. If the network falls behind, newer audio is dropped rather than
        // building delay; the phone also drops its own backlog.
        let (tx, rx) = sync_channel::<Vec<u8>>(20);
        let flag = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("audio".into())
            .spawn(move || {
                let mut packer = match OpusPacker::new() {
                    Ok(p) => p,
                    Err(e) => {
                        log(format!("PC sound is not being sent: {e}"));
                        return;
                    }
                };
                if let Err(e) = imp::run(&flag, &mut |pcm| {
                    if let Ok(pkt) = packer.encode(&pcm) {
                        let _ = tx.try_send(pkt);
                    }
                }) {
                    log(format!("PC sound is not being sent: {e}"));
                }
            })
            .ok();
        AudioCapture { stop, thread, packets: rx }
    }
}

impl Drop for AudioCapture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Cuts a byte queue into whole packets, leaving the remainder queued.
pub fn take_packets(queue: &mut std::collections::VecDeque<u8>, emit: &mut dyn FnMut(Vec<u8>)) {
    while queue.len() >= PACKET_BYTES {
        let pkt: Vec<u8> = queue.drain(..PACKET_BYTES).collect();
        emit(pkt);
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::collections::VecDeque;
    use wasapi::{initialize_mta, DeviceEnumerator, Direction, SampleType, StreamMode, WaveFormat};

    pub fn run(stop: &AtomicBool, emit: &mut dyn FnMut(Vec<u8>)) -> Result<(), String> {
        fn e(what: &'static str) -> impl Fn(wasapi::WasapiError) -> String {
            move |err| format!("{what}: {err}")
        }
        initialize_mta().ok().map_err(|err| format!("COM init: {err}"))?;
        let device = DeviceEnumerator::new()
            .map_err(e("audio devices"))?
            .get_default_device(Direction::Render)
            .map_err(e("no default speakers"))?;
        let mut client = device.get_iaudioclient().map_err(e("audio client"))?;
        let format = WaveFormat::new(16, 16, SampleType::Int, SAMPLE_RATE as usize, CHANNELS as usize, None);
        // Capture on a render device = loopback. Windows converts the mix to our format.
        let mode = StreamMode::EventsShared { autoconvert: true, buffer_duration_hns: 200_000 }; // 20 ms
        client
            .initialize_client(&format, Direction::Capture, mode, None)
            .map_err(e("loopback setup"))?;
        let event = client.set_get_eventhandle().map_err(e("audio event"))?;
        let capture = client.get_audiocaptureclient().map_err(e("capture client"))?;
        client.start_stream().map_err(e("start capture"))?;

        let mut queue: VecDeque<u8> = VecDeque::with_capacity(PACKET_BYTES * 8);
        while !stop.load(Ordering::Relaxed) {
            // Loopback signals nothing while the PC is silent, so a timeout is normal.
            if event.wait_for_event(100).is_err() {
                continue;
            }
            capture.read_from_device_to_deque(&mut queue).map_err(e("read audio"))?;
            take_packets(&mut queue, emit);
        }
        let _ = client.stop_stream();
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;

    pub fn run(_stop: &AtomicBool, _emit: &mut dyn FnMut(Vec<u8>)) -> Result<(), String> {
        Err("sound capture is only available on Windows".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn packets_are_10ms_and_remainder_stays() {
        let mut q: VecDeque<u8> = (0..(PACKET_BYTES * 2 + 7)).map(|i| i as u8).collect();
        let mut out = Vec::new();
        take_packets(&mut q, &mut |p| out.push(p));
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|p| p.len() == PACKET_BYTES));
        assert_eq!(q.len(), 7);
        assert_eq!(PACKET_BYTES as u32, SAMPLE_RATE / 100 * CHANNELS as u32 * 2);
    }

    #[test]
    fn opus_roundtrip_is_small_and_decodable() {
        let mut p = OpusPacker::new().unwrap();
        let mut dec = opus::Decoder::new(SAMPLE_RATE, opus::Channels::Stereo).unwrap();
        let mut total = 0;
        let mut pcm_out = vec![0i16; 480 * 2];
        for k in 0..100 {
            // 440 Hz tone, both channels.
            let mut pcm = Vec::with_capacity(PACKET_BYTES);
            for i in 0..480 {
                let t = (k * 480 + i) as f64 / SAMPLE_RATE as f64;
                let v = ((t * 440.0 * std::f64::consts::TAU).sin() * 8000.0) as i16;
                pcm.extend_from_slice(&v.to_le_bytes());
                pcm.extend_from_slice(&v.to_le_bytes());
            }
            let pkt = p.encode(&pcm).unwrap();
            total += pkt.len();
            assert_eq!(dec.decode(&pkt, &mut pcm_out, false).unwrap(), 480);
        }
        // One second of audio: about 128 kbit = 16 KB instead of 192 KB of PCM.
        assert!(total < 20_000, "{total}");
        assert!(pcm_out.iter().any(|s| s.abs() > 1000));
    }
}
