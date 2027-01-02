//! Procedural audio cue synthesizer with a lazily-opened reusable `cpal` stream,
//! idle auto-close, device-disconnect recovery, burst coalescing, and Windows COM STA fallback.
//!
//! Synthesizes tiny 80-220 ms sine/bell tones with zero bundled audio assets.

/// Event cue kinds synthesized by [`play_chime`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChimeKind {
    Ping,
    Mention,
    ReadyCheck,
    Summon,
    AllClear,
    MissingPlugin,
    Like,
}

/// Queue a procedural UI chime on a lazy background thread.
///
/// Respects `prefs.mute`, `prefs.volume`, and per-kind cooldown. Never blocks the UI thread.
#[cfg(feature = "audio")]
pub fn play_chime(kind: ChimeKind) {
    audio::play_chime(kind);
}

/// No-op fallback when compiled without the `audio` feature.
#[cfg(not(feature = "audio"))]
pub fn play_chime(_kind: ChimeKind) {}

#[cfg(feature = "audio")]
mod audio {
    use std::collections::VecDeque;
    use std::f32::consts::TAU;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, Receiver, RecvTimeoutError, SyncSender};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use cpal::{FromSample, SampleFormat, SizedSample};

    use super::ChimeKind;

    const COOLDOWN: Duration = Duration::from_millis(600);
    const LIKE_COOLDOWN: Duration = Duration::from_millis(140);
    const IDLE_CLOSE: Duration = Duration::from_secs(5);
    const CHANNEL_CAP: usize = 8;
    const MAX_QUEUE_SAMPLES_MS: u64 = 1_200;

    static LAST_PLAYED: Mutex<Option<Instant>> = Mutex::new(None);
    static LAST_LIKE_PLAYED: Mutex<Option<Instant>> = Mutex::new(None);
    static WORKER: OnceLock<SyncSender<(ChimeKind, f32)>> = OnceLock::new();

    struct ActiveStream {
        _stream: cpal::Stream,
        sample_rate: u32,
        buffer: Arc<Mutex<VecDeque<f32>>>,
        failed: Arc<AtomicBool>,
    }

    /// Decide on idle timeout whether to keep the active stream or drop it so the
    /// next chime reopens a fresh device handle.
    fn should_drop_on_timeout(
        failed: bool,
        cur_buf_len: usize,
        prev_timeout_len: Option<usize>,
    ) -> bool {
        failed || cur_buf_len == 0 || prev_timeout_len == Some(cur_buf_len)
    }

    pub(super) fn play_chime(kind: ChimeKind) {
        let prefs = bae_raid::current_raid_prefs();
        if prefs.mute || !prefs.volume.is_finite() || prefs.volume <= 0.001 {
            return;
        }
        let now = Instant::now();
        let (slot, cooldown) = if kind == ChimeKind::Like {
            (&LAST_LIKE_PLAYED, LIKE_COOLDOWN)
        } else {
            (&LAST_PLAYED, COOLDOWN)
        };
        {
            let mut last = slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(prev) = *last
                && now.duration_since(prev) < cooldown
            {
                return;
            }
            *last = Some(now);
        }
        let sender = WORKER.get_or_init(spawn_worker);
        if let Err(err) = sender.try_send((kind, prefs.volume.clamp(0.0, 1.0))) {
            tracing::warn!("raid chime queue full or disconnected: {err}");
        }
    }

    fn spawn_worker() -> SyncSender<(ChimeKind, f32)> {
        let (tx, rx) = mpsc::sync_channel::<(ChimeKind, f32)>(CHANNEL_CAP);
        if let Err(err) = std::thread::Builder::new()
            .name("bae-raid-chime".into())
            .spawn(move || worker_loop(rx))
        {
            tracing::warn!("failed to spawn raid chime thread: {err}");
        }
        tx
    }

    fn worker_loop(rx: Receiver<(ChimeKind, f32)>) {
        let mut active: Option<ActiveStream> = None;
        let mut last_activity = Instant::now();
        let mut prev_timeout_len: Option<usize> = None;

        loop {
            let first = if let Some(stream) = active.as_ref() {
                if stream.failed.load(Ordering::Acquire) {
                    tracing::warn!("raid chime dropping failed audio stream for reopen");
                    active = None;
                    prev_timeout_len = None;
                    continue;
                }
                let elapsed = last_activity.elapsed();
                if elapsed >= IDLE_CLOSE {
                    let cur_len = stream
                        .buffer
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .len();
                    if should_drop_on_timeout(
                        stream.failed.load(Ordering::Acquire),
                        cur_len,
                        prev_timeout_len,
                    ) {
                        active = None;
                        prev_timeout_len = None;
                    } else {
                        prev_timeout_len = Some(cur_len);
                        last_activity = Instant::now();
                    }
                    continue;
                }
                match rx.recv_timeout(IDLE_CLOSE - elapsed) {
                    Ok(item) => item,
                    Err(RecvTimeoutError::Timeout) => {
                        let cur_len = stream
                            .buffer
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .len();
                        let failed = stream.failed.load(Ordering::Acquire);
                        if should_drop_on_timeout(failed, cur_len, prev_timeout_len) {
                            if failed || cur_len > 0 {
                                tracing::warn!(
                                    "raid chime dropping stalled/failed audio stream (buffered={cur_len})"
                                );
                            }
                            active = None;
                            prev_timeout_len = None;
                        } else {
                            prev_timeout_len = Some(cur_len);
                            last_activity = Instant::now();
                        }
                        continue;
                    }
                    Err(RecvTimeoutError::Disconnected) => break,
                }
            } else {
                match rx.recv() {
                    Ok(item) => item,
                    Err(_) => break,
                }
            };

            let batch = coalesce_batch(first, &rx);
            last_activity = Instant::now();
            prev_timeout_len = None;

            if active
                .as_ref()
                .is_some_and(|s| s.failed.load(Ordering::Acquire))
            {
                tracing::warn!("raid chime reopening failed audio stream before playback");
                active = None;
            }

            if active.is_none() {
                match open_stream() {
                    Ok(stream) => active = Some(stream),
                    Err(err) => {
                        tracing::warn!("raid chime open_stream failed: {err}");
                        continue;
                    }
                }
            }

            if let Some(stream) = active.as_ref() {
                let max_samples = ((u64::from(stream.sample_rate.max(8_000))
                    * MAX_QUEUE_SAMPLES_MS)
                    / 1000) as usize;
                let mut pcm_total = Vec::new();
                for (kind, volume) in batch {
                    let chunk = synthesize(kind, stream.sample_rate, volume);
                    mix_into(&mut pcm_total, &chunk);
                }
                let mut buf = stream.buffer.lock().unwrap_or_else(|e| e.into_inner());
                let new_len = buf.len().saturating_add(pcm_total.len());
                if new_len > max_samples {
                    // Drop oldest tail samples so rapid bursts never replay stale audio.
                    let drop_count = new_len - max_samples;
                    let drain = drop_count.min(buf.len());
                    buf.drain(..drain);
                }
                buf.extend(pcm_total);
                let tail_ms = pcm_duration_ms(buf.len(), stream.sample_rate);
                last_activity = Instant::now() + Duration::from_millis(tail_ms);
            }
        }
    }

    /// Drain all immediately pending chimes and collapse duplicate kinds so bursts stay crisp.
    fn coalesce_batch(
        first: (ChimeKind, f32),
        rx: &Receiver<(ChimeKind, f32)>,
    ) -> Vec<(ChimeKind, f32)> {
        let mut batch = vec![first];
        while let Ok(next) = rx.try_recv() {
            if let Some(slot) = batch.iter_mut().find(|(k, _)| *k == next.0) {
                slot.1 = slot.1.max(next.1);
            } else {
                batch.push(next);
            }
        }
        batch
    }

    fn mix_into(dst: &mut Vec<f32>, src: &[f32]) {
        if dst.len() < src.len() {
            dst.resize(src.len(), 0.0);
        }
        for (out, &sample) in dst.iter_mut().zip(src.iter()) {
            *out = (*out + sample).clamp(-1.0, 1.0);
        }
    }

    fn pcm_duration_ms(len: usize, sample_rate: u32) -> u64 {
        (len as u64).saturating_mul(1000) / u64::from(sample_rate.max(1))
    }

    fn open_default_device_and_config()
    -> Result<(cpal::Device, cpal::SupportedStreamConfig), String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "Audio output device unavailable".to_owned())?;
        // Windows opens "the default device" on a thread of its own pool, and cannot while one
        // of those is a COM single-threaded apartment (`RPC_E_CHANGED_MODE`, #2820). Opening by
        // device id avoids that thread.
        let config_err = match device.default_output_config() {
            Ok(cfg) => return Ok((device, cfg)),
            Err(err) if cfg!(windows) => err.to_string(),
            Err(err) => return Err(err.to_string()),
        };
        let id = device.id().ok();
        let Some(named) = id.and_then(|id| host.device_by_id(&id)) else {
            return Err(config_err);
        };
        let cfg = named.default_output_config().map_err(|e| e.to_string())?;
        Ok((named, cfg))
    }

    fn open_stream() -> Result<ActiveStream, String> {
        let (device, config) = open_default_device_and_config()?;
        let rate = config.sample_rate();
        let buffer = Arc::new(Mutex::new(VecDeque::new()));
        let failed = Arc::new(AtomicBool::new(false));
        let stream = build_chime_stream(
            &device,
            config.sample_format(),
            config.config(),
            Arc::clone(&buffer),
            Arc::clone(&failed),
        )?;

        if let Err(err) = stream.play() {
            if !cfg!(windows) {
                return Err(err.to_string());
            }
            drop(stream);
            let host = cpal::default_host();
            let id = device.id().map_err(|e| e.to_string())?;
            let named = host
                .device_by_id(&id)
                .ok_or_else(|| "Audio output device unavailable by id".to_owned())?;
            let retry_cfg = named.default_output_config().map_err(|e| e.to_string())?;
            let retry_rate = retry_cfg.sample_rate();
            let retry_buffer = Arc::new(Mutex::new(VecDeque::new()));
            let retry_failed = Arc::new(AtomicBool::new(false));
            let retry_stream = build_chime_stream(
                &named,
                retry_cfg.sample_format(),
                retry_cfg.config(),
                Arc::clone(&retry_buffer),
                Arc::clone(&retry_failed),
            )?;
            retry_stream.play().map_err(|e| e.to_string())?;
            tracing::warn!("raid chime recovered via Windows device-id retry ({retry_rate} Hz)");
            return Ok(ActiveStream {
                _stream: retry_stream,
                sample_rate: retry_rate,
                buffer: retry_buffer,
                failed: retry_failed,
            });
        }

        Ok(ActiveStream {
            _stream: stream,
            sample_rate: rate,
            buffer,
            failed,
        })
    }

    fn build_chime_stream(
        device: &cpal::Device,
        format: SampleFormat,
        config: cpal::StreamConfig,
        buffer: Arc<Mutex<VecDeque<f32>>>,
        failed: Arc<AtomicBool>,
    ) -> Result<cpal::Stream, String> {
        macro_rules! build {
            ($t:ty) => {
                make_stream::<$t>(device, config, buffer, failed)
            };
        }
        match format {
            SampleFormat::F32 => build!(f32),
            SampleFormat::I16 => build!(i16),
            SampleFormat::I24 => build!(cpal::I24),
            SampleFormat::U16 => build!(u16),
            SampleFormat::I32 => build!(i32),
            SampleFormat::F64 => build!(f64),
            other => Err(format!("Unsupported output format: {other}")),
        }
    }

    fn make_stream<T: SizedSample + FromSample<f32>>(
        device: &cpal::Device,
        config: cpal::StreamConfig,
        buffer: Arc<Mutex<VecDeque<f32>>>,
        failed: Arc<AtomicBool>,
    ) -> Result<cpal::Stream, String> {
        let channels = usize::from(config.channels.max(1));
        device
            .build_output_stream(
                config,
                move |data: &mut [T], _| {
                    let mut buf = match buffer.try_lock() {
                        Ok(guard) => guard,
                        Err(_) => {
                            let zero = T::from_sample(0.0);
                            data.fill(zero);
                            return;
                        }
                    };
                    for frame in data.chunks_mut(channels) {
                        let s = buf.pop_front().unwrap_or(0.0);
                        let converted = T::from_sample(s);
                        for ch in frame {
                            *ch = converted;
                        }
                    }
                },
                move |err| {
                    failed.store(true, Ordering::Release);
                    tracing::warn!("raid chime output stream error: {err}");
                },
                None,
            )
            .map_err(|e| e.to_string())
    }

    fn synthesize(kind: ChimeKind, sample_rate: u32, volume: f32) -> Vec<f32> {
        let sr = sample_rate.max(8_000) as f32;
        let gain = volume.clamp(0.0, 1.0) * 0.22;
        match kind {
            ChimeKind::Ping => tone_sequence(sr, gain, &[(880.0, 55), (1_174.66, 65)]),
            ChimeKind::Mention => tone_sequence(sr, gain, &[(659.25, 70), (0.0, 20), (987.77, 70)]),
            ChimeKind::ReadyCheck => tone_sequence(sr, gain, &[(587.33, 85), (880.0, 110)]),
            ChimeKind::Summon => {
                tone_sequence(sr, gain, &[(783.99, 65), (987.77, 65), (1_174.66, 85)])
            }
            ChimeKind::AllClear => chord(sr, gain, &[523.25, 659.25, 783.99], 200),
            ChimeKind::MissingPlugin => tone_sequence(sr, gain, &[(392.0, 90), (311.13, 100)]),
            ChimeKind::Like => soft_bubble_pop(sr, gain * 0.48),
        }
    }

    fn soft_bubble_pop(sr: f32, gain: f32) -> Vec<f32> {
        let notes = [(987.77_f32, 30_u32), (1_479.98_f32, 40_u32)];
        let mut out = Vec::new();
        for &(freq, ms) in &notes {
            let count = ((sr * ms as f32) / 1000.0).round() as usize;
            if count == 0 {
                continue;
            }
            for i in 0..count {
                let t = i as f32 / sr;
                let frac = i as f32 / count as f32;
                let attack = (frac / 0.14).min(1.0);
                let decay = (-5.5 * frac).exp();
                let s = (TAU * freq * t).sin() + 0.18 * (TAU * freq * 2.0 * t).sin();
                out.push(s * attack * decay * gain * 0.72);
            }
        }
        out
    }

    fn tone_sequence(sr: f32, gain: f32, notes: &[(f32, u32)]) -> Vec<f32> {
        let mut out = Vec::new();
        for &(freq, ms) in notes {
            let count = ((sr * ms as f32) / 1000.0).round() as usize;
            if count == 0 {
                continue;
            }
            if freq <= 0.0 {
                out.resize(out.len() + count, 0.0);
                continue;
            }
            for i in 0..count {
                let t = i as f32 / sr;
                let frac = i as f32 / count as f32;
                let attack = (frac / 0.08).min(1.0);
                let decay = (-4.5 * frac).exp();
                let s = (TAU * freq * t).sin() + 0.25 * (TAU * freq * 2.0 * t).sin();
                out.push(s * attack * decay * gain * 0.8);
            }
        }
        out
    }

    fn chord(sr: f32, gain: f32, freqs: &[f32], ms: u32) -> Vec<f32> {
        let count = ((sr * ms as f32) / 1000.0).round() as usize;
        let scale = gain / (freqs.len().max(1) as f32);
        (0..count)
            .map(|i| {
                let t = i as f32 / sr;
                let frac = i as f32 / count as f32;
                let attack = (frac / 0.06).min(1.0);
                let decay = (-3.6 * frac).exp();
                let sum: f32 = freqs.iter().map(|f| (TAU * f * t).sin()).sum();
                sum * attack * decay * scale
            })
            .collect()
    }

    #[cfg(test)]
    mod tests {
        use super::should_drop_on_timeout;

        #[test]
        fn timeout_drops_failed_empty_or_stalled_streams_only() {
            assert!(should_drop_on_timeout(false, 0, None));
            assert!(should_drop_on_timeout(true, 1024, None));
            assert!(should_drop_on_timeout(true, 1024, Some(2048)));
            assert!(
                !should_drop_on_timeout(false, 1024, None),
                "first timeout with non-empty buffer waits one cycle to detect progress"
            );
            assert!(
                !should_drop_on_timeout(false, 512, Some(1024)),
                "draining buffer must stay alive"
            );
            assert!(
                should_drop_on_timeout(false, 1024, Some(1024)),
                "stalled non-empty buffer must be dropped so next chime reopens stream"
            );
        }
    }
}
