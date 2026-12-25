//! Sound file decoders for the re-implemented audio DLLs: OGG Vorbis (lewton), WAV and MP3 (rmp3, which the GM8
//! sound code already uses). These decode while playing, so only the file itself is kept in memory (the real DLLs
//! decode a whole OGG into a 16-bit buffer, which would take over 300 MB for some games), and so are MOD and XM files
//! (see tracker.rs). MIDI files are synthesized into memory instead (see midi.rs).

use lewton::{
    audio::{get_decoded_sample_count, read_audio_packet_generic, PreviousWindowRight},
    header::{IdentHeader, SetupHeader},
    inside_ogg::read_headers,
    samples::InterleavedSamples,
};
use ogg::PacketReader;
use rmp3::{RawDecoder, MAX_SAMPLES_PER_FRAME};
use super::{
    midi,
    rendered::{RenderedData, RenderedDecoder},
    tracker::{self, Module, Player},
};
use std::{
    io::{Cursor, SeekFrom},
    sync::Arc,
};

/// A loaded sound file, shared by the game thread and the voices playing it.
#[derive(Clone)]
pub enum SoundData {
    Ogg(Arc<OggData>),
    Wav(Arc<WavData>),
    Mp3(Arc<Mp3Data>),
    Midi(Arc<RenderedData>),
    Tracker(Arc<Module>),
}

impl SoundData {
    /// Recognises the file by its contents (OGG Vorbis, RIFF WAVE, MIDI, MOD, XM or MPEG audio); `None` for anything
    /// else or a broken file.
    pub fn new(bytes: Vec<u8>) -> Option<Self> {
        if bytes.starts_with(b"OggS") {
            OggData::new(bytes.into()).map(|d| Self::Ogg(Arc::new(d)))
        } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
            // Windows also plays ADPCM and GSM WAV files, so those are decoded to PCM first (see adpcm.rs)
            let bytes = crate::game::audio::adpcm::to_pcm_wav(&bytes).unwrap_or(bytes);
            WavData::new(bytes.into()).map(|d| Self::Wav(Arc::new(d)))
        } else if midi::is_midi(&bytes) {
            midi::render(&bytes).map(Self::Midi)
        } else if tracker::is_module(&bytes) {
            Module::new(&bytes).map(Self::Tracker)
        } else if bytes.starts_with(b"ID3") || (bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] & 0xE0 == 0xE0) {
            Mp3Data::new(bytes.into()).map(|d| Self::Mp3(Arc::new(d)))
        } else {
            None
        }
    }

    pub fn channels(&self) -> usize {
        match self {
            Self::Ogg(d) => usize::from(d.ident.audio_channels),
            Self::Wav(d) => usize::from(d.channels),
            Self::Mp3(d) => usize::from(d.channels),
            Self::Midi(d) => usize::from(d.channels),
            Self::Tracker(_) => 2,
        }
    }

    pub fn sample_rate(&self) -> u32 {
        match self {
            Self::Ogg(d) => d.ident.audio_sample_rate,
            Self::Wav(d) => d.sample_rate,
            Self::Mp3(d) => d.sample_rate,
            Self::Midi(d) => d.sample_rate,
            Self::Tracker(_) => tracker::RATE,
        }
    }

    /// Length in frames (one sample for every channel).
    pub fn total_frames(&self) -> u64 {
        match self {
            Self::Ogg(d) => d.total_frames,
            Self::Wav(d) => d.total_frames,
            Self::Mp3(d) => d.total_frames,
            Self::Midi(d) => d.total_frames,
            Self::Tracker(d) => d.total_frames,
        }
    }

    /// The frame that the sound goes on from when it's repeated: songs can say where that is.
    pub fn loop_start(&self) -> u64 {
        match self {
            Self::Tracker(d) => d.loop_start,
            _ => 0,
        }
    }

    /// Bytes per frame in the units supersound.dll uses for positions and lengths: 16-bit samples for OGG (what it
    /// decodes to), the file's own format for WAV.
    pub fn block_align(&self) -> u64 {
        match self {
            Self::Ogg(d) => u64::from(d.ident.audio_channels) * 2,
            Self::Wav(d) => u64::from(d.block_align),
            Self::Mp3(d) => u64::from(d.channels) * 2,
            Self::Midi(d) => u64::from(d.channels) * 2,
            Self::Tracker(_) => 4,
        }
    }

    /// A decoder positioned at the start of the sound.
    pub fn decoder(&self) -> Decoder {
        match self {
            Self::Ogg(d) => Decoder::Ogg(OggDecoder::new(d.clone())),
            Self::Wav(d) => Decoder::Wav(WavDecoder { data: d.clone(), pos: 0 }),
            Self::Mp3(d) => Decoder::Mp3(Mp3Decoder::new(d.clone())),
            Self::Midi(d) => Decoder::Midi(RenderedDecoder::new(d.clone())),
            Self::Tracker(d) => Decoder::Tracker(Player::new(d.clone())),
        }
    }
}

pub enum Decoder {
    Ogg(OggDecoder),
    Wav(WavDecoder),
    Mp3(Mp3Decoder),
    Midi(RenderedDecoder),
    Tracker(Player),
}

impl Decoder {
    /// Appends the next frames (interleaved samples) to `out` and returns `true`, or returns `false` and appends
    /// nothing at the end of the sound.
    pub fn read(&mut self, out: &mut Vec<f32>) -> bool {
        match self {
            Self::Ogg(d) => d.read(out),
            Self::Wav(d) => d.read(out),
            Self::Mp3(d) => d.read(out),
            Self::Midi(d) => d.read(out),
            Self::Tracker(d) => d.read(out),
        }
    }

    /// Makes the next `read` start at frame `pos`.
    pub fn seek(&mut self, pos: u64) {
        match self {
            Self::Ogg(d) => d.seek(pos),
            Self::Wav(d) => d.pos = pos.min(d.data.total_frames),
            Self::Mp3(d) => d.seek(pos),
            Self::Midi(d) => d.seek(pos),
            Self::Tracker(d) => d.seek(pos),
        }
    }
}

/// Reads the Ogg page headers directly to find where the audio starts and where each page ends in the stream.
/// Returns the offset of the first audio page and, for every audio page of the stream that completes a packet,
/// its offset and granule position (the stream position at the end of the last packet completed on it).
fn scan_pages(bytes: &[u8], serial: u32) -> (u64, Vec<(u64, u64)>) {
    let mut pages = Vec::new();
    let mut audio_start = None;
    let mut packets_done = 0usize;
    let mut pos = 0usize;
    while pos + 27 <= bytes.len() {
        if &bytes[pos..pos + 4] != b"OggS" {
            // Damaged data: look for the next page
            match bytes[pos + 1..].windows(4).position(|w| w == b"OggS") {
                Some(skip) => {
                    pos += 1 + skip;
                    continue
                },
                None => break,
            }
        }
        let header = &bytes[pos..pos + 27];
        let granule = u64::from_le_bytes(header[6..14].try_into().unwrap());
        let page_serial = u32::from_le_bytes(header[14..18].try_into().unwrap());
        let segment_count = usize::from(header[26]);
        let Some(segments) = bytes.get(pos + 27..pos + 27 + segment_count) else { break };
        let body: usize = segments.iter().map(|&s| usize::from(s)).sum();
        let end = pos + 27 + segment_count + body;
        if end > bytes.len() {
            break
        }
        if page_serial == serial {
            let completed = segments.iter().filter(|&&s| s < 255).count();
            match audio_start {
                None => {
                    packets_done += completed;
                    if packets_done >= 3 {
                        // The three header packets are done. Audio has to start on a new page, but in case it
                        // doesn't, start reading from this page (the setup header is then skipped as a bad packet).
                        audio_start = Some(if packets_done == 3 && segments.last().map_or(true, |&s| s < 255) {
                            end as u64
                        } else {
                            pos as u64
                        });
                    }
                },
                // A granule position of -1 means no packet ends on the page
                Some(_) if completed > 0 && granule != u64::MAX => {
                    if pages.last().map_or(true, |&(_, g)| granule >= g) {
                        pages.push((pos as u64, granule));
                    }
                },
                Some(_) => (),
            }
        }
        pos = end;
    }
    (audio_start.unwrap_or(bytes.len() as u64), pages)
}

// About positions: by the Vorbis spec, decoding packet k gives the frames between the middles of the windows of
// packets k-1 and k, so a page's granule position is the middle of the window of the last packet completed on it.
// lewton gives a long block that is followed by a short one (long_block - short_block) / 4 frames early: they come
// with that packet instead of the next one. Its output is still contiguous and the same overall, but a page's
// granule position can be that much behind what lewton has given so far. Positions are therefore counted the
// spec's way, and each packet's output is placed with that correction.

pub struct OggData {
    bytes: Arc<[u8]>,
    ident: IdentHeader,
    setup: SetupHeader,
    serial: u32,
    audio_start: u64,
    /// (offset, granule position at its end) of every audio page that completes a packet
    pages: Vec<(u64, u64)>,
    /// Granule position of the middle of the first audio packet's window, where the stream's output starts
    first_granule: i64,
    /// Position 0 is this granule position (granule positions below 0 are cut, as the spec says)
    origin: u64,
    total_frames: u64,
}

impl OggData {
    fn new(bytes: Arc<[u8]>) -> Option<Self> {
        let mut reader = PacketReader::new(Cursor::new(bytes.clone()));
        let ((ident, _comments, setup), serial) = read_headers(&mut reader).ok()?;
        if ident.audio_channels == 0 || ident.audio_sample_rate == 0 || ident.blocksize_0 > ident.blocksize_1 {
            return None
        }
        let (audio_start, pages) = scan_pages(&bytes, serial);
        let mut data =
            Self { bytes, ident, setup, serial, audio_start, pages, first_granule: 0, origin: 0, total_frames: 0 };

        // The first audio page's granule position minus what the packets on it give after the first one, which
        // only primes the decoder. This is normally 0. Files without usable granule positions are measured packet
        // by packet instead.
        let mut reader = data.reader_at(audio_start);
        let mut previous: Option<bool> = None;
        let mut frames = 0i64;
        let mut first_granule = None;
        let mut errors = 0;
        loop {
            let packet = match reader.read_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(_) => {
                    errors += 1;
                    if errors > 32 {
                        break
                    }
                    let _ = reader.seek_bytes(SeekFrom::Current(0));
                    continue
                },
            };
            if packet.stream_serial() != serial {
                continue
            }
            let Some(long) = data.is_long(&packet.data) else { continue };
            if let Some(previous_long) = previous {
                frames += data.spec_frames(previous_long, long);
            }
            previous = Some(long);
            if !data.pages.is_empty() && packet.last_in_page() && packet.absgp_page() != u64::MAX {
                first_granule = Some(packet.absgp_page() as i64 - frames);
                break
            }
        }
        match (first_granule, data.pages.last()) {
            (Some(first), Some(&(_, last))) => {
                data.first_granule = first;
                data.origin = first.max(0) as u64;
                data.total_frames = last.saturating_sub(data.origin);
            },
            _ => {
                data.pages.clear();
                data.total_frames = frames.max(0) as u64;
            },
        }
        Some(data)
    }

    fn reader_at(&self, offset: u64) -> PacketReader<Cursor<Arc<[u8]>>> {
        let mut reader = PacketReader::new(Cursor::new(self.bytes.clone()));
        // Seeking also makes the reader tolerate a packet continued from a page it hasn't seen
        let _ = reader.seek_bytes(SeekFrom::Start(offset));
        reader
    }

    fn block(&self, long: bool) -> i64 {
        1 << if long { self.ident.blocksize_1 } else { self.ident.blocksize_0 }
    }

    /// Whether an audio packet uses a long block, `None` if it isn't an audio packet. A short block always gives
    /// half its size; a long one gives more whatever its neighbours are.
    fn is_long(&self, packet: &[u8]) -> Option<bool> {
        let count = get_decoded_sample_count(&self.ident, &self.setup, packet).ok()? as i64;
        Some(count != self.block(false) / 2)
    }

    /// Frames a packet gives by the spec, from the block sizes of the packet before it and its own.
    fn spec_frames(&self, previous_long: bool, long: bool) -> i64 {
        (self.block(previous_long) + self.block(long)) / 4
    }

    /// How early lewton gives frames for a long block followed by a short one.
    fn early_frames(&self, previous_long: bool, long: bool) -> i64 {
        if previous_long && !long { (self.block(true) - self.block(false)) / 4 } else { 0 }
    }
}

#[derive(Clone, Copy)]
enum Position {
    /// At the start of the stream: the next packet only primes the decoder, and the middle of its window is this
    /// granule position.
    Start(i64),
    /// After a seek: not known until a page ends.
    Unknown,
    /// Granule position of the middle of the last decoded packet's window, and whether it was a long block.
    After { granule: i64, long: bool },
}

pub struct OggDecoder {
    data: Arc<OggData>,
    reader: PacketReader<Cursor<Arc<[u8]>>>,
    pwr: PreviousWindowRight,
    position: Position,
    /// Position of the next frame `read` gives
    out_pos: u64,
    ended: bool,
}

impl OggDecoder {
    fn new(data: Arc<OggData>) -> Self {
        let reader = data.reader_at(data.audio_start);
        let mut decoder =
            Self { data, reader, pwr: PreviousWindowRight::new(), position: Position::Unknown, out_pos: 0, ended: false };
        decoder.restart(0);
        decoder
    }

    /// Decodes from the start of the stream, throwing away everything before `start`.
    fn restart(&mut self, start: u64) {
        let _ = self.reader.seek_bytes(SeekFrom::Start(self.data.audio_start));
        self.pwr = PreviousWindowRight::new();
        self.position = Position::Start(self.data.first_granule);
        self.out_pos = start;
        self.ended = start >= self.data.total_frames;
    }

    fn seek(&mut self, pos: u64) {
        // Start at the last page that ends far enough before the target. Its packets are decoded only to prime
        // the decoder and to learn the exact position from the page's granule position; the target is reached
        // from there.
        let early = self.data.early_frames(true, false) as u64;
        let target = pos + self.data.origin;
        let index = self.data.pages.partition_point(|&(_, granule)| granule + early <= target);
        if index == 0 {
            self.restart(pos);
            return
        }
        let _ = self.reader.seek_bytes(SeekFrom::Start(self.data.pages[index - 1].0));
        self.pwr = PreviousWindowRight::new();
        self.position = Position::Unknown;
        self.out_pos = pos;
        self.ended = pos >= self.data.total_frames;
    }

    fn read(&mut self, out: &mut Vec<f32>) -> bool {
        let mut errors = 0;
        while !self.ended {
            let packet = match self.reader.read_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(_) => {
                    // A damaged page: carry on with the next one
                    errors += 1;
                    if errors > 32 {
                        break
                    }
                    let _ = self.reader.seek_bytes(SeekFrom::Current(0));
                    continue
                },
            };
            if packet.stream_serial() != self.data.serial {
                continue
            }
            let Some(long) = self.data.is_long(&packet.data) else { continue };
            let samples = match read_audio_packet_generic::<InterleavedSamples<f32>>(
                &self.data.ident,
                &self.data.setup,
                &packet.data,
                &mut self.pwr,
            ) {
                Ok(decoded) => decoded.samples,
                Err(_) => continue,
            };
            match self.position {
                Position::Start(granule) => self.position = Position::After { granule, long },
                Position::Unknown if packet.last_in_page() && packet.absgp_page() != u64::MAX => {
                    let granule = packet.absgp_page() as i64;
                    let early = self.data.early_frames(true, false);
                    if granule + early - self.data.origin as i64 > self.out_pos as i64 {
                        // Went past the target (a page whose packets all started on the page before): do it the
                        // slow way
                        let start = self.out_pos;
                        self.restart(start);
                    } else {
                        self.position = Position::After { granule, long };
                    }
                },
                Position::Unknown => (),
                Position::After { granule, long: previous_long } => {
                    let start = granule + self.data.early_frames(previous_long, long);
                    self.position =
                        Position::After { granule: granule + self.data.spec_frames(previous_long, long), long };
                    if self.emit(&samples, start - self.data.origin as i64, out) {
                        return true
                    }
                },
            }
        }
        self.ended = true;
        false
    }

    /// Appends the part of `samples` (decoded frames starting at position `pos`) from `out_pos` to the end of the
    /// sound. A gap before them is filled with silence: lewton leaves out the early frames of the stream's first
    /// packet, which only primes it. Returns whether anything was appended.
    fn emit(&mut self, samples: &[f32], pos: i64, out: &mut Vec<f32>) -> bool {
        let channels = usize::from(self.data.ident.audio_channels);
        let total = self.data.total_frames as i64;
        let end = (pos + (samples.len() / channels) as i64).min(total);
        let before = out.len();
        if pos > self.out_pos as i64 {
            let gap_end = pos.min(total);
            out.resize(out.len() + (gap_end - self.out_pos as i64) as usize * channels, 0.0);
            self.out_pos = gap_end as u64;
        }
        let from = pos.max(self.out_pos as i64);
        if end > from {
            out.extend_from_slice(&samples[(from - pos) as usize * channels..(end - pos) as usize * channels]);
            self.out_pos = end as u64;
        }
        if self.out_pos >= self.data.total_frames {
            self.ended = true;
        }
        out.len() > before
    }
}

#[derive(Clone, Copy)]
enum WavFormat {
    U8,
    I16,
    I24,
    I32,
    F32,
    F64,
}

pub struct WavData {
    bytes: Arc<[u8]>,
    data_start: usize,
    format: WavFormat,
    channels: u16,
    sample_rate: u32,
    block_align: u16,
    total_frames: u64,
}

impl WavData {
    fn new(bytes: Arc<[u8]>) -> Option<Self> {
        let u16_at = |p: usize| bytes.get(p..p + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        let u32_at = |p: usize| bytes.get(p..p + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let (mut fmt, mut data) = (None, None);
        let mut pos = 12usize;
        while let (Some(id), Some(size)) = (bytes.get(pos..pos + 4), u32_at(pos + 4)) {
            let body = pos + 8;
            let end = body.saturating_add(size as usize).min(bytes.len());
            match id {
                b"fmt " => fmt = Some((body, end)),
                b"data" => data = Some((body, end)),
                _ => (),
            }
            // Chunks are padded to an even size
            pos = body.saturating_add(size as usize).saturating_add(size as usize & 1);
        }
        let ((fmt, fmt_end), (data_start, data_end)) = (fmt?, data?);
        let mut tag = u16_at(fmt)?;
        let channels = u16_at(fmt + 2)?;
        let sample_rate = u32_at(fmt + 4)?;
        let block_align = u16_at(fmt + 12)?;
        let bits = u16_at(fmt + 14)?;
        if tag == 0xFFFE && fmt_end >= fmt + 26 {
            // WAVE_FORMAT_EXTENSIBLE: the real format is at the start of the sub-format GUID
            tag = u16_at(fmt + 24)?;
        }
        let format = match (tag, bits) {
            (1, 8) => WavFormat::U8,
            (1, 16) => WavFormat::I16,
            (1, 24) => WavFormat::I24,
            (1, 32) => WavFormat::I32,
            (3, 32) => WavFormat::F32,
            (3, 64) => WavFormat::F64,
            _ => return None,
        };
        let min_align = channels.checked_mul(bits / 8)?;
        if channels == 0 || sample_rate == 0 || block_align < min_align {
            return None
        }
        let total_frames = ((data_end - data_start) / usize::from(block_align)) as u64;
        Some(Self { bytes, data_start, format, channels, sample_rate, block_align, total_frames })
    }

    fn sample(&self, offset: usize) -> f32 {
        let b = &self.bytes[offset..];
        match self.format {
            WavFormat::U8 => (f32::from(b[0]) - 128.0) / 128.0,
            WavFormat::I16 => f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0,
            WavFormat::I24 => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8388608.0,
            WavFormat::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2147483648.0,
            WavFormat::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            WavFormat::F64 => f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f32,
        }
    }
}

pub struct WavDecoder {
    data: Arc<WavData>,
    pos: u64,
}

impl WavDecoder {
    fn read(&mut self, out: &mut Vec<f32>) -> bool {
        let data = &self.data;
        let frames = (data.total_frames - self.pos).min(4096);
        if frames == 0 {
            return false
        }
        let bytes_per_sample = match data.format {
            WavFormat::U8 => 1,
            WavFormat::I16 => 2,
            WavFormat::I24 => 3,
            WavFormat::I32 | WavFormat::F32 => 4,
            WavFormat::F64 => 8,
        };
        out.reserve(frames as usize * usize::from(data.channels));
        for frame in self.pos..self.pos + frames {
            let offset = data.data_start + frame as usize * usize::from(data.block_align);
            for channel in 0..usize::from(data.channels) {
                out.push(data.sample(offset + channel * bytes_per_sample));
            }
        }
        self.pos += frames;
        true
    }
}

/// MPEG audio frames the decoder starts before the one it seeks to, so the bit reservoir (up to 511 bytes of
/// earlier frames) is filled again by the time it gets there.
const MP3_PREROLL: usize = 8;

pub struct Mp3Data {
    bytes: Arc<[u8]>,
    channels: u16,
    sample_rate: u32,
    /// Byte offset and first frame (sample position) of every MPEG frame the sound is made of
    frames: Vec<(usize, u64)>,
    total_frames: u64,
}

impl Mp3Data {
    /// Indexes the MPEG frames without decoding them. The first audio frame decides the channel count and rate; frames
    /// with another channel count are left out.
    fn new(bytes: Arc<[u8]>) -> Option<Self> {
        let mut raw = RawDecoder::new();
        let mut format = None;
        let mut frames = Vec::new();
        let mut total = 0u64;
        let mut offset = 0usize;
        while let Some((frame, len)) = raw.peek(&bytes[offset..]) {
            if let rmp3::Frame::Audio(audio) = frame {
                let (channels, _) = *format.get_or_insert((audio.channels(), audio.sample_rate()));
                if audio.channels() == channels && audio.sample_count() > 0 {
                    frames.push((offset, total));
                    total += audio.sample_count() as u64;
                }
            }
            if len == 0 {
                break
            }
            offset += len;
        }
        let (channels, sample_rate) = format?;
        if frames.is_empty() || channels == 0 || sample_rate == 0 {
            return None
        }
        Some(Self { bytes, channels, sample_rate, frames, total_frames: total })
    }
}

pub struct Mp3Decoder {
    data: Arc<Mp3Data>,
    raw: RawDecoder,
    pcm: Box<[f32; MAX_SAMPLES_PER_FRAME]>,
    /// Index of the next MPEG frame to decode
    index: usize,
    /// Output before this position is thrown away (after a seek)
    skip_to: u64,
}

impl Mp3Decoder {
    fn new(data: Arc<Mp3Data>) -> Self {
        Self { data, raw: RawDecoder::new(), pcm: Box::new([0.0; MAX_SAMPLES_PER_FRAME]), index: 0, skip_to: 0 }
    }

    fn seek(&mut self, pos: u64) {
        let frames = &self.data.frames;
        let target = frames.partition_point(|&(_, first)| first <= pos).saturating_sub(1);
        self.raw = RawDecoder::new();
        self.index = if pos >= self.data.total_frames { frames.len() } else { target.saturating_sub(MP3_PREROLL) };
        self.skip_to = pos;
    }

    fn read(&mut self, out: &mut Vec<f32>) -> bool {
        let data = &self.data;
        let channels = usize::from(data.channels);
        while let Some(&(offset, first)) = data.frames.get(self.index) {
            let end = data.frames.get(self.index + 1).map_or(data.total_frames, |&(_, next)| next);
            let count = (end - first) as usize;
            self.index += 1;
            let decoded = match self.raw.next(&data.bytes[offset..], &mut self.pcm) {
                Some((rmp3::Frame::Audio(audio), _)) if audio.channels() == data.channels => audio.samples(),
                // A frame that can't be decoded yet (its bit reservoir is missing) gives nothing
                _ => &[],
            };
            if end <= self.skip_to {
                continue
            }
            // Every frame gives exactly its share of the timeline, so positions stay right whatever was decoded
            let from = self.skip_to.saturating_sub(first) as usize * channels;
            let wanted = count * channels;
            let start = out.len();
            out.extend_from_slice(decoded.get(from..wanted.min(decoded.len())).unwrap_or(&[]));
            out.resize(start + (wanted - from), 0.0);
            return true
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 16-bit stereo WAV with `frames` frames where the left sample is the frame number and the right one its
    /// negative.
    fn test_wav(frames: u16) -> Vec<u8> {
        let mut data = Vec::new();
        for i in 0..frames {
            data.extend_from_slice(&(i as i16).to_le_bytes());
            data.extend_from_slice(&(-(i as i16)).to_le_bytes());
        }
        let mut file = b"RIFF\0\0\0\0WAVE".to_vec();
        file.extend_from_slice(b"fmt \x10\0\0\0");
        file.extend_from_slice(&1u16.to_le_bytes()); // PCM
        file.extend_from_slice(&2u16.to_le_bytes()); // channels
        file.extend_from_slice(&22050u32.to_le_bytes());
        file.extend_from_slice(&(22050u32 * 4).to_le_bytes());
        file.extend_from_slice(&4u16.to_le_bytes()); // block align
        file.extend_from_slice(&16u16.to_le_bytes()); // bits
        file.extend_from_slice(b"LIST\x03\0\0\0abc\0"); // odd-sized chunk with padding
        file.extend_from_slice(b"data");
        file.extend_from_slice(&(data.len() as u32).to_le_bytes());
        file.extend_from_slice(&data);
        file
    }

    #[test]
    fn wav_reads_and_seeks() {
        let sound = SoundData::new(test_wav(5000)).expect("valid wav");
        assert_eq!((sound.channels(), sound.sample_rate(), sound.total_frames(), sound.block_align()), (2, 22050, 5000, 4));
        let mut decoder = sound.decoder();
        let mut out = Vec::new();
        while decoder.read(&mut out) {}
        assert_eq!(out.len(), 10000);
        assert_eq!((out[2 * 1234], out[2 * 1234 + 1]), (1234.0 / 32768.0, -1234.0 / 32768.0));
        decoder.seek(4999);
        out.clear();
        assert!(decoder.read(&mut out));
        assert_eq!(out, vec![4999.0 / 32768.0, -4999.0 / 32768.0]);
        assert!(!decoder.read(&mut out));
    }

    #[test]
    fn rejects_other_files() {
        assert!(SoundData::new(b"ID3\x03 not an ogg or wav".to_vec()).is_none());
        assert!(SoundData::new(b"OggS broken".to_vec()).is_none());
        assert!(SoundData::new(Vec::new()).is_none());
    }

    /// Checks OGG decoding against real files when they're present (they belong to a game's author and are never
    /// part of this repository). Set GM8_TEST_OGG to a folder of .ogg files to run it.
    #[test]
    fn ogg_seek_matches_sequential_decode() {
        let Some(dir) = std::env::var_os("GM8_TEST_OGG") else { return };
        let mut checked = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().map_or(true, |e| !e.eq_ignore_ascii_case("ogg")) {
                continue
            }
            let Some(sound) = SoundData::new(std::fs::read(&path).unwrap()) else {
                panic!("{} didn't load", path.display())
            };
            let SoundData::Ogg(data) = &sound else { unreachable!() };
            let channels = sound.channels();
            let mut decoder = sound.decoder();
            let mut all = Vec::new();
            while decoder.read(&mut all) {}
            assert_eq!(all.len() as u64, sound.total_frames() * channels as u64, "{}", path.display());
            let total = sound.total_frames();

            // Some fixed spots, and around the granule positions of a spread of pages (where lewton's early frames
            // matter)
            let mut positions = vec![0, 1, 1000, 4095, 4096, 50_000, total / 3, total / 2 + 7, total.saturating_sub(5000)];
            positions.push(total.saturating_sub(1));
            for &(_, granule) in data.pages.iter().step_by((data.pages.len() / 40).max(1)) {
                let at = granule.saturating_sub(data.origin);
                positions.extend([at.saturating_sub(1), at, at + 1, at + 447, at + 448, at + 449, at + 1500]);
            }
            for &pos in &positions {
                if pos >= total {
                    continue
                }
                decoder.seek(pos);
                let mut part = Vec::new();
                while part.len() < 3000 * channels && decoder.read(&mut part) {}
                let want = &all[pos as usize * channels..];
                let n = part.len().min(want.len()).min(3000 * channels);
                assert!(n > 0, "{} at {}", path.display(), pos);
                for i in 0..n {
                    assert!(
                        (part[i] - want[i]).abs() < 1e-4,
                        "{} at {} sample {}: {} vs {}",
                        path.display(),
                        pos,
                        i,
                        part[i],
                        want[i]
                    );
                }
            }
            println!(
                "{}: {} frames, {} Hz, {} ch, first granule {}, {} seeks: ok",
                path.display(),
                total,
                sound.sample_rate(),
                channels,
                data.first_granule,
                positions.len()
            );
            checked += 1;
        }
        assert!(checked > 0);
    }

    /// Checks MP3 decoding the same way when GM8_TEST_MP3 names a folder of .mp3 files.
    #[test]
    fn mp3_seek_matches_sequential_decode() {
        let Some(dir) = std::env::var_os("GM8_TEST_MP3") else { return };
        let mut checked = 0;
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().map_or(true, |e| !e.eq_ignore_ascii_case("mp3")) {
                continue
            }
            let Some(sound) = SoundData::new(std::fs::read(&path).unwrap()) else {
                panic!("{} didn't load", path.display())
            };
            let SoundData::Mp3(data) = &sound else { panic!("{} isn't read as MP3", path.display()) };
            let channels = sound.channels();
            let total = sound.total_frames();
            let mut decoder = sound.decoder();
            let mut all = Vec::new();
            while decoder.read(&mut all) {}
            assert_eq!(all.len() as u64, total * channels as u64, "{}", path.display());
            assert!(all.iter().any(|&x| x.abs() > 0.01), "{} decodes to silence", path.display());

            let mut positions = vec![0, 1, 575, 576, 1151, 1152, 5000, total / 3, total / 2 + 7];
            positions.push(total.saturating_sub(1));
            for &(_, first) in data.frames.iter().step_by((data.frames.len() / 40).max(1)) {
                positions.extend([first.saturating_sub(1), first, first + 1, first + 700]);
            }
            for &pos in &positions {
                if pos >= total {
                    continue
                }
                decoder.seek(pos);
                let mut part = Vec::new();
                while part.len() < 3000 * channels && decoder.read(&mut part) {}
                let want = &all[pos as usize * channels..];
                let n = part.len().min(want.len()).min(3000 * channels);
                assert!(n > 0, "{} at {}", path.display(), pos);
                for i in 0..n {
                    assert!((part[i] - want[i]).abs() < 1e-4, "{} at {} sample {}", path.display(), pos, i);
                }
            }
            println!(
                "{}: {} frames, {} Hz, {} ch, {} seeks: ok",
                path.display(),
                total,
                sound.sample_rate(),
                channels,
                positions.len()
            );
            checked += 1;
        }
        assert!(checked > 0);
    }
}
