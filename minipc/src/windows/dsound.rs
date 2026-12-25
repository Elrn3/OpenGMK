//! DirectSound: buffers that play while the program fills them.
//!
//! GameMaker mixes all of its sounds itself, into one buffer that plays over and over. A thread of it writes the next
//! part whenever a position in the buffer was reached. Where the buffer is playing goes by the PC's clock, and what the
//! program writes goes to the front end, in the order in which it's written.

use super::{com::Kind, com::NO_INTERFACE, functions, host::SoundFormat, Pc, Reply};
use std::collections::BTreeMap;

const OK: u32 = 0;
const INVALID_PARAMETER: u32 = 0x8007_0057;
const NO_DRIVER: u32 = 0x8878_0078;

const PRIMARY: u32 = 1;
const PLAYING: u32 = 1;
const LOOPING: u32 = 4;

const SECOND: u128 = 1_000_000_000;

struct Buffer {
    memory: u32,
    size: u32,
    flags: u32,
    /// The format as the program gave it
    header: [u8; 18],
    format: SoundFormat,
    /// Bytes for one sample of all channels
    block: u32,
    /// When it started, if it's playing, and whether it starts again at its end
    since: Option<u64>,
    looping: bool,
    /// Where it started, or where it's now if it's not playing
    start: u32,
    /// How many bytes have played for which events were signaled
    passed: u64,
    /// Positions, and the events to signal once they're reached
    events: Vec<(u32, u32)>,
    /// The object that takes those
    notify: u32,
    volume: u32,
    pan: u32,
}

#[derive(Default)]
pub(super) struct Sound {
    /// (In the same order every time)
    buffers: BTreeMap<u32, Buffer>,
}

impl Buffer {
    fn bytes_a_second(&self) -> u128 {
        u128::from(self.format.rate * self.block).max(1)
    }

    /// How many bytes have played since it started
    fn played(&self, now: u64) -> u64 {
        let Some(since) = self.since else { return 0 };
        let samples = u128::from(now.saturating_sub(since)) * u128::from(self.format.rate) / SECOND;
        let played = samples as u64 * u64::from(self.block);
        if self.looping { played } else { played.min(u64::from(self.size - self.start)) }
    }

    fn position(&self, now: u64) -> u32 {
        ((u64::from(self.start) + self.played(now)) % u64::from(self.size.max(1))) as u32
    }

    /// How many bytes have played once it gets to a position, for the first time after `passed` bytes
    fn next_time_at(&self, position: u32) -> Option<u64> {
        let size = u64::from(self.size.max(1));
        let first = (u64::from(position) + size - u64::from(self.start)) % size;
        let rounds = if first > self.passed { 0 } else { (self.passed - first) / size + 1 };
        (self.looping || rounds == 0).then_some(first + rounds * size)
    }
}

/// The format of a block with a WAVEFORMATEX in it
fn format_of(header: &[u8; 18]) -> SoundFormat {
    let short = |n: usize| u16::from_le_bytes([header[n], header[n + 1]]);
    SoundFormat {
        channels: short(2),
        rate: u32::from_le_bytes([header[4], header[5], header[6], header[7]]),
        bits: short(14),
    }
}

impl Pc {
    fn create_sound_buffer(&mut self, description: u32, out: u32) -> u32 {
        let field = |n: u32| self.cpu.memory.u32(description + n);
        let (flags, size, format) = (field(4), field(8), field(16));
        // The primary one stands for what's going to the speakers, and always is there
        let size = if flags & PRIMARY != 0 || size == 0 { 0x8000 } else { size };
        let mut header = [1, 0, 2, 0, 0x44, 0xac, 0, 0, 0x10, 0xb1, 2, 0, 4, 0, 16, 0, 0, 0];
        if format != 0 {
            header.copy_from_slice(self.cpu.memory.slice(format, 18));
        }
        let format = format_of(&header);
        let memory = self.allocate_zeroed(size);
        let buffer = self.new_object(Kind::SoundBuffer, None);
        self.note(format_args!("a sound buffer of {} bytes, {:?}, flags {:x}", size, format, flags));
        self.sound.buffers.insert(
            buffer,
            Buffer {
                memory,
                size,
                flags,
                header,
                format,
                block: u32::from(u16::from_le_bytes([header[12], header[13]])).max(1),
                since: None,
                looping: false,
                start: 0,
                passed: 0,
                events: Vec::new(),
                notify: 0,
                volume: 0,
                pan: 0,
            },
        );
        self.cpu.memory.set(out, buffer);
        OK
    }

    pub(super) fn drop_sound(&mut self, address: u32) {
        if let Some(buffer) = self.sound.buffers.remove(&address) {
            self.free(buffer.memory);
            self.remove_object(buffer.notify);
            if buffer.since.is_some() {
                self.host.sound_stops(address);
            }
        }
    }

    /// When the next event is due
    pub(super) fn next_sound_event(&self) -> u64 {
        let times = self.sound.buffers.values().filter_map(|buffer| {
            let since = buffer.since?;
            let next = buffer.events.iter().filter_map(|event| buffer.next_time_at(event.0)).min()?;
            let rate = buffer.bytes_a_second();
            Some(since + ((u128::from(next) * SECOND + rate - 1) / rate) as u64)
        });
        times.min().unwrap_or(u64::MAX)
    }

    /// Signals the events for positions that were reached until now
    pub(super) fn pass_sound(&mut self, now: u64) {
        let mut events = Vec::new();
        for buffer in self.sound.buffers.values_mut().filter(|buffer| buffer.since.is_some()) {
            let played = buffer.played(now);
            let reached = |event: &&(u32, u32)| buffer.next_time_at(event.0).map_or(false, |next| next <= played);
            events.extend(buffer.events.iter().filter(reached).map(|event| event.1));
            buffer.passed = buffer.passed.max(played);
            if !buffer.looping && played >= u64::from(buffer.size - buffer.start) {
                (buffer.since, buffer.start) = (None, 0);
            }
        }
        for event in events {
            self.signal(event);
        }
    }

    /// The program has written a part of a buffer
    fn written(&mut self, this: u32, at: u32, length: u32) {
        let Some(buffer) = self.sound.buffers.get(&this) else { return };
        if at != 0 && length != 0 && buffer.flags & PRIMARY == 0 {
            self.host.sound(this, buffer.format, self.cpu.memory.slice(at, length as usize));
        }
    }

    fn create_direct_sound(&mut self, out: u32) -> u32 {
        let object = self.new_object(Kind::Sound, None);
        self.cpu.memory.set(out, object);
        OK
    }

    /// Tells a function of the program about the devices: the usual one, which has no number, and the same as a device
    fn enumerate_sound(&mut self, function: u32, parameter: u32, wide: bool) -> Reply {
        let mut text = |text| if wide { self.new_wide_text(text) } else { self.new_ansi_text(text) };
        let (usual, name, module) = (text("Primary Sound Driver"), text("Speakers"), text(""));
        let id = self.allocate(16);
        self.cpu.memory.write(id, b"iwannaopen-sound");
        let calls = vec![(function, vec![0, usual, module, parameter]), (function, vec![id, name, module, parameter])];
        self.call_all(calls.into_iter(), OK)
    }
}

functions! { FUNCTIONS, stdcall, pc:
    DirectSoundCreate(_device, out, _outer) { pc.create_direct_sound(out) }
    DirectSoundCreate8(_device, out, _outer) { pc.create_direct_sound(out) }
    DirectSoundEnumerateA(function, parameter) { pc.enumerate_sound(function, parameter, false) }
    DirectSoundEnumerateW(function, parameter) { pc.enumerate_sound(function, parameter, true) }
    DirectSoundCaptureCreate(_device, out, _outer) {
        pc.cpu.memory.set(out, 0u32);
        NO_DRIVER
    }
    DirectSoundCaptureEnumerateA(_function, _parameter) { OK }
    DirectSoundCaptureEnumerateW(_function, _parameter) { OK }
}

functions! { SOUND, stdcall, pc:
    QueryInterface(this, id, out) { pc.query_interface(this, id, out) }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    CreateSoundBuffer(_this, description, out, _outer) { pc.create_sound_buffer(description, out) }
    GetCaps(_this, out) {
        const CERTIFIED: u32 = 0x40;
        const ALL_FORMATS: u32 = 0xf1f;
        pc.cpu.memory.fill(out + 4, 92, 0);
        pc.cpu.memory.set(out + 4, CERTIFIED | ALL_FORMATS);
        pc.cpu.memory.set(out + 8, 100u32);
        pc.cpu.memory.set(out + 12, 200_000u32);
        pc.cpu.memory.set(out + 16, 1u32);
        OK
    }
    DuplicateSoundBuffer(_this, _buffer, out) {
        pc.cpu.memory.set(out, 0u32);
        INVALID_PARAMETER
    }
    SetCooperativeLevel(_this, _window, _level) { OK }
    Compact(_this) { OK }
    GetSpeakerConfig(_this, out) {
        const STEREO: u32 = 4;
        const ANGLE: u32 = 20;
        pc.cpu.memory.set(out, STEREO | ANGLE << 16);
        OK
    }
    SetSpeakerConfig(_this, _setting) { OK }
    Initialize(_this, _device) { OK }
    VerifyCertification(_this, out) {
        pc.cpu.memory.set(out, 0u32);
        OK
    }
}

functions! { BUFFER, stdcall, pc:
    QueryInterface(this, id, out) {
        const NOTIFY: u32 = 0xb021_0783;
        const BUFFER_8: u32 = 0x6825_a449;
        match pc.cpu.memory.u32(id) {
            NOTIFY => {
                let known = pc.sound.buffers.get(&this).map_or(0, |buffer| buffer.notify);
                let notify = if known != 0 { known } else { pc.new_object(Kind::SoundNotify, Some(this)) };
                if let Some(buffer) = pc.sound.buffers.get_mut(&this) {
                    buffer.notify = notify;
                }
                pc.add_reference(notify);
                pc.cpu.memory.set(out, notify);
                OK
            },
            BUFFER_8 => {
                pc.add_reference(this);
                pc.cpu.memory.set(out, this);
                OK
            },
            _ => {
                pc.cpu.memory.set(out, 0u32);
                NO_INTERFACE
            },
        }
    }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    GetCaps(this, out) {
        let Some(buffer) = pc.sound.buffers.get(&this) else { return INVALID_PARAMETER.into() };
        for (n, value) in (1..).zip([buffer.flags, buffer.size, 0, 0]) {
            pc.cpu.memory.set(out + 4 * n, value);
        }
        OK
    }
    GetCurrentPosition(this, playing, writing) {
        let now = pc.now();
        let Some(buffer) = pc.sound.buffers.get(&this) else { return INVALID_PARAMETER.into() };
        let position = buffer.position(now);
        // What's closer than a hundredth of a second can't be changed any more
        let ahead = if buffer.since.is_some() { buffer.format.rate / 100 * buffer.block } else { 0 };
        for (at, value) in [(playing, position), (writing, (position + ahead) % buffer.size.max(1))] {
            if at != 0 {
                pc.cpu.memory.set(at, value);
            }
        }
        OK
    }
    GetFormat(this, out, size, written) {
        let Some(buffer) = pc.sound.buffers.get(&this) else { return INVALID_PARAMETER.into() };
        if out != 0 {
            pc.cpu.memory.write(out, &buffer.header[..size.min(18) as usize]);
        }
        if written != 0 {
            pc.cpu.memory.set(written, 18u32);
        }
        OK
    }
    GetVolume(this, out) {
        let volume = pc.sound.buffers.get(&this).map_or(0, |buffer| buffer.volume);
        pc.cpu.memory.set(out, volume);
        OK
    }
    GetPan(this, out) {
        let pan = pc.sound.buffers.get(&this).map_or(0, |buffer| buffer.pan);
        pc.cpu.memory.set(out, pan);
        OK
    }
    GetFrequency(this, out) {
        let rate = pc.sound.buffers.get(&this).map_or(0, |buffer| buffer.format.rate);
        pc.cpu.memory.set(out, rate);
        OK
    }
    GetStatus(this, out) {
        let now = pc.now();
        pc.pass_sound(now);
        let status = pc.sound.buffers.get(&this).map_or(0, |buffer| match buffer.since {
            Some(_) if buffer.looping => PLAYING | LOOPING,
            Some(_) => PLAYING,
            None => 0,
        });
        pc.cpu.memory.set(out, status);
        OK
    }
    Initialize(_this, _sound, _description) { INVALID_PARAMETER }
    Lock(this, offset, size, first, first_size, second, second_size, flags) {
        const WHOLE: u32 = 2;
        const FROM_WRITING: u32 = 1;
        let now = pc.now();
        let Some(buffer) = pc.sound.buffers.get(&this) else { return INVALID_PARAMETER.into() };
        let offset = if flags & FROM_WRITING != 0 { buffer.position(now) } else { offset };
        let size = if flags & WHOLE != 0 { buffer.size } else { size };
        if offset >= buffer.size || size > buffer.size {
            return INVALID_PARAMETER.into()
        }
        let before_end = size.min(buffer.size - offset);
        let memory = buffer.memory;
        pc.cpu.memory.set(first, memory + offset);
        pc.cpu.memory.set(first_size, before_end);
        if second != 0 {
            pc.cpu.memory.set(second, if size > before_end { memory } else { 0 });
        }
        if second_size != 0 {
            pc.cpu.memory.set(second_size, size - before_end);
        }
        OK
    }
    Play(this, _reserved, _priority, flags) {
        const AGAIN: u32 = 1;
        let now = pc.now();
        if let Some(buffer) = pc.sound.buffers.get_mut(&this) {
            if buffer.since.is_none() {
                (buffer.since, buffer.passed) = (Some(now), 0);
            }
            buffer.looping = flags & AGAIN != 0;
        }
        OK
    }
    SetCurrentPosition(this, position) {
        let now = pc.now();
        if let Some(buffer) = pc.sound.buffers.get_mut(&this) {
            buffer.start = position / buffer.block * buffer.block % buffer.size.max(1);
            buffer.passed = 0;
            buffer.since = buffer.since.map(|_| now);
        }
        OK
    }
    SetFormat(this, format) {
        let mut header = [0; 18];
        header.copy_from_slice(pc.cpu.memory.slice(format, 18));
        if let Some(buffer) = pc.sound.buffers.get_mut(&this) {
            (buffer.format, buffer.header) = (format_of(&header), header);
        }
        OK
    }
    SetVolume(this, volume) {
        if let Some(buffer) = pc.sound.buffers.get_mut(&this) {
            buffer.volume = volume;
        }
        OK
    }
    SetPan(this, pan) {
        if let Some(buffer) = pc.sound.buffers.get_mut(&this) {
            buffer.pan = pan;
        }
        OK
    }
    SetFrequency(_this, _rate) { OK }
    Stop(this) {
        let now = pc.now();
        if let Some(buffer) = pc.sound.buffers.get_mut(&this).filter(|buffer| buffer.since.is_some()) {
            (buffer.start, buffer.since) = (buffer.position(now), None);
            pc.host.sound_stops(this);
        }
        OK
    }
    Unlock(this, first, first_size, second, second_size) {
        pc.written(this, first, first_size);
        pc.written(this, second, second_size);
        OK
    }
    Restore(_this) { OK }
}

functions! { NOTIFY, stdcall, pc:
    QueryInterface(this, id, out) { pc.query_interface(this, id, out) }
    AddRef(this) { pc.add_reference(this) }
    Release(this) { pc.release(this) }
    SetNotificationPositions(this, count, list) {
        let events = (0..count.min(1000)).map(|n| {
            let at = list + 8 * n;
            (pc.cpu.memory.u32(at), pc.cpu.memory.u32(at + 4))
        });
        let events = events.collect();
        if let Some(buffer) = pc.sound.buffers.values_mut().find(|buffer| buffer.notify == this) {
            buffer.events = events;
        }
        OK
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer() -> Buffer {
        Buffer {
            memory: 0,
            size: 400,
            flags: 0,
            header: [0; 18],
            format: SoundFormat { channels: 2, rate: 1000, bits: 16 },
            block: 4,
            since: Some(5_000_000),
            looping: true,
            start: 0,
            passed: 0,
            events: Vec::new(),
            notify: 0,
            volume: 0,
            pan: 0,
        }
    }

    #[test]
    fn positions() {
        let mut buffer = buffer();
        // 4 bytes every millisecond
        assert_eq!(buffer.position(5_000_000), 0);
        assert_eq!(buffer.position(15_999_999), 40);
        assert_eq!(buffer.position(5_000_000 + 150 * 1_000_000), 200);
        assert_eq!(buffer.next_time_at(100), Some(100));
        buffer.passed = 100;
        assert_eq!(buffer.next_time_at(100), Some(500));
        assert_eq!(buffer.next_time_at(200), Some(200));
        buffer.start = 200;
        assert_eq!(buffer.next_time_at(100), Some(300));
        buffer.looping = false;
        buffer.passed = 0;
        assert_eq!(buffer.played(10_000_000_000), 200);
    }
}
