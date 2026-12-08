//! Sound that's synthesized rather than decoded (MIDI files, see midi.rs). A background thread renders the whole sound
//! into memory, while voices play what has been rendered so far. Rendering is much faster than playing, so playback
//! hardly ever has to wait, and loops and seeking need nothing more than a position.

use std::sync::{
    atomic::{AtomicBool, AtomicI16, AtomicU64, AtomicUsize, Ordering},
    Arc,
};

/// Frames handed out at a time
const CHUNK: u64 = 1024;
/// Silence a voice gets while the frames it's at aren't rendered yet
const WAIT_FRAMES: usize = 256;

pub struct RenderedData {
    pub channels: u16,
    pub sample_rate: u32,
    pub total_frames: u64,
    /// Interleaved samples, all silent until they're rendered
    samples: Box<[AtomicI16]>,
    /// Samples the rendering thread has written
    written: AtomicUsize,
    /// Frames rendered so far
    rendered: AtomicU64,
    /// Whether rendering has ended (any frames it didn't reach stay silent)
    done: AtomicBool,
}

impl RenderedData {
    pub fn new(channels: u16, sample_rate: u32, total_frames: u64) -> Self {
        let channels = channels.max(1);
        let len = usize::try_from(total_frames).unwrap_or(usize::MAX).saturating_mul(usize::from(channels));
        Self {
            channels,
            sample_rate,
            total_frames,
            samples: (0..len).map(|_| AtomicI16::new(0)).collect(),
            written: AtomicUsize::new(0),
            rendered: AtomicU64::new(0),
            done: AtomicBool::new(false),
        }
    }

    /// For the rendering thread: adds interleaved samples after those already there. Returns `false` once every
    /// frame is there (samples past the end are dropped).
    pub fn push(&self, samples: &[i16]) -> bool {
        let start = self.written.load(Ordering::Relaxed);
        let end = start.saturating_add(samples.len()).min(self.samples.len());
        for (slot, &sample) in self.samples[start..end].iter().zip(samples) {
            slot.store(sample, Ordering::Relaxed);
        }
        self.written.store(end, Ordering::Relaxed);
        self.rendered.store((end / usize::from(self.channels)) as u64, Ordering::Release);
        end < self.samples.len()
    }

    /// For the rendering thread: there's nothing more to come.
    pub fn finish(&self) {
        self.done.store(true, Ordering::Release);
    }

    /// Frames that can be played: those rendered so far, or all of them once rendering has ended
    fn available(&self) -> u64 {
        if self.done.load(Ordering::Acquire) {
            self.total_frames
        } else {
            self.rendered.load(Ordering::Acquire)
        }
    }
}

pub struct RenderedDecoder {
    data: Arc<RenderedData>,
    pos: u64,
}

impl RenderedDecoder {
    pub fn new(data: Arc<RenderedData>) -> Self {
        Self { data, pos: 0 }
    }

    pub fn read(&mut self, out: &mut Vec<f32>) -> bool {
        if self.pos >= self.data.total_frames {
            return false
        }
        let channels = usize::from(self.data.channels);
        let available = self.data.available();
        if self.pos >= available {
            // Not rendered yet (just after loading, or if the rendering thread is starved): a little silence while
            // it catches up, after which the sound goes on from where it was
            out.resize(out.len() + WAIT_FRAMES * channels, 0.0);
            return true
        }
        let end = available.min(self.pos + CHUNK);
        let samples = &self.data.samples[self.pos as usize * channels..end as usize * channels];
        out.extend(samples.iter().map(|s| f32::from(s.load(Ordering::Relaxed)) / 32768.0));
        self.pos = end;
        true
    }

    pub fn seek(&mut self, pos: u64) {
        self.pos = pos.min(self.data.total_frames);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(decoder: &mut RenderedDecoder) -> Vec<f32> {
        let mut out = Vec::new();
        while decoder.read(&mut out) {}
        out
    }

    #[test]
    fn plays_what_is_rendered() {
        let data = Arc::new(RenderedData::new(2, 22050, 3));
        let mut decoder = RenderedDecoder::new(data.clone());
        // Nothing rendered yet: silence, and the position stays
        let mut out = Vec::new();
        assert!(decoder.read(&mut out));
        assert_eq!(out.len(), WAIT_FRAMES * 2);
        assert!(out.iter().all(|&s| s == 0.0));
        // One frame and a half: only the whole frame plays
        assert!(data.push(&[16384, -16384, 8192]));
        let mut out = Vec::new();
        assert!(decoder.read(&mut out));
        assert_eq!(out, [0.5, -0.5]);
        // The rest, with more than fits: the extra is dropped
        assert!(!data.push(&[-8192, 1, 2, 3, 4]));
        let mut out = Vec::new();
        assert!(decoder.read(&mut out));
        assert_eq!(out, [0.25, -0.25, 1.0 / 32768.0, 2.0 / 32768.0]);
        assert!(!decoder.read(&mut out));
        // Seeking back
        decoder.seek(1);
        assert_eq!(read_all(&mut decoder).len(), 4);
    }

    #[test]
    fn frames_never_rendered_are_silent() {
        let data = Arc::new(RenderedData::new(1, 22050, 4));
        data.push(&[100]);
        data.finish();
        let out = read_all(&mut RenderedDecoder::new(data));
        assert_eq!(out, [100.0 / 32768.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn rendering_on_another_thread() {
        // No sample of the sound is 0, so the silence that waiting adds can be told apart
        let sound: Vec<i16> = (0..5000).map(|i| (i % 1000 + 1) as i16).collect();
        let data = Arc::new(RenderedData::new(1, 22050, 5000));
        let writer = data.clone();
        let to_write = sound.clone();
        let thread = std::thread::spawn(move || {
            for chunk in to_write.chunks(300) {
                writer.push(chunk);
                std::thread::yield_now();
            }
            writer.finish();
        });
        let out = read_all(&mut RenderedDecoder::new(data));
        thread.join().unwrap();
        // The sound comes out whole and in order, with only silence in between
        let played: Vec<i16> = out.iter().map(|&s| (s * 32768.0) as i16).filter(|&s| s != 0).collect();
        assert_eq!(played, sound);
    }
}
