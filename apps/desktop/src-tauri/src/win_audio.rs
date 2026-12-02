//! Audio on Windows: the microphone, what the computer is playing, and
//! Jelly's voice out. The Mac does these three jobs with AVAudioEngine and
//! a Core Audio tap; here they go through the system's shared audio
//! devices.
//!
//! The arithmetic (downmix, resampling, sample conversion) is plain Rust
//! and is tested on any platform. Only the device code is Windows-only.
//!
//! No echo cancellation here. The Mac gets it from the voice-processing
//! engine; these streams are the raw devices. Callers keep their own
//! "Jelly is speaking, do not listen" guards for that reason.

// On the Mac only the tests use the arithmetic below.
#![cfg_attr(not(windows), allow(dead_code))]

/// Interleaved frames to mono.
///
/// `live_only` averages only the channels that carry signal in this
/// buffer, as the Mac's microphone tap does: a microphone wired to one
/// side of a stereo input would otherwise come out at half volume.
pub fn downmix_into(interleaved: &[f32], channels: usize, live_only: bool, out: &mut Vec<f32>) {
    out.clear();
    let ch = channels.max(1);
    let clean = |v: f32| if v.is_finite() { v } else { 0.0 };
    if ch == 1 {
        out.extend(interleaved.iter().map(|v| clean(*v)));
        return;
    }
    let mut live = [true; 32];
    let mut live_count = ch.min(32);
    if live_only {
        let mut peaks = [0.0f32; 32];
        for frame in interleaved.chunks_exact(ch) {
            for (c, v) in frame.iter().enumerate().take(32) {
                peaks[c] = peaks[c].max(clean(*v).abs());
            }
        }
        live_count = 0;
        for c in 0..ch.min(32) {
            live[c] = peaks[c] > 1e-4;
            if live[c] {
                live_count += 1;
            }
        }
    }
    if live_count == 0 {
        out.resize(interleaved.len() / ch, 0.0);
        return;
    }
    for frame in interleaved.chunks_exact(ch) {
        let mut sum = 0.0f32;
        for (c, v) in frame.iter().enumerate().take(32) {
            if live[c] {
                sum += clean(*v);
            }
        }
        out.push(sum / live_count as f32);
    }
}

/// 16-bit little-endian PCM to float samples.
pub fn pcm16_to_f32(pcm16: &[u8]) -> Vec<f32> {
    pcm16.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect()
}

/// Mono audio from one rate to another, a buffer at a time.
///
/// Going down, each output sample is the average of the input samples it
/// covers: a plain pick folds everything above the new limit back into
/// the speech band as noise (see `meeting_transcribe::wav_from_samples`).
/// Going up, samples are joined by straight lines. State is carried
/// between buffers, so the seams are not audible.
pub struct Resampler {
    /// Input samples per output sample.
    step: f64,
    // Going down: the running average.
    sum: f32,
    count: u32,
    phase: f64,
    // Going up: where the next output falls in the current buffer (-1 is
    // the last sample of the buffer before), and that last sample.
    pos: f64,
    prev: f32,
}

impl Resampler {
    pub fn new(from_rate: f64, to_rate: f64) -> Self {
        let step = if from_rate > 0.0 && to_rate > 0.0 { from_rate / to_rate } else { 1.0 };
        Self { step, sum: 0.0, count: 0, phase: 0.0, pos: 0.0, prev: 0.0 }
    }

    /// Forgets what came before, for audio that does not follow on.
    pub fn reset(&mut self) {
        self.sum = 0.0;
        self.count = 0;
        self.phase = 0.0;
        self.pos = 0.0;
        self.prev = 0.0;
    }

    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if input.is_empty() {
            return;
        }
        if (self.step - 1.0).abs() < 1e-9 {
            out.extend_from_slice(input);
            return;
        }
        if self.step > 1.0 {
            for s in input {
                self.sum += *s;
                self.count += 1;
                self.phase += 1.0;
                if self.phase >= self.step {
                    out.push(self.sum / self.count as f32);
                    self.sum = 0.0;
                    self.count = 0;
                    self.phase -= self.step;
                }
            }
            return;
        }
        let last = (input.len() - 1) as f64;
        while self.pos <= last {
            let i = self.pos.floor();
            let frac = (self.pos - i) as f32;
            let a = if i < 0.0 { self.prev } else { input[i as usize] };
            let b = if i < 0.0 { input[0] } else { input[(i as usize + 1).min(input.len() - 1)] };
            out.push(a + (b - a) * frac);
            self.pos += self.step;
        }
        self.pos -= input.len() as f64;
        self.prev = input[input.len() - 1];
    }
}

#[cfg(windows)]
#[allow(unused_imports)]
pub use device::{Capture, Output, Pending, Source};

#[cfg(windows)]
mod device {
    use super::{downmix_into, pcm16_to_f32, Resampler};
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread::JoinHandle;
    use std::time::Duration;

    /// Which device to listen to.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Source {
        /// The default microphone.
        Microphone,
        /// What the default speakers or headphones are playing.
        Loopback,
    }

    type OnMono = Box<dyn FnMut(&[f32]) + Send + 'static>;

    /// The thread that owns a stream. A stream cannot move between
    /// threads, so it is built, kept and dropped on one of its own.
    struct Owner {
        stop: Arc<AtomicBool>,
        failed: Arc<AtomicBool>,
        thread: Option<JoinHandle<()>>,
    }

    impl Drop for Owner {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// A device that is open and whose rate is known, not yet running.
    /// Two steps because callers build their resampler from the rate
    /// before the first buffer arrives.
    pub struct Pending {
        pub sample_rate: f64,
        pub device_name: String,
        go: mpsc::Sender<OnMono>,
        started: mpsc::Receiver<Result<(), String>>,
        owner: Owner,
    }

    /// A running input stream. Dropping it stops and closes the device.
    pub struct Capture {
        pub sample_rate: f64,
        pub device_name: String,
        owner: Owner,
    }

    impl Capture {
        pub fn open(source: Source) -> Result<Pending, String> {
            let (info_tx, info_rx) = mpsc::channel::<Result<(f64, String), String>>();
            let (go_tx, go_rx) = mpsc::channel::<OnMono>();
            let (started_tx, started_rx) = mpsc::channel::<Result<(), String>>();
            let stop = Arc::new(AtomicBool::new(false));
            let failed = Arc::new(AtomicBool::new(false));
            let (stop_t, failed_t) = (stop.clone(), failed.clone());
            let thread = std::thread::Builder::new()
                .name("jelly-audio-in".into())
                .spawn(move || capture_thread(source, info_tx, go_rx, started_tx, stop_t, failed_t))
                .map_err(|e| e.to_string())?;
            let owner = Owner { stop, failed, thread: Some(thread) };
            match info_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok((sample_rate, device_name))) => Ok(Pending { sample_rate, device_name, go: go_tx, started: started_rx, owner }),
                Ok(Err(e)) => Err(e),
                Err(_) => {
                    // Not joined: a device that hangs must not hang the caller.
                    let mut owner = owner;
                    owner.stop.store(true, Ordering::SeqCst);
                    owner.thread.take();
                    Err("the audio device did not answer".into())
                }
            }
        }

        /// True once the device reported an error (unplugged, or the
        /// default changed under it). The stream gives nothing after that.
        pub fn failed(&self) -> bool {
            self.owner.failed.load(Ordering::SeqCst)
        }
    }

    impl Pending {
        /// Starts the stream. `on_mono` is called on the audio thread with
        /// each buffer as mono float samples at `sample_rate`; it must not
        /// block.
        pub fn start(self, on_mono: impl FnMut(&[f32]) + Send + 'static) -> Result<Capture, String> {
            let Pending { sample_rate, device_name, go, started, owner } = self;
            go.send(Box::new(on_mono)).map_err(|_| "the audio device closed".to_string())?;
            match started.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(())) => Ok(Capture { sample_rate, device_name, owner }),
                Ok(Err(e)) => Err(e),
                Err(_) => {
                    let mut owner = owner;
                    owner.stop.store(true, Ordering::SeqCst);
                    owner.thread.take();
                    Err("the audio device did not start".into())
                }
            }
        }
    }

    fn capture_thread(
        source: Source,
        info_tx: mpsc::Sender<Result<(f64, String), String>>,
        go_rx: mpsc::Receiver<OnMono>,
        started_tx: mpsc::Sender<Result<(), String>>,
        stop: Arc<AtomicBool>,
        failed: Arc<AtomicBool>,
    ) {
        let host = cpal::default_host();
        let device = match source {
            Source::Microphone => host.default_input_device(),
            Source::Loopback => host.default_output_device(),
        };
        let Some(device) = device else {
            let _ = info_tx.send(Err(match source {
                Source::Microphone => "no microphone was found".to_string(),
                Source::Loopback => "no speakers or headphones were found".to_string(),
            }));
            return;
        };
        // Loopback reads the render device in its own mix format.
        let config = match source {
            Source::Microphone => device.default_input_config(),
            Source::Loopback => device.default_output_config(),
        };
        let config = match config {
            Ok(c) => c,
            Err(e) => {
                println!("[win_audio] reading the input format failed: {e}");
                let _ = info_tx.send(Err("the audio device could not be read".into()));
                return;
            }
        };
        let rate = config.sample_rate().0 as f64;
        let channels = config.channels() as usize;
        let name = device.name().unwrap_or_default();
        if info_tx.send(Ok((rate, name))).is_err() {
            return;
        }
        let Ok(mut on_mono) = go_rx.recv() else { return };
        let live_only = source == Source::Microphone;
        let format = config.sample_format();
        let stream_config: cpal::StreamConfig = config.into();
        let failed_cb = failed.clone();
        let on_err = move |e: cpal::StreamError| {
            println!("[win_audio] input stream error: {e}");
            failed_cb.store(true, Ordering::SeqCst);
        };
        let mut scratch: Vec<f32> = Vec::new();
        let mut mono: Vec<f32> = Vec::new();
        let built = match format {
            cpal::SampleFormat::F32 => device.build_input_stream(
                &stream_config,
                move |data: &[f32], _: &cpal::InputCallbackInfo| {
                    downmix_into(data, channels, live_only, &mut mono);
                    on_mono(&mono);
                },
                on_err,
                None,
            ),
            cpal::SampleFormat::I16 => device.build_input_stream(
                &stream_config,
                move |data: &[i16], _: &cpal::InputCallbackInfo| {
                    scratch.clear();
                    scratch.extend(data.iter().map(|s| *s as f32 / 32768.0));
                    downmix_into(&scratch, channels, live_only, &mut mono);
                    on_mono(&mono);
                },
                on_err,
                None,
            ),
            cpal::SampleFormat::U16 => device.build_input_stream(
                &stream_config,
                move |data: &[u16], _: &cpal::InputCallbackInfo| {
                    scratch.clear();
                    scratch.extend(data.iter().map(|s| (*s as f32 - 32768.0) / 32768.0));
                    downmix_into(&scratch, channels, live_only, &mut mono);
                    on_mono(&mono);
                },
                on_err,
                None,
            ),
            other => {
                println!("[win_audio] input sample format not handled: {other:?}");
                let _ = started_tx.send(Err("the audio device uses a format that is not handled".into()));
                return;
            }
        };
        let stream = match built {
            Ok(s) => s,
            Err(e) => {
                println!("[win_audio] opening the input stream failed: {e}");
                let _ = started_tx.send(Err("the audio device could not be opened".into()));
                return;
            }
        };
        if let Err(e) = stream.play() {
            println!("[win_audio] starting the input stream failed: {e}");
            let _ = started_tx.send(Err("the audio device could not be started".into()));
            return;
        }
        let _ = started_tx.send(Ok(()));
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(40));
        }
        drop(stream);
    }

    /// The name of the device the system plays through right now, so a
    /// loopback can tell when the reader switched to headphones.
    pub(super) fn default_output_name() -> Option<String> {
        cpal::default_host().default_output_device().and_then(|d| d.name().ok())
    }

    /// Jelly's voice out: mono PCM in at one rate, played gaplessly on the
    /// default speakers. Dropping it closes the device.
    pub struct Output {
        queue: Arc<Mutex<VecDeque<f32>>>,
        resampler: Mutex<Resampler>,
        rendered: Arc<AtomicU64>,
        owner: Owner,
    }

    impl Output {
        pub fn open(source_rate: f64) -> Result<Self, String> {
            let queue: Arc<Mutex<VecDeque<f32>>> = Arc::new(Mutex::new(VecDeque::new()));
            let rendered = Arc::new(AtomicU64::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let failed = Arc::new(AtomicBool::new(false));
            let (ready_tx, ready_rx) = mpsc::channel::<Result<f64, String>>();
            let (queue_t, rendered_t, stop_t, failed_t) = (queue.clone(), rendered.clone(), stop.clone(), failed.clone());
            let thread = std::thread::Builder::new()
                .name("jelly-audio-out".into())
                .spawn(move || output_thread(queue_t, rendered_t, ready_tx, stop_t, failed_t))
                .map_err(|e| e.to_string())?;
            let owner = Owner { stop, failed, thread: Some(thread) };
            match ready_rx.recv_timeout(Duration::from_secs(5)) {
                Ok(Ok(device_rate)) => Ok(Self { queue, resampler: Mutex::new(Resampler::new(source_rate, device_rate)), rendered, owner }),
                Ok(Err(e)) => Err(e),
                Err(_) => {
                    let mut owner = owner;
                    owner.stop.store(true, Ordering::SeqCst);
                    owner.thread.take();
                    Err("the speakers did not answer".into())
                }
            }
        }

        /// Queues 16-bit mono PCM behind what is already playing. `false`
        /// means the device is gone and a new `Output` is needed.
        pub fn push_pcm16(&self, pcm16: &[u8]) -> bool {
            if self.owner.failed.load(Ordering::SeqCst) {
                return false;
            }
            let samples = pcm16_to_f32(pcm16);
            let mut out = Vec::with_capacity(samples.len() * 2 + 8);
            self.resampler.lock().unwrap_or_else(|e| e.into_inner()).process(&samples, &mut out);
            self.queue.lock().unwrap_or_else(|e| e.into_inner()).extend(out);
            true
        }

        /// Drops everything not yet played: quiet at once.
        pub fn clear(&self) {
            self.queue.lock().unwrap_or_else(|e| e.into_inner()).clear();
            self.resampler.lock().unwrap_or_else(|e| e.into_inner()).reset();
        }

        /// Whether the device has asked for audio at all.
        pub fn rendered(&self) -> bool {
            self.rendered.load(Ordering::Relaxed) > 0
        }
    }

    fn output_thread(
        queue: Arc<Mutex<VecDeque<f32>>>,
        rendered: Arc<AtomicU64>,
        ready_tx: mpsc::Sender<Result<f64, String>>,
        stop: Arc<AtomicBool>,
        failed: Arc<AtomicBool>,
    ) {
        let host = cpal::default_host();
        let Some(device) = host.default_output_device() else {
            let _ = ready_tx.send(Err("no speakers or headphones were found".into()));
            return;
        };
        let config = match device.default_output_config() {
            Ok(c) => c,
            Err(e) => {
                println!("[win_audio] reading the output format failed: {e}");
                let _ = ready_tx.send(Err("the speakers could not be read".into()));
                return;
            }
        };
        let rate = config.sample_rate().0 as f64;
        let channels = (config.channels() as usize).max(1);
        let format = config.sample_format();
        let stream_config: cpal::StreamConfig = config.into();
        let failed_cb = failed.clone();
        let on_err = move |e: cpal::StreamError| {
            println!("[win_audio] output stream error: {e}");
            failed_cb.store(true, Ordering::SeqCst);
        };
        // One mono sample per frame, copied to every channel; silence when
        // the queue runs dry, so the stream never stalls.
        macro_rules! fill {
            ($t:ty, $conv:expr) => {
                device.build_output_stream(
                    &stream_config,
                    move |data: &mut [$t], _: &cpal::OutputCallbackInfo| {
                        let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                        for frame in data.chunks_mut(channels) {
                            let s: f32 = q.pop_front().unwrap_or(0.0).clamp(-1.0, 1.0);
                            let v: $t = $conv(s);
                            for o in frame.iter_mut() {
                                *o = v;
                            }
                        }
                        rendered.fetch_add(1, Ordering::Relaxed);
                    },
                    on_err,
                    None,
                )
            };
        }
        let built = match format {
            cpal::SampleFormat::F32 => fill!(f32, |s: f32| s),
            cpal::SampleFormat::I16 => fill!(i16, |s: f32| (s * 32767.0) as i16),
            cpal::SampleFormat::U16 => fill!(u16, |s: f32| (s * 32767.0 + 32768.0) as u16),
            other => {
                println!("[win_audio] output sample format not handled: {other:?}");
                let _ = ready_tx.send(Err("the speakers use a format that is not handled".into()));
                return;
            }
        };
        let stream = match built {
            Ok(s) => s,
            Err(e) => {
                println!("[win_audio] opening the output stream failed: {e}");
                let _ = ready_tx.send(Err("the speakers could not be opened".into()));
                return;
            }
        };
        if let Err(e) = stream.play() {
            println!("[win_audio] starting the output stream failed: {e}");
            let _ = ready_tx.send(Err("the speakers could not be started".into()));
            return;
        }
        let _ = ready_tx.send(Ok(rate));
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(40));
        }
        drop(stream);
    }
}

#[cfg(windows)]
pub(crate) fn default_output_name() -> Option<String> {
    device::default_output_name()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(rate: f64, hz: f64, n: usize) -> Vec<f32> {
        (0..n).map(|i| (2.0 * std::f64::consts::PI * hz * i as f64 / rate).sin() as f32).collect()
    }

    fn rms(s: &[f32]) -> f32 {
        (s.iter().map(|v| v * v).sum::<f32>() / s.len().max(1) as f32).sqrt()
    }

    #[test]
    fn stereo_becomes_the_average_of_both_sides() {
        let mut out = Vec::new();
        downmix_into(&[1.0, 0.0, 0.5, 0.5, -1.0, 1.0], 2, false, &mut out);
        assert_eq!(out, vec![0.5, 0.5, 0.0]);
    }

    /// A microphone on one side of a stereo input keeps its level.
    #[test]
    fn a_one_sided_microphone_is_not_halved() {
        let mut out = Vec::new();
        downmix_into(&[0.4, 0.0, -0.2, 0.0], 2, true, &mut out);
        assert_eq!(out, vec![0.4, -0.2]);
        downmix_into(&[0.0, 0.0, 0.0, 0.0], 2, true, &mut out);
        assert_eq!(out, vec![0.0, 0.0]);
    }

    #[test]
    fn a_bad_sample_becomes_silence_not_noise() {
        let mut out = Vec::new();
        downmix_into(&[f32::NAN, 0.5], 1, false, &mut out);
        assert_eq!(out, vec![0.0, 0.5]);
    }

    #[test]
    fn pcm16_reads_little_endian() {
        let bytes = [0x00, 0x40, 0x00, 0xC0, 0x00, 0x00];
        assert_eq!(pcm16_to_f32(&bytes), vec![0.5, -0.5, 0.0]);
    }

    #[test]
    fn the_same_rate_passes_straight_through() {
        let mut r = Resampler::new(48_000.0, 48_000.0);
        let mut out = Vec::new();
        r.process(&[0.1, 0.2, 0.3], &mut out);
        assert_eq!(out, vec![0.1, 0.2, 0.3]);
    }

    /// One second in gives one second out, whatever the buffer sizes.
    #[test]
    fn length_follows_the_rates() {
        for (from, to) in [(44_100.0, 48_000.0), (96_000.0, 48_000.0), (24_000.0, 48_000.0), (48_000.0, 16_000.0), (44_100.0, 16_000.0)] {
            let input = tone(from, 440.0, from as usize);
            let mut r = Resampler::new(from, to);
            let mut out = Vec::new();
            for chunk in input.chunks(441) {
                r.process(chunk, &mut out);
            }
            let want = to as i64;
            assert!((out.len() as i64 - want).abs() <= 2, "{from} -> {to}: {} samples, wanted about {want}", out.len());
        }
    }

    /// Chunk boundaries must not be audible: the result is the same
    /// however the input was cut up.
    #[test]
    fn buffer_seams_do_not_change_the_sound() {
        for (from, to) in [(24_000.0, 48_000.0), (44_100.0, 48_000.0), (96_000.0, 48_000.0)] {
            let input = tone(from, 300.0, 4_000);
            let mut whole = Vec::new();
            Resampler::new(from, to).process(&input, &mut whole);
            let mut pieces = Vec::new();
            let mut r = Resampler::new(from, to);
            for chunk in input.chunks(97) {
                r.process(chunk, &mut pieces);
            }
            let n = whole.len().min(pieces.len());
            assert!(whole.len().abs_diff(pieces.len()) <= 2);
            for i in 0..n {
                assert!((whole[i] - pieces[i]).abs() < 1e-4, "{from} -> {to}: sample {i} differs");
            }
        }
    }

    /// A voice-band tone keeps its loudness both up and down.
    #[test]
    fn speech_keeps_its_level() {
        for (from, to) in [(24_000.0, 48_000.0), (44_100.0, 48_000.0), (96_000.0, 48_000.0), (48_000.0, 16_000.0)] {
            let input = tone(from, 300.0, from as usize / 2);
            let mut out = Vec::new();
            Resampler::new(from, to).process(&input, &mut out);
            let (a, b) = (rms(&input), rms(&out));
            assert!((a - b).abs() < 0.05, "{from} -> {to}: level {a} became {b}");
        }
    }

    /// Going down must not fold high sound into the speech band: a tone
    /// above the new limit comes out much quieter, not as a new tone.
    #[test]
    fn going_down_does_not_fold_high_sound_into_speech() {
        let input = tone(96_000.0, 47_000.0, 96_000);
        let mut out = Vec::new();
        Resampler::new(96_000.0, 48_000.0).process(&input, &mut out);
        assert!(rms(&out) < 0.1, "a 47 kHz tone came through at {}", rms(&out));
    }

    #[test]
    fn going_up_starts_from_the_sample_before() {
        let mut r = Resampler::new(1.0, 2.0);
        let mut out = Vec::new();
        r.process(&[0.0, 1.0], &mut out);
        r.process(&[2.0, 3.0], &mut out);
        assert_eq!(out, vec![0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0]);
    }
}
