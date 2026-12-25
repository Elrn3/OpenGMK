use super::{effects::Unit, SoundParams};
use std::sync::{
    atomic::{AtomicU32, Ordering},
    mpsc::{self, Receiver, Sender},
    Arc,
};
use udon::source::{ChannelCount, Sample, SampleRate, Source};

const INIT_CAPACITY: usize = 16;

/// Groups of external sounds that effects can be put on. The first one is what the others go through.
pub const BUSES: usize = 5;

/// An audio mixer compatible with udon and based on udon's built-in Mixer type, but designed specifically for GM8.
pub struct Mixer {
    channels: ChannelCount,
    sample_rate: SampleRate,
    sources: Vec<(Box<dyn Source + Send + 'static>, Arc<SoundParams>, i32)>,
    exclusive_source: Option<(Box<dyn Source + Send + 'static>, i32)>,
    /// Sounds played for DLL re-implementations (supersound.dll). GM's sound functions and the global volume
    /// don't touch them. They must already be at the mixer's sample rate and channel count.
    external: Vec<External>,
    buses: [Bus; BUSES],
    global_volume: Arc<AtomicU32>,
    input_buffer: Vec<Sample>,
    receiver: Receiver<Command>,
}

struct External {
    source: Box<dyn Source + Send + 'static>,
    id: u64,
    /// The bus it goes through, or `None` for straight to the output
    bus: Option<usize>,
    effects: Vec<(u32, Unit)>,
}

#[derive(Default)]
struct Bus {
    effects: Vec<(u32, Unit)>,
    /// What goes into the effects (only used if there are any)
    buffer: Vec<Sample>,
}

/// Where an effect is put
#[derive(Clone, Copy, Debug)]
pub enum Place {
    Bus(usize),
    /// On one external sound; the effect ends with it
    External(u64),
}

enum Command {
    Add { source: Box<dyn Source + Send + 'static>, params: Arc<SoundParams>, id: i32 },
    AddExclusive { source: Box<dyn Source + Send + 'static>, id: i32 },
    Stop(i32),
    StopAll,
    AddExternal(External),
    StopExternal(u64),
    AddEffect { place: Place, unit: Unit, id: u32 },
    RemoveEffect(u32),
}

/// Returned from Mixer::new(), and permanently associated with the Mixer created alongside it.
/// Used for dynamically adding sounds to the Mixer with `handle.add()`
#[derive(Clone)]
pub struct MixerHandle(Sender<Command>);

/// Error type for Mixer calls
#[derive(Debug, Clone, Copy)]
pub enum Error {
    /// Indicates that something could not be sent to the Mixer via a MixerHandle.
    /// This usually happens because the Mixer no longer exists.
    SendError,
}

impl Mixer {
    pub fn new(sample_rate: SampleRate, channels: ChannelCount, global_volume: Arc<AtomicU32>) -> (Self, MixerHandle) {
        let (sender, receiver) = mpsc::channel();
        (
            Self {
                channels,
                sample_rate,
                sources: Vec::with_capacity(INIT_CAPACITY),
                exclusive_source: None,
                external: Vec::new(),
                buses: Default::default(),
                global_volume,
                input_buffer: Vec::new(),
                receiver,
            },
            MixerHandle(sender),
        )
    }
}

impl Bus {
    /// Runs the effects and adds the result to `out`.
    fn play(&mut self, channels: usize, out: &mut [Sample]) {
        for (_, effect) in &mut self.effects {
            effect.process(&mut self.buffer, channels);
        }
        for (in_sample, out_sample) in self.buffer.iter().zip(out) {
            *out_sample += in_sample;
        }
    }
}

impl Source for Mixer {
    fn write_samples(&mut self, buffer: &mut [Sample]) -> usize {
        // Check for new incoming commands
        while let Ok(cmd) = self.receiver.try_recv() {
            match cmd {
                Command::Add { source, params, id } => self.sources.push((source, params, id)),
                Command::AddExclusive { source, id } => self.exclusive_source = Some((source, id)),
                Command::Stop(id) => {
                    self.sources.retain(|(_, _, x)| *x != id);
                    if let Some((_, x)) = &self.exclusive_source {
                        if *x == id {
                            self.exclusive_source = None;
                        }
                    }
                },
                Command::StopAll => {
                    self.sources.clear();
                    self.exclusive_source = None;
                },
                Command::AddExternal(external) => self.external.push(external),
                Command::StopExternal(id) => self.external.retain(|x| x.id != id),
                Command::AddEffect { place, unit, id } => {
                    let effects = match place {
                        Place::Bus(bus) => self.buses.get_mut(bus).map(|bus| &mut bus.effects),
                        Place::External(id) => self.external.iter_mut().find(|x| x.id == id).map(|x| &mut x.effects),
                    };
                    if let Some(effects) = effects {
                        effects.push((id, unit));
                    }
                },
                Command::RemoveEffect(id) => {
                    let buses = self.buses.iter_mut().map(|bus| &mut bus.effects);
                    for effects in buses.chain(self.external.iter_mut().map(|x| &mut x.effects)) {
                        effects.retain(|(x, _)| *x != id);
                    }
                },
            }
        }

        if let Some((source, _)) = &mut self.exclusive_source {
            let count = source.write_samples(buffer);
            if buffer.len() != count {
                buffer[count..].iter_mut().for_each(|x| *x = 0.0);
                self.exclusive_source = None;
            }
        } else {
            buffer.iter_mut().for_each(|x| *x = 0.0);
        }

        let input_buffer = &mut self.input_buffer;
        input_buffer.resize_with(buffer.len(), Default::default);
        let global_volume = f32::from_bits(self.global_volume.load(Ordering::Acquire));

        RetainMut::retain_mut(&mut self.sources, |(source, params, _)| {
            let volume = f32::from_bits(params.volume.load(Ordering::Acquire));
            let count = source.write_samples(input_buffer);

            for (in_sample, out_sample) in input_buffer.iter().take(count).copied().zip(buffer.iter_mut()) {
                *out_sample += in_sample * volume * global_volume;
            }

            count == input_buffer.len()
        });

        let channels = usize::from(self.channels.get());
        let (master, groups) = self.buses.split_first_mut().unwrap();
        for bus in groups.iter_mut().chain([&mut *master]).filter(|bus| !bus.effects.is_empty()) {
            bus.buffer.clear();
            bus.buffer.resize(buffer.len(), 0.0);
        }

        RetainMut::retain_mut(&mut self.external, |external| {
            let count = external.source.write_samples(input_buffer);
            let samples = &mut input_buffer[..count];
            for (_, effect) in &mut external.effects {
                effect.process(samples, channels);
            }

            // Buses without effects are left out
            let group = external.bus.and_then(|bus| groups.get_mut(bus.checked_sub(1)?));
            let out = match group.filter(|bus| !bus.effects.is_empty()) {
                Some(bus) => &mut bus.buffer[..],
                None if external.bus.is_some() && !master.effects.is_empty() => &mut master.buffer[..],
                None => &mut *buffer,
            };
            for (in_sample, out_sample) in samples.iter().zip(out) {
                *out_sample += in_sample;
            }

            count == input_buffer.len()
        });

        // An echo goes on after the sounds have ended, so effects always run
        for bus in groups.iter_mut().filter(|bus| !bus.effects.is_empty()) {
            let out = if master.effects.is_empty() { &mut *buffer } else { &mut master.buffer[..] };
            bus.play(channels, out);
        }
        if !master.effects.is_empty() {
            master.play(channels, buffer);
        }

        crate::report::set_voices(self.sources.len(), self.exclusive_source.is_some(), self.external.len());

        buffer.len()
    }

    fn channel_count(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.sample_rate
    }

    fn reset(&mut self) {
        self.sources.clear();
        self.external.clear();
    }
}

impl MixerHandle {
    /// Adds a sound to be mixed, along with its ID and atomic params
    pub fn add(&self, source: impl Source + Send + 'static, params: Arc<SoundParams>, id: i32) -> Result<(), Error> {
        let command = Command::Add { source: Box::new(source), params, id };
        self.0.send(command).map_err(|_| Error::SendError)
    }

    /// Adds an exclusive sound
    pub fn add_exclusive(&self, source: impl Source + Send + 'static, id: i32) -> Result<(), Error> {
        let command = Command::AddExclusive { source: Box::new(source), id };
        self.0.send(command).map_err(|_| Error::SendError)
    }

    /// Stops all sounds with a certain ID
    pub fn stop(&self, id: i32) -> Result<(), Error> {
        self.0.send(Command::Stop(id)).map_err(|_| Error::SendError)
    }

    /// Stops all sounds (except external ones)
    pub fn stop_all(&self) -> Result<(), Error> {
        self.0.send(Command::StopAll).map_err(|_| Error::SendError)
    }

    /// Adds an external sound (see `Mixer::external`) that goes through some effects and then a bus
    pub fn add_external(
        &self,
        source: impl Source + Send + 'static,
        id: u64,
        bus: Option<usize>,
        effects: Vec<(u32, Unit)>,
    ) -> Result<(), Error> {
        let external = External { source: Box::new(source), id, bus, effects };
        self.0.send(Command::AddExternal(external)).map_err(|_| Error::SendError)
    }

    /// Stops an external sound
    pub fn stop_external(&self, id: u64) -> Result<(), Error> {
        self.0.send(Command::StopExternal(id)).map_err(|_| Error::SendError)
    }

    /// Adds an effect after the ones that are already in a place
    pub fn add_effect(&self, place: Place, unit: Unit, id: u32) -> Result<(), Error> {
        self.0.send(Command::AddEffect { place, unit, id }).map_err(|_| Error::SendError)
    }

    /// Removes the effect with a certain ID
    pub fn remove_effect(&self, id: u32) -> Result<(), Error> {
        self.0.send(Command::RemoveEffect(id)).map_err(|_| Error::SendError)
    }
}

trait RetainMut<T> {
    fn retain_mut(&mut self, f: impl FnMut(&mut T) -> bool);
}

impl<T> RetainMut<T> for Vec<T> {
    fn retain_mut(&mut self, mut f: impl FnMut(&mut T) -> bool) {
        let len = self.len();
        let mut del = 0;
        {
            let v = &mut **self;

            for i in 0..len {
                if !f(&mut v[i]) {
                    del += 1;
                } else if del > 0 {
                    v.swap(i - del, i);
                }
            }
        }
        if del > 0 {
            self.truncate(len - del);
        }
    }
}
