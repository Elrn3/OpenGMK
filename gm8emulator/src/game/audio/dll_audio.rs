//! Playback shared by the re-implemented audio DLLs (supersound.dll, GMFMODSimple.dll): sound file decoders, a
//! voice that plays one sound in the mixer's external list, and finding the files games ask for.
//! Local patch for the Android port, where the Windows DLLs can't run.

pub mod decode;
mod midi;
mod rendered;
pub mod tracker;
pub mod voice;

use self::{decode::Decoder, voice::{Voice, VoiceShared}};
use super::{
    effects::{Controls, Unit},
    mixer::{MixerHandle, Place},
};
use std::{
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};
use udon::source::{ChannelCount, SampleRate};

/// Ids for the mixer's external list, unique across every DLL re-implementation.
static NEXT_VOICE_ID: AtomicU64 = AtomicU64::new(0);

/// Where voices are played.
pub struct Output {
    mixer: MixerHandle,
    rate: SampleRate,
    channels: ChannelCount,
    enabled: bool,
}

impl Output {
    /// `enabled`: whether sounds are actually played (the DLLs still track them if not).
    pub fn new(mixer: MixerHandle, rate: SampleRate, channels: ChannelCount, enabled: bool) -> Self {
        Self { mixer, rate, channels, enabled }
    }

    /// Starts a voice and returns its id in the mixer, or `None` if nothing is played.
    pub fn start(&self, decoder: Decoder, in_channels: usize, shared: Arc<VoiceShared>) -> Option<u64> {
        self.start_on(None, &[], decoder, in_channels, shared)
    }

    /// Starts a voice that goes through effects of its own and then through one of the mixer's buses.
    pub fn start_on(
        &self,
        bus: Option<usize>,
        effects: &[Arc<Controls>],
        decoder: Decoder,
        in_channels: usize,
        shared: Arc<VoiceShared>,
    ) -> Option<u64> {
        if !self.enabled {
            return None
        }
        let voice = Voice::new(decoder, in_channels, shared, self.rate, self.channels);
        let id = NEXT_VOICE_ID.fetch_add(1, Ordering::Relaxed);
        crate::report::sound("start voice", false, id as i64);
        let effects = effects.iter().map(|controls| (0, Unit::new(controls.clone(), self.rate.get()))).collect();
        self.mixer.add_external(voice, id, bus, effects).ok().map(|()| id)
    }

    pub fn stop(&self, id: u64) {
        crate::report::sound("stop voice", false, id as i64);
        let _ = self.mixer.stop_external(id);
    }

    /// Adds an effect after the ones that are already in a place. `id` is what `remove_effect` takes.
    pub fn add_effect(&self, place: Place, controls: Arc<Controls>, id: u32) {
        if self.enabled {
            let _ = self.mixer.add_effect(place, Unit::new(controls, self.rate.get()), id);
        }
    }

    pub fn remove_effect(&self, id: u32) {
        if self.enabled {
            let _ = self.mixer.remove_effect(id);
        }
    }
}

/// Finds a file the game asked for: as written, or (elsewhere than Windows, where paths ignore case) looked up one
/// folder at a time, ignoring case.
pub fn find_file(path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if path.is_file() {
        Some(path.to_path_buf())
    } else if cfg!(windows) {
        None
    } else {
        find_ignoring_case(path).filter(|found| found.is_file())
    }
}

/// Reads a file the game asked for. Windows paths ignore case, so elsewhere a path that isn't found as written is
/// looked up again one folder at a time, ignoring case.
pub fn read_file(path: &str) -> Option<Vec<u8>> {
    match std::fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(_) if cfg!(not(windows)) => std::fs::read(find_ignoring_case(Path::new(path))?).ok(),
        Err(_) => None,
    }
}

fn find_ignoring_case(path: &Path) -> Option<PathBuf> {
    let mut found = PathBuf::new();
    for component in path.components() {
        let Component::Normal(name) = component else {
            found.push(component.as_os_str());
            continue
        };
        let exact = found.join(name);
        if exact.exists() {
            found = exact;
            continue
        }
        let name = name.to_str()?;
        let folder = if found.as_os_str().is_empty() { Path::new(".") } else { found.as_path() };
        let entry = std::fs::read_dir(folder)
            .ok()?
            .filter_map(Result::ok)
            .find(|entry| entry.file_name().to_str().map_or(false, |n| n.eq_ignore_ascii_case(name)))?;
        found.push(entry.file_name());
    }
    Some(found)
}
