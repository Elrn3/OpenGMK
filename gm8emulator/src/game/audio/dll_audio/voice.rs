//! A playing sound of one of the re-implemented DLLs. The game thread controls it through `VoiceShared`; the audio
//! thread runs it as a udon `Source` in the mixer's external list.

use super::decode::Decoder;
use std::sync::{
    atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering},
    Arc,
};
use udon::source::{ChannelCount, Sample, SampleRate, Source};

const NO_SEEK: u64 = u64::MAX;
/// A loop end past every frame: loops run to the end of the sound
pub const END: u64 = u64::MAX;

/// State shared between the game thread and a voice on the audio thread.
pub struct VoiceShared {
    gain_left: AtomicU32,
    gain_right: AtomicU32,
    /// Playback rate in frames per second
    freq: AtomicU32,
    paused: AtomicBool,
    /// The frame being played
    position: AtomicU64,
    /// A position the game asked for that the voice hasn't moved to yet, or NO_SEEK
    seek: AtomicU64,
    /// After playing the frame at `loop_end` (or the last frame of the sound), playback goes back to `loop_start`
    /// while loops are left
    loop_start: AtomicU64,
    loop_end: AtomicU64,
    /// Loops left: -1 is endless, 0 plays on to the end of the sound
    loop_count: AtomicI64,
    finished: AtomicBool,
}

impl VoiceShared {
    /// A voice that plays once from `position` (see `set_loop` and `set_loop_count` for looping).
    pub fn new(gains: (f32, f32), freq: u32, position: u64) -> Self {
        Self {
            gain_left: AtomicU32::new(gains.0.to_bits()),
            gain_right: AtomicU32::new(gains.1.to_bits()),
            freq: AtomicU32::new(freq),
            paused: AtomicBool::new(false),
            position: AtomicU64::new(position),
            seek: AtomicU64::new(NO_SEEK),
            loop_start: AtomicU64::new(0),
            loop_end: AtomicU64::new(END),
            loop_count: AtomicI64::new(0),
            finished: AtomicBool::new(false),
        }
    }

    /// The frames a loop goes back to and ends after (inclusive; `END` for the end of the sound).
    pub fn set_loop(&self, start: u64, end: u64) {
        self.loop_start.store(start, Ordering::Release);
        self.loop_end.store(end, Ordering::Release);
    }

    pub fn set_loop_count(&self, count: i64) {
        self.loop_count.store(count, Ordering::Release);
    }

    /// Loops left (they're counted down as the voice loops).
    pub fn loop_count(&self) -> i64 {
        self.loop_count.load(Ordering::Acquire)
    }

    /// Uses up a loop if any are left.
    fn take_loop(&self) -> bool {
        let mut left = self.loop_count.load(Ordering::Acquire);
        loop {
            if left <= 0 {
                return left < 0
            }
            match self.loop_count.compare_exchange_weak(left, left - 1, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return true,
                Err(now) => left = now,
            }
        }
    }

    pub fn set_gains(&self, (left, right): (f32, f32)) {
        self.gain_left.store(left.to_bits(), Ordering::Release);
        self.gain_right.store(right.to_bits(), Ordering::Release);
    }

    fn gains(&self) -> (f32, f32) {
        (f32::from_bits(self.gain_left.load(Ordering::Acquire)), f32::from_bits(self.gain_right.load(Ordering::Acquire)))
    }

    pub fn set_freq(&self, freq: u32) {
        self.freq.store(freq, Ordering::Release);
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }

    pub fn seek(&self, position: u64) {
        self.seek.store(position, Ordering::Release);
    }

    /// The frame being played, or the one a seek that's still on its way is going to.
    pub fn position(&self) -> u64 {
        match self.seek.load(Ordering::Acquire) {
            NO_SEEK => self.position.load(Ordering::Acquire),
            target => target,
        }
    }

    /// Whether a one-shot sound played to its end (or the voice went away).
    pub fn finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }
}

#[derive(Clone, Copy)]
struct Frame {
    left: f32,
    right: f32,
    pos: u64,
}

pub struct Voice {
    shared: Arc<VoiceShared>,
    decoder: Decoder,
    in_channels: usize,
    out_channels: ChannelCount,
    out_rate: SampleRate,
    /// Decoded frames and where the next one is in the sound
    buffer: Vec<f32>,
    buffer_off: usize,
    buffer_pos: u64,
    /// Output is interpolated between these two frames, `frac` of the way to `next`
    current: Option<Frame>,
    next: Option<Frame>,
    frac: f64,
    primed: bool,
    /// Gains reached at the end of the last output; changes are ramped over one output buffer
    gains: (f32, f32),
    ended: bool,
}

impl Voice {
    /// Plays a sound from the position in `shared`, writing frames at the given output rate and channel count.
    pub fn new(
        mut decoder: Decoder,
        in_channels: usize,
        shared: Arc<VoiceShared>,
        out_rate: SampleRate,
        out_channels: ChannelCount,
    ) -> Self {
        let gains = shared.gains();
        let start = shared.position.load(Ordering::Acquire);
        if start != 0 {
            decoder.seek(start);
        }
        Self {
            shared,
            decoder,
            in_channels: in_channels.max(1),
            out_channels,
            out_rate,
            buffer: Vec::new(),
            buffer_off: 0,
            buffer_pos: start,
            current: None,
            next: None,
            frac: 0.0,
            primed: false,
            gains,
            ended: false,
        }
    }

    fn next_frame(&mut self) -> Option<Frame> {
        let mut restarted = false;
        loop {
            if let Some(samples) = self.buffer.get(self.buffer_off..self.buffer_off + self.in_channels) {
                // Mono plays on both sides; for more than two channels only the first two are used
                let frame = Frame { left: samples[0], right: samples[samples.len().min(2) - 1], pos: self.buffer_pos };
                self.buffer_off += self.in_channels;
                self.buffer_pos += 1;
                if frame.pos >= self.shared.loop_end.load(Ordering::Acquire) && self.shared.take_loop() {
                    self.jump(self.shared.loop_start.load(Ordering::Acquire));
                }
                return Some(frame)
            }
            self.buffer.clear();
            self.buffer_off = 0;
            if !self.decoder.read(&mut self.buffer) {
                // The end of the sound also ends a loop whose end is past it. Going back without getting a single
                // frame means the loop is empty, so playback ends there.
                if restarted || !self.shared.take_loop() {
                    return None
                }
                restarted = true;
                self.jump(self.shared.loop_start.load(Ordering::Acquire));
            }
        }
    }

    /// Continues from another frame without a break in the interpolation (for loops).
    fn jump(&mut self, pos: u64) {
        self.decoder.seek(pos);
        self.buffer.clear();
        self.buffer_off = 0;
        self.buffer_pos = pos;
    }

    /// Moves to a frame the game asked for.
    fn move_to(&mut self, pos: u64) {
        self.jump(pos);
        self.primed = false;
    }

    fn end(&mut self) {
        self.ended = true;
        self.shared.finished.store(true, Ordering::Release);
    }
}

impl Source for Voice {
    fn channel_count(&self) -> ChannelCount {
        self.out_channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.out_rate
    }

    fn write_samples(&mut self, buffer: &mut [Sample]) -> usize {
        if self.ended {
            return 0
        }
        let seek = self.shared.seek.load(Ordering::Acquire);
        if seek != NO_SEEK {
            self.move_to(seek);
            // The position is updated before the request is cleared, so the game never sees the old one
            self.shared.position.store(seek, Ordering::Release);
            let _ = self.shared.seek.compare_exchange(seek, NO_SEEK, Ordering::AcqRel, Ordering::Acquire);
        }
        if self.shared.paused.load(Ordering::Acquire) {
            buffer.iter_mut().for_each(|x| *x = 0.0);
            return buffer.len()
        }
        if !self.primed {
            self.primed = true;
            self.current = self.next_frame();
            self.next = self.next_frame();
            self.frac = 0.0;
        }

        let out_channels = usize::from(self.out_channels.get());
        let frames = buffer.len() / out_channels;
        let step = f64::from(self.shared.freq.load(Ordering::Acquire)) / f64::from(self.out_rate.get());
        let (from, to) = (self.gains, self.shared.gains());
        let mut written = 0;
        for (i, out) in buffer.chunks_exact_mut(out_channels).enumerate() {
            let Some(current) = self.current else { break };
            let next = self.next.unwrap_or(Frame { left: 0.0, right: 0.0, ..current });
            let t = self.frac as f32;
            let left = current.left + (next.left - current.left) * t;
            let right = current.right + (next.right - current.right) * t;
            let k = (i + 1) as f32 / frames as f32;
            let gain_left = from.0 + (to.0 - from.0) * k;
            let gain_right = from.1 + (to.1 - from.1) * k;
            if out_channels == 1 {
                out[0] = (left * gain_left + right * gain_right) * 0.5;
            } else {
                out[0] = left * gain_left;
                out[1] = right * gain_right;
                out[2..].iter_mut().for_each(|x| *x = 0.0);
            }
            written = i + 1;

            self.frac += step;
            while self.frac >= 1.0 {
                self.frac -= 1.0;
                self.current = self.next;
                if self.current.is_none() {
                    break
                }
                self.next = self.next_frame();
            }
        }
        self.gains = to;

        match self.current {
            Some(current) => {
                self.shared.position.store(current.pos, Ordering::Release);
                buffer.len()
            },
            None => {
                self.end();
                written * out_channels
            },
        }
    }

    fn reset(&mut self) {
        self.move_to(0);
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        // If the mixer drops a voice the game didn't stop, the game should see it as no longer playing
        self.shared.finished.store(true, Ordering::Release);
    }
}
