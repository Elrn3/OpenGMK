//! What the PC needs from the program it's a part of.
//!
//! Everything that can be different from one run to the next comes in through here, and only through `Host::start`,
//! `Host::poll` and `Host::ask`. If those give the same answers again, the PC does exactly the same again.

use crate::graphics::Graphics;
use std::any::Any;

/// Something the player did
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    /// A key, as a virtual-key code that tells left from right, went down or up
    Key(u8, bool),
    /// The mouse is here, in pixels of the window's inside
    Mouse(i32, i32),
    /// A mouse button (1 left, 2 right, 3 middle) went down or up
    Button(u8, bool),
    /// The wheel was turned, by so many notches, away from the player
    Wheel(i32),
    /// The window's close button
    Close,
}

/// What came in since the last time
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Poll {
    pub inputs: Vec<Input>,
    /// How many nanoseconds the PC is too slow by, which its clock then skips
    pub behind: u64,
}

/// A box that pops up and waits for the player
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub title: String,
    pub text: String,
    pub buttons: Buttons,
    /// The text that an input field has at first, if there is one
    pub input: Option<String>,
}

/// The buttons of a box, from the left
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Buttons {
    /// With what the program wrote on them
    Named(Vec<String>),
    /// Windows' own, by their numbers: 1 is OK, 2 Cancel, 3 Abort, 4 Retry, 5 Ignore, 6 Yes, 7 No, 10 Try Again and 11
    /// Continue. The words on those are in the player's language, and the program never knows them.
    Windows(&'static [u8]),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    /// Which of the buttons, or none if the box was closed some other way
    pub button: Option<usize>,
    pub input: String,
}

/// When the PC is switched on
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Start {
    /// The time in nanoseconds since 1970, in UTC
    pub time: u64,
    /// How many minutes local time is ahead of that
    pub zone: i32,
}

/// A picture file, decoded
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    /// Red, green, blue and alpha of each pixel
    pub rgba: Vec<u8>,
}

/// The format of sound that the program plays
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SoundFormat {
    pub channels: u16,
    /// Samples a second in each channel
    pub rate: u32,
    /// 8 or 16, or 32 for floating point
    pub bits: u16,
}

pub trait Host: Any {
    fn start(&mut self) -> Start;

    /// Waits until the PC, which is at this time (nanoseconds since the start), isn't ahead of the real time
    fn wait(&mut self, now: u64);

    /// The program looks whether there's anything new. The PC's time is the same as for `wait`.
    fn poll(&mut self, now: u64) -> Poll;

    /// Shows a box and waits for the answer
    fn ask(&mut self, question: &Question) -> Answer;

    /// The program's window has this title now, and its inside this size. It's only seen once `Graphics::present` puts
    /// a picture in it.
    fn window(&mut self, title: &str, width: u32, height: u32);

    fn graphics(&mut self) -> &mut dyn Graphics;

    /// Decodes a PNG, JPEG, BMP or GIF file, or whatever else there may be
    fn decode(&mut self, file: &[u8]) -> Option<Pixels>;

    /// More of the sound that the program plays in one of its buffers, which it gives out some time before it's due
    fn sound(&mut self, buffer: u32, format: SoundFormat, samples: &[u8]);

    /// Nothing more comes from a buffer, unless there's more sound for it again later
    fn sound_stops(&mut self, _buffer: u32) {}

    /// Something that may help to find out what's wrong
    fn log(&mut self, line: &str);

    /// For getting at the front end's own part
    fn any(&mut self) -> &mut dyn Any;
}
