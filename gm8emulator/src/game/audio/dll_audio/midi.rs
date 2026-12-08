//! MIDI files for the re-implemented audio DLLs (I Wanna Kill The Guy plays some of its music as MIDI files through
//! GMFMODSimple). On Windows, FMOD renders them with Windows' own instruments, which can't be shipped. On Android,
//! the platform's built-in MIDI synthesizer renders them instead: Android's media extractor runs it to turn a MIDI file
//! into PCM. The whole file is rendered into memory on a background thread (see rendered.rs), because the extractor
//! may call into a system process, which the audio thread shouldn't wait for. Elsewhere, MIDI files stay unsupported.

use super::rendered::RenderedData;
use std::sync::Arc;

/// Whether the file is a standard MIDI file (or one wrapped in RIFF, as .rmi files are).
pub fn is_midi(bytes: &[u8]) -> bool {
    bytes.starts_with(b"MThd") || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"RMID")
}

/// Starts rendering a MIDI file. `None` if the platform can't.
#[cfg(target_os = "android")]
pub fn render(bytes: &[u8]) -> Option<Arc<RenderedData>> {
    android::render(bytes)
}

#[cfg(not(target_os = "android"))]
pub fn render(_bytes: &[u8]) -> Option<Arc<RenderedData>> {
    eprintln!("MIDI files are only played on Android");
    None
}

#[cfg(target_os = "android")]
mod android {
    use super::RenderedData;
    use std::{
        ffi::{c_char, c_int, CStr},
        fs::{File, OpenOptions},
        io::Write,
        os::fd::AsRawFd,
        sync::{
            atomic::{AtomicU32, Ordering},
            Arc,
        },
        time::Instant,
    };

    /// At most this many samples are kept (64 MB, over 12 minutes of 22 kHz stereo), in case a file claims to be very
    /// long
    const MAX_SAMPLES: u64 = 32 * 1024 * 1024;

    #[repr(C)]
    struct AMediaExtractor {
        _private: [u8; 0],
    }

    #[repr(C)]
    struct AMediaFormat {
        _private: [u8; 0],
    }

    #[link(name = "mediandk")]
    extern "C" {
        fn AMediaExtractor_new() -> *mut AMediaExtractor;
        fn AMediaExtractor_delete(extractor: *mut AMediaExtractor) -> c_int;
        fn AMediaExtractor_setDataSourceFd(extractor: *mut AMediaExtractor, fd: c_int, offset: i64, length: i64) -> c_int;
        fn AMediaExtractor_getTrackCount(extractor: *mut AMediaExtractor) -> usize;
        fn AMediaExtractor_getTrackFormat(extractor: *mut AMediaExtractor, index: usize) -> *mut AMediaFormat;
        fn AMediaExtractor_selectTrack(extractor: *mut AMediaExtractor, index: usize) -> c_int;
        fn AMediaExtractor_readSampleData(extractor: *mut AMediaExtractor, buffer: *mut u8, capacity: usize) -> isize;
        fn AMediaExtractor_advance(extractor: *mut AMediaExtractor) -> bool;
        fn AMediaFormat_delete(format: *mut AMediaFormat) -> c_int;
        fn AMediaFormat_getInt32(format: *mut AMediaFormat, name: *const c_char, out: *mut i32) -> bool;
        fn AMediaFormat_getInt64(format: *mut AMediaFormat, name: *const c_char, out: *mut i64) -> bool;
        fn AMediaFormat_getString(format: *mut AMediaFormat, name: *const c_char, out: *mut *const c_char) -> bool;
    }

    /// Copies the file to a temporary file (in the app's cache folder, see TMPDIR in android/native) for the extractor
    /// to read. It's deleted as soon as it's open, so it's gone once it's closed. (Android takes the file's size from
    /// the descriptor, which is 0 for shared memory from ASharedMemory; memfd_create might be blocked before Android
    /// 11, and an AMediaDataSource needs Android 9, while the app works from 8.)
    fn temp_file(bytes: &[u8]) -> Option<File> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let name = format!("gm8 midi {} {}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        let mut file = match OpenOptions::new().read(true).write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(e) => {
                eprintln!("MIDI: can't make a temporary file ({})", e);
                return None
            },
        };
        let _ = std::fs::remove_file(&path);
        file.write_all(bytes).ok()?;
        Some(file)
    }

    struct Extractor(*mut AMediaExtractor);

    // Only ever used by one thread at a time
    unsafe impl Send for Extractor {}

    impl Drop for Extractor {
        fn drop(&mut self) {
            unsafe { AMediaExtractor_delete(self.0) };
        }
    }

    /// Sample rate, channel count and length in microseconds of the PCM that the extractor makes of the file
    unsafe fn pcm_format(format: *mut AMediaFormat) -> Result<(u32, u16, i64), String> {
        let key = |name: &'static [u8]| name.as_ptr().cast::<c_char>();
        let mut mime: *const c_char = std::ptr::null();
        if !AMediaFormat_getString(format, key(b"mime\0"), &mut mime) || mime.is_null() {
            return Err("no type".into())
        }
        let mime = CStr::from_ptr(mime).to_string_lossy().into_owned();
        let (mut rate, mut channels, mut duration, mut encoding) = (0i32, 0i32, 0i64, 2i32);
        AMediaFormat_getInt32(format, key(b"sample-rate\0"), &mut rate);
        AMediaFormat_getInt32(format, key(b"channel-count\0"), &mut channels);
        AMediaFormat_getInt64(format, key(b"durationUs\0"), &mut duration);
        // Left out means 16-bit
        AMediaFormat_getInt32(format, key(b"pcm-encoding\0"), &mut encoding);
        if mime != "audio/raw" || rate <= 0 || !(1..=2).contains(&channels) || duration <= 0 || encoding != 2 {
            return Err(format!(
                "{}, {} Hz, {} channels, {} us, encoding {}",
                mime, rate, channels, duration, encoding
            ))
        }
        Ok((rate as u32, channels as u16, duration))
    }

    pub fn render(bytes: &[u8]) -> Option<Arc<RenderedData>> {
        if bytes.is_empty() {
            return None
        }
        let file = temp_file(bytes)?;
        let extractor = unsafe { AMediaExtractor_new() };
        if extractor.is_null() {
            return None
        }
        let extractor = Extractor(extractor);
        unsafe {
            let status = AMediaExtractor_setDataSourceFd(extractor.0, file.as_raw_fd(), 0, bytes.len() as i64);
            if status != 0 || AMediaExtractor_getTrackCount(extractor.0) == 0 {
                eprintln!("MIDI: Android can't read the file (status {})", status);
                return None
            }
            let format = AMediaExtractor_getTrackFormat(extractor.0, 0);
            if format.is_null() {
                return None
            }
            let pcm = pcm_format(format);
            AMediaFormat_delete(format);
            let (rate, channels, duration_us) = match pcm {
                Ok(pcm) => pcm,
                Err(format) => {
                    eprintln!("MIDI: Android gives unexpected audio ({})", format);
                    return None
                },
            };
            if AMediaExtractor_selectTrack(extractor.0, 0) != 0 {
                return None
            }
            let frames = (duration_us as u64).saturating_mul(u64::from(rate)) / 1_000_000;
            let frames = frames.min(MAX_SAMPLES / u64::from(channels));
            let data = Arc::new(RenderedData::new(channels, rate, frames));
            let rendering = data.clone();
            let thread = std::thread::Builder::new().name("gm8 midi".into()).spawn(move || {
                let _file = file;
                let started = Instant::now();
                let mut buffer = vec![0u8; 64 * 1024];
                let mut samples = Vec::with_capacity(buffer.len() / 2);
                let mut peak = 0u16;
                // Stops early once the sound is gone (its last other reference dropped)
                while Arc::strong_count(&rendering) > 1 {
                    let read = AMediaExtractor_readSampleData(extractor.0, buffer.as_mut_ptr(), buffer.len());
                    if read < 0 {
                        break
                    }
                    samples.clear();
                    samples.extend(buffer[..read as usize].chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
                    peak = samples.iter().fold(peak, |peak, s| peak.max(s.unsigned_abs()));
                    if !rendering.push(&samples) || !AMediaExtractor_advance(extractor.0) {
                        break
                    }
                }
                rendering.finish();
                eprintln!(
                    "MIDI: rendered {:.1} s at {} Hz, {} channels in {} ms (loudest sample {})",
                    rendering.total_frames as f64 / f64::from(rendering.sample_rate),
                    rendering.sample_rate,
                    rendering.channels,
                    started.elapsed().as_millis(),
                    peak,
                );
                drop(extractor);
            });
            thread.ok().map(|_| data)
        }
    }
}
