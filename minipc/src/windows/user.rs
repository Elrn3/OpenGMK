//! Windows and what the player does with them: messages, keys, the mouse, and boxes that ask something.
//!
//! The desktop always has the same size, whatever the real screen is like. The front end shows what's in the program's
//! main window.

use super::{
    error, functions,
    host::{Input, Question},
    threads::MILLISECOND,
    Pc, Reply,
};
use std::collections::VecDeque;

const DESKTOP: (i32, i32) = (1920, 1080);

mod message {
    pub const CREATE: u32 = 1;
    pub const DESTROY: u32 = 2;
    pub const MOVE: u32 = 3;
    pub const SIZE: u32 = 5;
    pub const ACTIVATE: u32 = 6;
    pub const SET_FOCUS: u32 = 7;
    pub const SET_TEXT: u32 = 0xc;
    pub const GET_TEXT: u32 = 0xd;
    pub const GET_TEXT_LENGTH: u32 = 0xe;
    pub const CLOSE: u32 = 0x10;
    pub const QUIT: u32 = 0x12;
    pub const ERASE_BACKGROUND: u32 = 0x14;
    pub const SHOW_WINDOW: u32 = 0x18;
    pub const ACTIVATE_APP: u32 = 0x1c;
    pub const NC_CREATE: u32 = 0x81;
    pub const NC_DESTROY: u32 = 0x82;
    pub const KEY_DOWN: u32 = 0x100;
    pub const KEY_UP: u32 = 0x101;
    pub const CHAR: u32 = 0x102;
    pub const SYS_KEY_DOWN: u32 = 0x104;
    pub const INIT_DIALOG: u32 = 0x110;
    pub const COMMAND: u32 = 0x111;
    pub const SYS_COMMAND: u32 = 0x112;
    pub const MOUSE_MOVE: u32 = 0x200;
    pub const LEFT_DOWN: u32 = 0x201;
    pub const MOUSE_WHEEL: u32 = 0x20a;
}

/// Keys that have a left and a right one each: the number for either, the left one and the right one
const PAIRS: [(u8, u8, u8); 3] = [(SHIFT, 0xa0, 0xa1), (CONTROL, 0xa2, 0xa3), (ALT, 0xa4, 0xa5)];
const SHIFT: u8 = 0x10;
const CONTROL: u8 = 0x11;
const ALT: u8 = 0x12;
const F4: u8 = 0x73;
const F10: u8 = 0x79;

/// A key that's held comes again after this long, and then this often, as Windows has it at first
const REPEAT_DELAY: u64 = 500 * MILLISECOND;
const REPEAT_TIME: u64 = 33 * MILLISECOND;

/// The first handle for a window
const FIRST_WINDOW: u32 = 0x1_0100;
const DESKTOP_WINDOW: u32 = 0x1_0010;
pub(super) const MONITOR: u32 = 0x1_0001;
const SCREEN_CONTEXT: u32 = 0x1_0021;
const CURSOR: u32 = 0x1_0003;

/// Parts of a window's style
const VISIBLE: u32 = 0x1000_0000;
const CAPTION: u32 = 0x00c0_0000;
const THICK_FRAME: u32 = 0x0004_0000;
const CHILD: u32 = 0x4000_0000;

#[derive(Clone, Copy, Debug, Default)]
struct Message {
    window: u32,
    kind: u32,
    /// The two values that come with it
    values: [u32; 2],
}

#[derive(Default)]
struct Window {
    handle: u32,
    procedure: u32,
    title: String,
    style: u32,
    other_style: u32,
    /// Where it is on the desktop, with its frame, and how large that is
    place: (i32, i32),
    size: (i32, i32),
    parent: u32,
    id: u32,
    instance: u32,
    /// What the program keeps with it (GWL_USERDATA), and more of that
    data: u32,
    more_data: Vec<u32>,
    dialog: Option<Dialog>,
    /// What a control in a dialog is (0x80 a button, 0x81 an input field, 0x82 a text)
    control: u16,
}

#[derive(Default)]
struct Dialog {
    result: Option<u32>,
    /// It runs next to the program instead of making it wait
    modeless: bool,
    asked: bool,
}

#[derive(Default)]
struct Class {
    name: String,
    procedure: u32,
    more_data: usize,
}

pub(super) struct User {
    classes: Vec<Class>,
    windows: Vec<Window>,
    messages: VecDeque<Message>,
    quit: Option<u32>,
    /// The keys and mouse buttons that are down, by their virtual-key codes
    down: [bool; 256],
    /// The same as far as the program got the messages about it
    seen: [bool; 256],
    /// Every other press of a key turns this on or off
    toggled: [bool; 256],
    /// Those that went down since the program last asked about them
    pressed: [bool; 256],
    /// A key that's held, and when it comes again
    repeat: Option<(u8, u64)>,
    /// Where the mouse is on the desktop
    mouse: (i32, i32),
    capture: u32,
    clipboard: Vec<(u32, u32)>,
    /// What the front end knows about the window
    shown: (String, i32, i32),
}

impl Default for User {
    fn default() -> Self {
        Self {
            classes: Vec::new(),
            windows: Vec::new(),
            messages: VecDeque::new(),
            quit: None,
            down: [false; 256],
            seen: [false; 256],
            toggled: [false; 256],
            pressed: [false; 256],
            repeat: None,
            mouse: (DESKTOP.0 / 2, DESKTOP.1 / 2),
            capture: 0,
            clipboard: Vec::new(),
            shown: Default::default(),
        }
    }
}

/// How far a window's frame reaches out on each side of what's in it: left, top, right and bottom
fn frame(style: u32) -> [i32; 4] {
    let edge = if style & CHILD != 0 {
        0
    } else if style & THICK_FRAME != 0 {
        8
    } else if style & CAPTION == CAPTION {
        3
    } else {
        0
    };
    [edge, if style & CAPTION == CAPTION { edge + 23 } else { edge }, edge, edge]
}

impl Window {
    /// The size of what's in the window's frame
    fn inside(&self) -> (i32, i32) {
        let [left, top, right, bottom] = frame(self.style);
        ((self.size.0 - left - right).max(0), (self.size.1 - top - bottom).max(0))
    }

    /// Where the inside starts on the desktop
    fn corner(&self) -> (i32, i32) {
        let [left, top, ..] = frame(self.style);
        (self.place.0 + left, self.place.1 + top)
    }
}

/// The number that a keyboard sends for a key, and whether it's one of those that were added to the first keyboards
fn scan_code(key: u8) -> (u8, bool) {
    const LETTERS: [u8; 26] = [
        30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47, 17, 45, 21, 44,
    ];
    match key {
        0x08 => (14, false),
        0x09 => (15, false),
        0x0d => (28, false),
        SHIFT | 0xa0 => (42, false),
        0xa1 => (54, false),
        CONTROL | 0xa2 => (29, false),
        0xa3 => (29, true),
        ALT | 0xa4 => (56, false),
        0xa5 => (56, true),
        0x13 => (69, false),
        0x14 => (58, false),
        0x1b => (1, false),
        0x20 => (57, false),
        0x21 => (73, true),
        0x22 => (81, true),
        0x23 => (79, true),
        0x24 => (71, true),
        0x25 => (75, true),
        0x26 => (72, true),
        0x27 => (77, true),
        0x28 => (80, true),
        0x2c => (55, true),
        0x2d => (82, true),
        0x2e => (83, true),
        0x30 => (11, false),
        0x31..=0x39 => (key - 0x31 + 2, false),
        0x41..=0x5a => (LETTERS[usize::from(key - 0x41)], false),
        0x5b => (91, true),
        0x5c => (92, true),
        0x5d => (93, true),
        0x60 => (82, false),
        0x61..=0x63 => (79 + key - 0x61, false),
        0x64..=0x66 => (75 + key - 0x64, false),
        0x67..=0x69 => (71 + key - 0x67, false),
        0x6a => (55, false),
        0x6b => (78, false),
        0x6d => (74, false),
        0x6e => (83, false),
        0x6f => (53, true),
        0x70..=0x79 => (59 + key - 0x70, false),
        0x7a => (87, false),
        0x7b => (88, false),
        0x90 => (69, true),
        0x91 => (70, false),
        0xba => (39, false),
        0xbb => (13, false),
        0xbc => (51, false),
        0xbd => (12, false),
        0xbe => (52, false),
        0xbf => (53, false),
        0xc0 => (41, false),
        0xdb => (26, false),
        0xdc => (43, false),
        0xdd => (27, false),
        0xde => (40, false),
        _ => (0, false),
    }
}

/// The letter that a key makes, with a US keyboard and Num Lock on
fn typed_letter(key: u8, shift: bool, control: bool) -> Option<u8> {
    if control {
        return match key {
            0x41..=0x5a => Some(key - 0x40),
            0x08 => Some(0x7f),
            0x0d => Some(0x0a),
            0x1b => Some(0x1b),
            _ => None,
        }
    }
    let pick = |plain: u8, shifted: u8| Some(if shift { shifted } else { plain });
    match key {
        0x41..=0x5a => pick(key + 32, key),
        0x30..=0x39 => pick(key, b")!@#$%^&*("[usize::from(key - 0x30)]),
        0x08 | 0x09 | 0x0d | 0x1b | 0x20 => Some(key),
        0x60..=0x69 => Some(key - 0x30),
        0x6a..=0x6f => Some(b"*+\0-./"[usize::from(key - 0x6a)]).filter(|&letter| letter != 0),
        0xba => pick(b';', b':'),
        0xbb => pick(b'=', b'+'),
        0xbc => pick(b',', b'<'),
        0xbd => pick(b'-', b'_'),
        0xbe => pick(b'.', b'>'),
        0xbf => pick(b'/', b'?'),
        0xc0 => pick(b'`', b'~'),
        0xdb => pick(b'[', b'{'),
        0xdc => pick(b'\\', b'|'),
        0xdd => pick(b']', b'}'),
        0xde => pick(b'\'', b'"'),
        _ => None,
    }
}

/// Two numbers in one value
fn pair(low: i32, high: i32) -> u32 {
    low as u32 & 0xffff | (high as u32) << 16
}

impl User {
    fn window(&mut self, handle: u32) -> Option<&mut Window> {
        self.windows.iter_mut().find(|window| window.handle == handle)
    }

    /// The game's own window, if there's one
    fn main_window(&self) -> Option<&Window> {
        self.windows.iter().find(|window| window.dialog.is_none() && window.style & CHILD == 0)
    }

    fn post(&mut self, kind: u32, first: u32, second: u32) {
        let window = self.main_window().map_or(0, |window| window.handle);
        self.messages.push_back(Message { window, kind, values: [first, second] });
    }

    /// A key goes down or up. `seen_as_right` is what its message says about keys that there are two of.
    fn key(&mut self, key: u8, scan: u8, extended: bool, down: bool) {
        let pair = PAIRS.iter().find(|&&(both, left, right)| [both, left, right].contains(&key));
        // The key without a side, and which side it is
        let (both, side) = pair.map_or((key, key), |&(both, left, _)| (both, if key == both { left } else { key }));
        let before = self.down[usize::from(both)];
        self.down[usize::from(side)] = down;
        self.down[usize::from(both)] = match pair {
            Some(&(_, left, right)) => self.down[usize::from(left)] || self.down[usize::from(right)],
            None => down,
        };
        if down && !before {
            for key in [both, side] {
                self.pressed[usize::from(key)] = true;
                self.toggled[usize::from(key)] ^= true;
            }
        }
        let alt = self.down[usize::from(ALT)] || key == F10 || both == ALT;
        let system = alt && (both == ALT || !self.down[usize::from(CONTROL)]);
        let mut about = 1 | u32::from(scan) << 16 | u32::from(extended) << 24 | u32::from(before) << 30;
        if system && both != ALT && self.down[usize::from(ALT)] || both == ALT && down {
            about |= 1 << 29;
        }
        let kind = if down { message::KEY_DOWN } else { message::KEY_UP };
        if !down {
            about |= 0xc000_0000;
        }
        self.post(if system { kind + 4 } else { kind }, both.into(), about);
    }
}

impl Pc {
    /// Something the player did
    pub(super) fn input(&mut self, input: Input) {
        let now = self.now();
        let user = &mut self.user;
        match input {
            Input::Key(key, down) => {
                let (scan, extended) = scan_code(key);
                user.key(key, scan, extended, down);
                user.repeat = match user.repeat {
                    _ if down => Some((key, now + REPEAT_DELAY)),
                    Some((held, _)) if held == key => None,
                    other => other,
                };
            },
            Input::Mouse(x, y) => {
                let corner = user.main_window().map_or((0, 0), Window::corner);
                user.mouse = (corner.0 + x, corner.1 + y);
                let buttons = user.mouse_buttons();
                user.post(message::MOUSE_MOVE, buttons, pair(x, y));
            },
            Input::Button(button @ 1..=3, down) => {
                // The left, right and middle one
                let key = [1, 2, 4][usize::from(button - 1)];
                user.pressed[key] |= down;
                user.toggled[key] ^= down;
                user.down[key] = down;
                let corner = user.main_window().map_or((0, 0), Window::corner);
                let at = pair(user.mouse.0 - corner.0, user.mouse.1 - corner.1);
                let kind = message::LEFT_DOWN + 3 * u32::from(button - 1) + u32::from(!down);
                let buttons = user.mouse_buttons();
                user.post(kind, buttons, at);
            },
            Input::Button(..) => (),
            Input::Wheel(notches) => {
                let (at, buttons) = (pair(user.mouse.0, user.mouse.1), user.mouse_buttons());
                user.post(message::MOUSE_WHEEL, buttons | ((notches * 120) as u32) << 16, at);
            },
            Input::Close => user.post(message::CLOSE, 0, 0),
        }
    }

    /// Lets a key that's held come again
    fn repeat_key(&mut self) {
        let now = self.now();
        if let Some((key, at)) = self.user.repeat.filter(|&(_, at)| now >= at) {
            let (scan, extended) = scan_code(key);
            self.user.key(key, scan, extended, true);
            self.user.repeat = Some((key, (at + REPEAT_TIME).max(now)));
        }
    }

    pub(super) fn has_message(&self) -> bool {
        self.threads.is_main() && (!self.user.messages.is_empty() || self.user.quit.is_some())
    }

    /// Tells the front end if the main window has changed
    fn show_window(&mut self) {
        let Some(window) = self.user.main_window().filter(|window| window.style & VISIBLE != 0) else { return };
        let (width, height) = window.inside();
        let now = (window.title.clone(), width, height);
        if now != self.user.shown {
            self.host.window(&now.0, width as u32, height as u32);
            self.user.shown = now;
        }
    }

    /// Calls a window's procedure with several messages one after the other, and returns `value` in the end
    fn send_all(&mut self, window: u32, messages: Vec<(u32, u32, u32)>, value: u32) -> Reply {
        let procedure = self.user.window(window).map_or(0, |window| window.procedure);
        if procedure == 0 {
            return Reply::Value(value)
        }
        let calls: Vec<_> = messages.into_iter().map(|(kind, a, b)| (procedure, vec![window, kind, a, b])).collect();
        self.call_all(calls.into_iter(), value)
    }

    /// Sends one message and returns what the window says to it
    fn send(&mut self, window: u32, kind: u32, first: u32, second: u32) -> Reply {
        match self.user.window(window) {
            Some(known) if known.procedure != 0 => {
                Reply::Call(known.procedure, vec![window, kind, first, second], Box::new(|_, value| value.into()))
            },
            Some(_) => self.default_reply(window, kind, first, second),
            None => self.fail(error::INVALID_WINDOW_HANDLE, 0).into(),
        }
    }

    /// What Windows does about a message itself
    fn default_reply(&mut self, window: u32, kind: u32, first: u32, second: u32) -> Reply {
        const CLOSE_COMMAND: u32 = 0xf060;
        match kind {
            message::NC_CREATE | message::ERASE_BACKGROUND => 1.into(),
            message::CLOSE => self.destroy_window(window),
            message::SYS_COMMAND if first & 0xfff0 == CLOSE_COMMAND => self.send(window, message::CLOSE, 0, 0),
            message::SYS_KEY_DOWN if first == F4.into() && second >> 29 & 1 != 0 => {
                self.user.post(message::SYS_COMMAND, CLOSE_COMMAND, 0);
                0.into()
            },
            message::SET_TEXT => {
                let text = self.wide_text(second);
                self.set_title(window, text);
                1.into()
            },
            message::GET_TEXT => {
                let text = self.user.window(window).map_or(String::new(), |window| window.title.clone());
                self.put_text(second, first, &text, true).into()
            },
            message::GET_TEXT_LENGTH => {
                let text = self.user.window(window).map_or(0, |window| window.title.encode_utf16().count());
                (text as u32).into()
            },
            _ => 0.into(),
        }
    }

    /// The size of what's in a window
    pub(super) fn window_size(&mut self, window: u32) -> Option<(u32, u32)> {
        self.user.window(window).map(|window| window.inside()).map(|(width, height)| (width as u32, height as u32))
    }

    fn set_title(&mut self, window: u32, title: String) -> bool {
        let known = self.user.window(window).map(|window| window.title = title).is_some();
        self.show_window();
        known
    }

    fn destroy_window(&mut self, handle: u32) -> Reply {
        if self.user.window(handle).is_none() {
            return self.fail(error::INVALID_WINDOW_HANDLE, 0).into()
        }
        let messages = [message::DESTROY, message::NC_DESTROY].map(|kind| (kind, 0, 0));
        let procedure = self.user.window(handle).map_or(0, |window| window.procedure);
        if procedure == 0 {
            self.user.windows.retain(|window| window.handle != handle && window.parent != handle);
            return 1.into()
        }
        let [first, second] = messages.map(|(kind, a, b)| vec![handle, kind, a, b]);
        let then: super::Then = Box::new(move |_, _| {
            Reply::Call(
                procedure,
                second,
                Box::new(move |pc, _| {
                    pc.user.windows.retain(|window| window.handle != handle && window.parent != handle);
                    1.into()
                }),
            )
        });
        Reply::Call(procedure, first, then)
    }

    fn new_window(&mut self, window: Window) -> u32 {
        let last = self.user.windows.iter().map(|window| window.handle).max();
        let handle = last.map_or(FIRST_WINDOW, |last| last + 0x10);
        self.user.windows.push(Window { handle, ..window });
        handle
    }

    fn create_window(&mut self, class: String, title: String, wide_arguments: u32) -> Reply {
        const USUAL: u32 = 0x8000_0000;
        let field = |n: u32| self.cpu.memory.u32(wide_arguments + 4 * n);
        // The arguments in their order
        let [other_style, class_at, title_at, style] = [0, 1, 2, 3].map(field);
        let [x, y, width, height, parent, menu, instance, parameter] = [4, 5, 6, 7, 8, 9, 10, 11].map(field);
        let Some(known) = self.user.classes.iter().find(|known| known.name == class.to_lowercase()) else {
            self.note(format_args!("there's no window class {}", class));
            return self.fail(error::CANNOT_FIND_WND_CLASS, 0).into()
        };
        let or_usual = |value: u32, usual: i32| if value == USUAL { usual } else { value as i32 };
        let window = Window {
            procedure: known.procedure,
            title,
            style,
            other_style,
            place: (or_usual(x, 100), or_usual(y, 100)),
            size: (or_usual(width, 816), or_usual(height, 639)),
            parent,
            id: menu,
            instance,
            more_data: vec![0; known.more_data.div_ceil(4)],
            ..Window::default()
        };
        let size = window.inside();
        let handle = self.new_window(window);
        self.show_window();
        // The structure that tells the window about itself has the same things the other way round
        let structure = self.allocate(48);
        let fields = [parameter, instance, menu, parent, height, width, y, x, style, title_at, class_at, other_style];
        for (n, value) in (0..).zip(fields) {
            self.cpu.memory.set(structure + 4 * n, value);
        }
        let mut messages = vec![(message::NC_CREATE, 0, structure), (message::CREATE, 0, structure)];
        if style & VISIBLE != 0 {
            messages.extend(self.show_messages(handle, size));
        }
        let reply = self.send_all(handle, messages, handle);
        // (The structure isn't needed any more after that, but it's not worth the trouble)
        reply
    }

    /// What a window gets when it's shown
    fn show_messages(&mut self, handle: u32, (width, height): (i32, i32)) -> [(u32, u32, u32); 6] {
        let corner = self.user.window(handle).map_or((0, 0), |window| window.corner());
        [
            (message::SHOW_WINDOW, 1, 0),
            (message::ACTIVATE_APP, 1, 0),
            (message::ACTIVATE, 1, 0),
            (message::SET_FOCUS, 0, 0),
            (message::SIZE, 0, pair(width, height)),
            (message::MOVE, 0, pair(corner.0, corner.1)),
        ]
    }

    /// Direct3D makes a window cover the whole screen. Returns 0 once the window knows.
    pub(super) fn cover_screen(&mut self, handle: u32, width: u32, height: u32) -> Reply {
        self.place_window(handle, Some((0, 0)), Some((width as i32, height as i32)), None, 0)
    }

    /// Moves a window and changes its size, tells it so, and returns `value` in the end
    fn place_window(
        &mut self,
        handle: u32,
        place: Option<(i32, i32)>,
        size: Option<(i32, i32)>,
        show: Option<bool>,
        value: u32,
    ) -> Reply {
        let Some(window) = self.user.window(handle) else {
            return self.fail(error::INVALID_WINDOW_HANDLE, 0).into()
        };
        let (before, corner) = (window.inside(), window.corner());
        window.place = place.unwrap_or(window.place);
        window.size = size.unwrap_or(window.size);
        let was_visible = window.style & VISIBLE != 0;
        match show {
            Some(true) => window.style |= VISIBLE,
            Some(false) => window.style &= !VISIBLE,
            None => (),
        }
        let is_visible = window.style & VISIBLE != 0;
        let (after, new_corner) = (window.inside(), window.corner());
        let mut messages = Vec::new();
        if is_visible && !was_visible {
            messages.extend(self.show_messages(handle, after));
        } else {
            if after != before {
                messages.push((message::SIZE, 0, pair(after.0, after.1)));
            }
            if new_corner != corner {
                messages.push((message::MOVE, 0, pair(new_corner.0, new_corner.1)));
            }
            if !is_visible && was_visible {
                messages.push((message::SHOW_WINDOW, 0, 0));
            }
        }
        self.show_window();
        self.send_all(handle, messages, value)
    }

    /// Gets the next message that fits, if there's one
    fn next_message(&mut self, window: u32, first: u32, last: u32, remove: bool) -> Option<Message> {
        let fits = |message: &Message| {
            (window == 0 || message.window == window) && (last == 0 || (first..=last).contains(&message.kind))
        };
        if let Some(n) = self.user.messages.iter().position(fits) {
            let message = self.user.messages[n];
            if remove {
                self.user.messages.remove(n);
                self.notice(&message);
            }
            return Some(message)
        }
        let quit = self.user.quit?;
        if remove {
            self.user.quit = None;
        }
        Some(Message { window: 0, kind: message::QUIT, values: [quit, 0] })
    }

    /// The program knows about a key now
    fn notice(&mut self, message: &Message) {
        let user = &mut self.user;
        match message.kind {
            message::KEY_DOWN | message::KEY_UP | message::SYS_KEY_DOWN | 0x105 => {
                // (Which side it was isn't kept apart from how it is now)
                let key = message.values[0] as usize & 0xff;
                user.seen[key] = message.kind & 1 == 0;
                if let Some(&(_, left, right)) = PAIRS.iter().find(|pair| usize::from(pair.0) == key) {
                    for side in [left, right].map(usize::from) {
                        user.seen[side] = user.down[side];
                    }
                }
            },
            message::LEFT_DOWN..=0x209 => {
                for key in [1, 2, 4] {
                    user.seen[key] = user.down[key];
                }
            },
            _ => (),
        }
    }

    fn write_message(&mut self, out: u32, message: &Message) {
        let time = (self.time_since_boot() / MILLISECOND) as u32;
        let (x, y) = self.user.mouse;
        let fields = [message.window, message.kind, message.values[0], message.values[1], time, x as u32, y as u32];
        for (n, value) in (0..).zip(fields) {
            self.cpu.memory.set(out + 4 * n, value);
        }
    }

    fn peek_message(&mut self, out: u32, window: u32, first: u32, last: u32, remove: bool) -> Reply {
        if !self.threads.is_main() {
            return 0.into()
        }
        let look = move |pc: &mut Pc| {
            if pc.user.messages.is_empty() {
                pc.poll();
                pc.repeat_key();
                pc.ask_dialogs();
            }
            let message = pc.next_message(window, first, last, remove);
            if let Some(message) = &message {
                pc.write_message(out, message);
            }
            message.is_some()
        };
        if look(self) { 1.into() } else { self.look(8, move |pc| look(pc).into()) }
    }

    fn get_message(&mut self, out: u32, window: u32, first: u32, last: u32) -> Reply {
        self.poll();
        self.repeat_key();
        self.ask_dialogs();
        match self.next_message(window, first, last, true) {
            Some(message) => {
                self.write_message(out, &message);
                (message.kind != message::QUIT).into()
            },
            None => {
                // Windows sends nothing by itself here, so it has to be looked for now and then
                let until = self.now() + 2 * MILLISECOND;
                let what = super::threads::What::Message(Vec::new());
                let then: super::Then = Box::new(move |pc, _| pc.get_message(out, window, first, last));
                Reply::Wait(super::threads::Wait { what, until, then })
            },
        }
    }

    fn translate(&mut self, message: u32) -> bool {
        let field = |n: u32| self.cpu.memory.u32(message + 4 * n);
        let (window, kind, key, about) = (field(0), field(1), field(2) as u8, field(3));
        if !matches!(kind, message::KEY_DOWN | message::SYS_KEY_DOWN) {
            return matches!(kind, message::KEY_UP | 0x105)
        }
        let user = &mut self.user;
        let letter = typed_letter(key, user.seen[usize::from(SHIFT)], user.seen[usize::from(CONTROL)]);
        if let Some(letter) = letter {
            // It's the next one, before keys that were pressed after it
            let kind = kind - message::KEY_DOWN + message::CHAR;
            user.messages.push_front(Message { window, kind, values: [letter.into(), about] });
        }
        true
    }

    /// Asks the player something in a box of its own
    fn ask(&mut self, mut question: Question) -> super::host::Answer {
        // For Windows, each of the two begins a new line, and so do both together
        question.text = question.text.replace("\r\n", "\n").replace('\r', "\n");
        let answer = self.host.ask(&question);
        // Keys that were held before may have been let go since then, but there'll be a message for that, too
        self.user.repeat = None;
        answer
    }

    fn message_box(&mut self, text: String, title: String, kind: u32) -> u32 {
        const OK: (u32, &str) = (1, "OK");
        const CANCEL: (u32, &str) = (2, "キャンセル");
        const RETRY: (u32, &str) = (4, "再試行(R)");
        let buttons: &[(u32, &str)] = match kind & 0xf {
            1 => &[OK, CANCEL],
            2 => &[(3, "中止(A)"), RETRY, (5, "無視(I)")],
            3 => &[(6, "はい(Y)"), (7, "いいえ(N)"), CANCEL],
            4 => &[(6, "はい(Y)"), (7, "いいえ(N)")],
            5 => &[RETRY, CANCEL],
            6 => &[CANCEL, (10, "再実行(T)"), (11, "続行(C)")],
            _ => &[OK],
        };
        let names = buttons.iter().map(|button| button.1.to_string()).collect();
        self.log_text(&format!("message box: {}: {}", title, text));
        let answer = self.ask(Question { title, text, buttons: names, input: None });
        // Closing it is the same as its cancel button. Without that, it's the last one.
        let closed = buttons.iter().find(|button| button.0 == 2).or(buttons.last());
        let chosen = answer.button.and_then(|n| buttons.get(n)).or(closed);
        chosen.map_or(1, |button| button.0)
    }

    /// Makes a dialog and its controls from a template in the program
    fn new_dialog(&mut self, template: u32, parent: u32, procedure: u32, modeless: bool) -> u32 {
        let memory = &self.cpu.memory;
        // There are two kinds of templates
        let extended = memory.u32(template) == 0xffff_0001;
        let mut at = template;
        let mut next = |size: u32| {
            at += size;
            at - size
        };
        let (style, count) = if extended {
            next(12);
            (memory.u32(next(4)), memory.u16(next(2)))
        } else {
            let style = memory.u32(next(8));
            (style, memory.u16(next(2)))
        };
        next(4);
        let size = [memory.u16(next(2)), memory.u16(next(2))].map(i32::from);
        // A name can also be a number after 0xffff
        let name = |next: &mut dyn FnMut(u32) -> u32| {
            let first = memory.u16(next(2));
            if first == 0xffff {
                return (memory.u16(next(2)), String::new())
            }
            let mut letters = Vec::new();
            let mut letter = first;
            while letter != 0 {
                letters.push(letter);
                letter = memory.u16(next(2));
            }
            (0, String::from_utf16_lossy(&letters))
        };
        name(&mut next);
        name(&mut next);
        let title = name(&mut next).1;
        const HAS_FONT: u32 = 0x40;
        if style & HAS_FONT != 0 {
            next(if extended { 6 } else { 2 });
            name(&mut next);
        }
        let mut controls = Vec::new();
        for _ in 0..count {
            let here = next(0);
            next(here.wrapping_neg() & 3);
            let (style, id) = if extended {
                next(8);
                let style = memory.u32(next(4));
                next(8);
                (style, memory.u32(next(4)))
            } else {
                let style = memory.u32(next(8));
                next(8);
                (style, memory.u16(next(2)).into())
            };
            let (number, class) = name(&mut next);
            let control = match class.to_lowercase().as_str() {
                "button" => 0x80,
                "edit" | "richedit" | "richedit20w" => 0x81,
                "static" => 0x82,
                _ => number,
            };
            let title = name(&mut next).1;
            let more = memory.u16(next(2));
            next(more.into());
            controls.push(Window { title, style: style | CHILD, id, control, ..Window::default() });
        }
        let dialog = Some(Dialog { modeless, ..Dialog::default() });
        // (Its units depend on the font. This is about right.)
        let size = (size[0] * 7 / 4, size[1] * 15 / 8);
        let handle = self.new_window(Window { procedure, title, style, size, parent, dialog, ..Window::default() });
        for control in controls {
            self.new_window(Window { parent: handle, ..control });
        }
        handle
    }

    fn dialog_template(&self, module: u32, name: u32) -> Option<u32> {
        const DIALOG: u32 = 5;
        let module = self.module_at(module)?;
        let found = if name <= 0xffff {
            module.resource(&self.cpu.memory, DIALOG, name)
        } else {
            module.resource_named(&self.cpu.memory, DIALOG, &self.cpu.memory.wide(name))
        };
        found.map(|(address, _)| address)
    }

    /// Runs a dialog until it's closed
    fn run_dialog(&mut self, module: u32, name: u32, parent: u32, procedure: u32, parameter: u32) -> Reply {
        let Some(template) = self.dialog_template(module, name) else {
            return self.fail(error::RESOURCE_NAME_NOT_FOUND, u32::MAX).into()
        };
        let dialog = self.new_dialog(template, parent, procedure, false);
        let focus = self.user.windows.iter().find(|window| window.parent == dialog).map_or(0, |window| window.handle);
        let start = vec![dialog, message::INIT_DIALOG, focus, parameter];
        Reply::Call(procedure, start, Box::new(move |pc, _| pc.continue_dialog(dialog, 0)))
    }

    fn continue_dialog(&mut self, dialog: u32, times: u32) -> Reply {
        const TOO_OFTEN: u32 = 20;
        let result = match self.user.window(dialog).and_then(|window| window.dialog.as_ref()) {
            Some(state) => state.result,
            None => Some(0),
        };
        if let Some(result) = result.or((times == TOO_OFTEN).then_some(0)) {
            self.user.windows.retain(|window| window.handle != dialog && window.parent != dialog);
            return result.into()
        }
        let (command, control) = self.ask_dialog(dialog);
        let procedure = self.user.window(dialog).map_or(0, |window| window.procedure);
        let arguments = vec![dialog, message::COMMAND, command, control];
        Reply::Call(procedure, arguments, Box::new(move |pc, _| pc.continue_dialog(dialog, times + 1)))
    }

    /// Shows what's in a dialog as a question, and gives the button that was pressed: its number and handle
    fn ask_dialog(&mut self, dialog: u32) -> (u32, u32) {
        const CANCEL: u32 = 2;
        const READ_ONLY: u32 = 0x800;
        /// The kinds of buttons that can be pressed, and not switched on and off
        const PUSH_BUTTON: u32 = 1;
        let title = self.user.window(dialog).map_or(String::new(), |window| window.title.clone());
        let is_shown = move |window: &&Window| window.parent == dialog && window.style & VISIBLE != 0;
        let controls = || self.user.windows.iter().filter(is_shown);
        let is_input = |window: &&Window| window.control == 0x81 && window.style & READ_ONLY == 0;
        let field = controls().find(is_input).map(|window| window.handle);
        let texts = controls().filter(|window| matches!(window.control, 0x81 | 0x82) && !is_input(window));
        let texts = texts.map(|window| window.title.as_str()).filter(|text| !text.is_empty());
        let text = texts.collect::<Vec<_>>().join("\n");
        let buttons = controls().filter(|window| window.control == 0x80 && window.style & 0xf <= PUSH_BUTTON);
        let buttons: Vec<(u32, u32, String)> =
            buttons.map(|window| (window.id, window.handle, window.title.replace('&', ""))).collect();
        let input = field.and_then(|field| self.user.windows.iter().find(|window| window.handle == field));
        let input = input.map(|window| window.title.clone());
        let names = buttons.iter().map(|button| button.2.clone()).collect();
        self.log_text(&format!("dialog: {}: {}", title, text));
        let answer = self.ask(Question { title, text, buttons: names, input });
        if let Some(window) = field.and_then(|field| self.user.window(field)) {
            window.title = answer.input;
        }
        answer.button.and_then(|n| buttons.get(n)).map_or((CANCEL, 0), |&(id, handle, _)| (id, handle))
    }

    /// Asks what's in dialogs that run next to the program
    fn ask_dialogs(&mut self) {
        let waiting = |window: &&mut Window| {
            let is_new = window.dialog.as_ref().map_or(false, |dialog| dialog.modeless && !dialog.asked);
            window.style & VISIBLE != 0 && is_new
        };
        let Some(window) = self.user.windows.iter_mut().find(waiting) else { return };
        let handle = window.handle;
        if let Some(dialog) = &mut window.dialog {
            dialog.asked = true;
        }
        let (command, control) = self.ask_dialog(handle);
        self.user.messages.push_back(Message { window: handle, kind: message::COMMAND, values: [command, control] });
    }

    fn control(&mut self, dialog: u32, id: u32) -> Option<&mut Window> {
        self.user.windows.iter_mut().find(|window| window.parent == dialog && window.id == id)
    }

    fn write_rectangle(&mut self, out: u32, corners: [i32; 4]) {
        for (n, value) in (0..).zip(corners) {
            self.cpu.memory.set(out + 4 * n, value);
        }
    }

    fn rectangle(&mut self, window: u32, out: u32, inside: bool) -> bool {
        let corners = match self.user.window(window) {
            Some(window) if inside => [0, 0, window.inside().0, window.inside().1],
            Some(window) => {
                [window.place.0, window.place.1, window.place.0 + window.size.0, window.place.1 + window.size.1]
            },
            None if window == DESKTOP_WINDOW => [0, 0, DESKTOP.0, DESKTOP.1],
            None => return self.fail(error::INVALID_WINDOW_HANDLE, 0) != 0,
        };
        self.write_rectangle(out, corners);
        true
    }

    /// Moves points by where windows are
    fn map_points(&mut self, from: u32, to: u32, points: u32, count: u32) -> u32 {
        let mut corner = |window| self.user.window(window).map_or((0, 0), |window| window.corner());
        let (from, to) = (corner(from), corner(to));
        let (x, y) = (from.0 - to.0, from.1 - to.1);
        for at in (0..count.min(1000)).map(|n| points + 8 * n) {
            let memory = &mut self.cpu.memory;
            memory.set(at, memory.u32(at).wrapping_add(x as u32));
            memory.set(at + 4, memory.u32(at + 4).wrapping_add(y as u32));
        }
        pair(x, y)
    }

    fn window_value(&mut self, handle: u32, n: u32, new: Option<u32>) -> u32 {
        let Some(window) = self.user.window(handle) else { return self.fail(error::INVALID_WINDOW_HANDLE, 0) };
        let mut nothing = 0;
        let place = match n as i32 {
            -4 => &mut window.procedure,
            -6 => &mut window.instance,
            -8 => &mut window.parent,
            -12 => &mut window.id,
            -16 => &mut window.style,
            -20 => &mut window.other_style,
            -21 => &mut window.data,
            _ => window.more_data.get_mut(n as usize / 4).unwrap_or(&mut nothing),
        };
        let before = *place;
        if let Some(new) = new {
            *place = new;
        }
        before
    }

    /// How a screen can be used: 0 is the only way
    fn write_display_settings(&mut self, out: u32, wide: bool) -> bool {
        // (The names in front of it have 32 letters each)
        let at = out + if wide { 64 } else { 32 };
        let after = out + if wide { 168 } else { 104 };
        self.cpu.memory.set(at + 8, 0x005c_0000u32); // which of the fields count
        for (n, value) in (0..).zip([32, DESKTOP.0 as u32, DESKTOP.1 as u32, 0, 60]) {
            self.cpu.memory.set(after + 4 * n, value);
        }
        true
    }

    fn write_monitor(&mut self, out: u32, wide: bool) -> bool {
        let long = self.cpu.memory.u32(out) > 40;
        let (width, height) = DESKTOP;
        self.write_rectangle(out + 4, [0, 0, width, height]);
        // Without the task bar
        self.write_rectangle(out + 20, [0, 0, width, height - 40]);
        self.cpu.memory.set(out + 36, 1u32);
        if long {
            self.put_text(out + 40, 32, r"\\.\DISPLAY1", wide);
        }
        true
    }

    fn register_class(&mut self, name: u32, procedure: u32, more_data: u32, wide: bool) -> u32 {
        let name = self.class_name(name, wide);
        self.user.classes.retain(|class| class.name != name);
        self.user.classes.push(Class { name, procedure, more_data: more_data as usize });
        // (Programs can use this number instead of the name)
        0xc000 + self.user.classes.len() as u32
    }

    fn class_name(&self, name: u32, wide: bool) -> String {
        match name {
            0xc001..=0xffff => {
                let class = self.user.classes.get(name as usize - 0xc001);
                class.map_or(String::new(), |class| class.name.clone())
            },
            _ if wide => self.wide_text(name).to_lowercase(),
            _ => self.ansi_text(name).to_lowercase(),
        }
    }

    /// Whether a key is down as GetAsyncKeyState and GetKeyState tell it
    fn async_key_state(&mut self, key: u32) -> u32 {
        let key = key as usize & 0xff;
        let pressed = std::mem::take(&mut self.user.pressed[key]);
        if self.user.down[key] { 0xffff_8000 | u32::from(pressed) } else { pressed.into() }
    }

    fn key_state(&self, key: u32) -> u32 {
        let key = key as usize & 0xff;
        let toggled = u32::from(self.user.toggled[key]);
        if self.user.seen[key] { 0xffff_ff80 | toggled } else { toggled }
    }
}

impl User {
    /// What mouse messages tell about buttons and keys
    fn mouse_buttons(&self) -> u32 {
        let flags = [(1, 1), (2, 2), (SHIFT, 4), (CONTROL, 8), (4, 0x10)];
        flags.iter().filter(|(key, _)| self.down[usize::from(*key)]).map(|(_, flag)| flag).sum()
    }
}

functions! { FUNCTIONS, stdcall, pc:
    RegisterClassW(class) {
        let field = |n: u32| pc.cpu.memory.u32(class + 4 * n);
        let (procedure, more_data, name) = (field(1), field(3), field(9));
        pc.register_class(name, procedure, more_data, true)
    }
    RegisterClassA(class) {
        let field = |n: u32| pc.cpu.memory.u32(class + 4 * n);
        let (procedure, more_data, name) = (field(1), field(3), field(9));
        pc.register_class(name, procedure, more_data, false)
    }
    RegisterClassExW(class) {
        let field = |n: u32| pc.cpu.memory.u32(class + 4 * n);
        let (procedure, more_data, name) = (field(2), field(4), field(10));
        pc.register_class(name, procedure, more_data, true)
    }
    RegisterClassExA(class) {
        let field = |n: u32| pc.cpu.memory.u32(class + 4 * n);
        let (procedure, more_data, name) = (field(2), field(4), field(10));
        pc.register_class(name, procedure, more_data, false)
    }
    UnregisterClassA(_class, _instance) { true }
    UnregisterClassW(_class, _instance) { true }
    CreateWindowExW(_other, class, title, _style, _x, _y, _width, _height, _parent, _menu, _instance, _parameter) {
        let (class, title) = (pc.class_name(class, true), if title == 0 { String::new() } else { pc.wide_text(title) });
        let arguments = pc.cpu.now.regs[crate::cpu::ESP] + 4;
        pc.create_window(class, title, arguments)
    }
    CreateWindowExA(_other, class, title, _style, _x, _y, _width, _height, _parent, _menu, _instance, _parameter) {
        let class = pc.class_name(class, false);
        let title = if title == 0 { String::new() } else { pc.ansi_text(title) };
        let arguments = pc.cpu.now.regs[crate::cpu::ESP] + 4;
        pc.create_window(class, title, arguments)
    }
    DestroyWindow(window) { pc.destroy_window(window) }
    ShowWindow(window, how) {
        let was_visible = pc.user.window(window).map_or(false, |window| window.style & VISIBLE != 0);
        match pc.place_window(window, None, None, Some(how != 0), 1) {
            Reply::Call(function, arguments, then) => {
                let then: super::Then = Box::new(move |pc, value| match then(pc, value) {
                    Reply::Value(_) => was_visible.into(),
                    reply => reply,
                });
                Reply::Call(function, arguments, then)
            },
            _ => was_visible.into(),
        }
    }
    UpdateWindow(_window) { true }
    InvalidateRect(_window, _rectangle, _erase) { true }
    ValidateRect(_window, _rectangle) { true }
    RedrawWindow(_window, _rectangle, _region, _flags) { true }
    BeginPaint(_window, out) {
        pc.cpu.memory.fill(out, 64, 0);
        pc.cpu.memory.set(out, SCREEN_CONTEXT);
        SCREEN_CONTEXT
    }
    EndPaint(_window, _paint) { true }
    MoveWindow(window, x, y, width, height, _repaint) {
        pc.place_window(window, Some((x as i32, y as i32)), Some((width as i32, height as i32)), None, 1)
    }
    SetWindowPos(window, _after, x, y, width, height, flags) {
        let place = (flags & 2 == 0).then_some((x as i32, y as i32));
        let size = (flags & 1 == 0).then_some((width as i32, height as i32));
        let show = match flags & 0xc0 {
            0x40 => Some(true),
            0x80 => Some(false),
            _ => None,
        };
        pc.place_window(window, place, size, show, 1)
    }
    AdjustWindowRect(rectangle, style, _menu) {
        let by = frame(style);
        for (n, sign) in (0..).zip([-1, -1, 1, 1]) {
            let at = rectangle + 4 * n as u32;
            let value = pc.cpu.memory.get::<i32>(at) + sign * by[n];
            pc.cpu.memory.set(at, value);
        }
        true
    }
    AdjustWindowRectEx(rectangle, style, _menu, _other_style) {
        let by = frame(style);
        for (n, sign) in (0..).zip([-1, -1, 1, 1]) {
            let at = rectangle + 4 * n as u32;
            let value = pc.cpu.memory.get::<i32>(at) + sign * by[n];
            pc.cpu.memory.set(at, value);
        }
        true
    }
    GetClientRect(window, out) { pc.rectangle(window, out, true) }
    GetWindowRect(window, out) { pc.rectangle(window, out, false) }
    ClientToScreen(window, point) {
        pc.map_points(window, 0, point, 1);
        true
    }
    ScreenToClient(window, point) {
        pc.map_points(0, window, point, 1);
        true
    }
    MapWindowPoints(from, to, points, count) { pc.map_points(from, to, points, count) }
    SetWindowTextA(window, text) {
        let text = pc.ansi_text(text);
        pc.set_title(window, text)
    }
    SetWindowTextW(window, text) {
        let text = pc.wide_text(text);
        pc.set_title(window, text)
    }
    GetWindowTextA(window, out, size) {
        let text = pc.user.window(window).map_or(String::new(), |window| window.title.clone());
        pc.put_text(out, size, &text, false)
    }
    GetWindowTextW(window, out, size) {
        let text = pc.user.window(window).map_or(String::new(), |window| window.title.clone());
        pc.put_text(out, size, &text, true)
    }
    GetWindowTextLengthW(window) {
        pc.user.window(window).map_or(0, |window| window.title.encode_utf16().count() as u32)
    }
    GetWindowLongA(window, n) { pc.window_value(window, n, None) }
    GetWindowLongW(window, n) { pc.window_value(window, n, None) }
    SetWindowLongA(window, n, value) { pc.window_value(window, n, Some(value)) }
    SetWindowLongW(window, n, value) { pc.window_value(window, n, Some(value)) }
    GetParent(window) { pc.user.window(window).map_or(0, |window| window.parent) }
    IsWindow(window) { pc.user.window(window).is_some() }
    IsWindowVisible(window) { pc.user.window(window).map_or(false, |window| window.style & VISIBLE != 0) }
    IsIconic(_window) { false }
    IsZoomed(_window) { false }
    GetWindowThreadProcessId(_window, process) {
        if process != 0 {
            pc.cpu.memory.set(process, super::kernel::PROCESS_ID);
        }
        4
    }
    GetDesktopWindow() { DESKTOP_WINDOW }
    GetActiveWindow() { pc.user.main_window().map_or(0, |window| window.handle) }
    GetForegroundWindow() { pc.user.main_window().map_or(0, |window| window.handle) }
    GetFocus() { pc.user.main_window().map_or(0, |window| window.handle) }
    SetFocus(_window) { pc.user.main_window().map_or(0, |window| window.handle) }
    SetActiveWindow(_window) { pc.user.main_window().map_or(0, |window| window.handle) }
    SetForegroundWindow(_window) { true }
    BringWindowToTop(_window) { true }
    AllowSetForegroundWindow(_process) { true }
    FlashWindow(_window, _invert) { false }
    EnableWindow(_window, _enable) { false }
    FindWindowA(_class, _title) { 0 }
    FindWindowW(_class, _title) { 0 }

    DefWindowProcA(window, kind, first, second) { pc.default_reply(window, kind, first, second) }
    DefWindowProcW(window, kind, first, second) { pc.default_reply(window, kind, first, second) }
    CallWindowProcA(procedure, window, kind, first, second) {
        Reply::Call(procedure, vec![window, kind, first, second], Box::new(|_, value| value.into()))
    }
    CallWindowProcW(procedure, window, kind, first, second) {
        Reply::Call(procedure, vec![window, kind, first, second], Box::new(|_, value| value.into()))
    }
    PeekMessageA(out, window, first, last, how) { pc.peek_message(out, window, first, last, how & 1 != 0) }
    PeekMessageW(out, window, first, last, how) { pc.peek_message(out, window, first, last, how & 1 != 0) }
    GetMessageA(out, window, first, last) { pc.get_message(out, window, first, last) }
    GetMessageW(out, window, first, last) { pc.get_message(out, window, first, last) }
    WaitMessage() {
        pc.wait_for_message(0, 0, 10)
    }
    MsgWaitForMultipleObjects(count, handles, _all, milliseconds, _mask) {
        pc.wait_for_message(count, handles, milliseconds)
    }
    MsgWaitForMultipleObjectsEx(count, handles, milliseconds, _mask, _flags) {
        pc.wait_for_message(count, handles, milliseconds)
    }
    TranslateMessage(message) { pc.translate(message) }
    DispatchMessageA(message) {
        let field = |n: u32| pc.cpu.memory.u32(message + 4 * n);
        let (window, kind, first, second) = (field(0), field(1), field(2), field(3));
        if window == 0 { 0.into() } else { pc.send(window, kind, first, second) }
    }
    DispatchMessageW(message) {
        let field = |n: u32| pc.cpu.memory.u32(message + 4 * n);
        let (window, kind, first, second) = (field(0), field(1), field(2), field(3));
        if window == 0 { 0.into() } else { pc.send(window, kind, first, second) }
    }
    SendMessageA(window, kind, first, second) { pc.send(window, kind, first, second) }
    SendMessageW(window, kind, first, second) { pc.send(window, kind, first, second) }
    PostMessageA(window, kind, first, second) {
        pc.user.messages.push_back(Message { window, kind, values: [first, second] });
        true
    }
    PostMessageW(window, kind, first, second) {
        pc.user.messages.push_back(Message { window, kind, values: [first, second] });
        true
    }
    PostThreadMessageA(_thread, _kind, _first, _second) { true }
    PostThreadMessageW(_thread, _kind, _first, _second) { true }
    PostQuitMessage(code) { pc.user.quit = Some(code) }
    RegisterWindowMessageA(_name) { 0xc123 }
    RegisterWindowMessageW(_name) { 0xc123 }
    GetQueueStatus(_flags) { if pc.has_message() { 0x00ff_00ff } else { 0 } }
    GetInputState() { !pc.user.messages.is_empty() }
    GetMessageTime() { (pc.time_since_boot() / MILLISECOND) as u32 }
    GetMessagePos() { pair(pc.user.mouse.0, pc.user.mouse.1) }
    SetWindowsHookExA(_kind, _function, _module, _thread) { 0x1_0005 }
    SetWindowsHookExW(_kind, _function, _module, _thread) { 0x1_0005 }
    UnhookWindowsHookEx(_hook) { true }
    CallNextHookEx(_hook, _code, _first, _second) { 0 }

    GetAsyncKeyState(key) {
        pc.poll();
        pc.async_key_state(key)
    }
    GetKeyState(key) { pc.key_state(key) }
    GetKeyboardState(out) {
        for key in 0..256 {
            let state = pc.key_state(key) as u8;
            pc.cpu.memory.set(out + key, state);
        }
        true
    }
    MapVirtualKeyA(code, kind) { if kind == 0 { scan_code(code as u8).0.into() } else { 0 } }
    MapVirtualKeyW(code, kind) { if kind == 0 { scan_code(code as u8).0.into() } else { 0 } }
    keybd_event(key, scan, flags, _extra) {
        const EXTENDED: u32 = 1;
        const UP: u32 = 2;
        let key = key as u8;
        // Without a number for the key, Windows looks it up, but it doesn't add that it's an extended one
        let scan = if scan as u8 == 0 { scan_code(key).0 } else { scan as u8 };
        pc.user.key(key, scan, flags & EXTENDED != 0, flags & UP == 0);
    }
    mouse_event(_flags, _x, _y, _data, _extra) {}
    GetCursorPos(out) {
        pc.poll();
        let (x, y) = pc.user.mouse;
        pc.cpu.memory.set(out, x);
        pc.cpu.memory.set(out + 4, y);
        true
    }
    SetCursorPos(x, y) {
        pc.user.mouse = (x as i32, y as i32);
        true
    }
    SetCursor(_cursor) { CURSOR }
    GetCursor() { CURSOR }
    ShowCursor(show) { if show != 0 { 0 } else { -1 } }
    ClipCursor(_rectangle) { true }
    SetCapture(window) { std::mem::replace(&mut pc.user.capture, window) }
    GetCapture() { pc.user.capture }
    ReleaseCapture() {
        pc.user.capture = 0;
        true
    }
    LoadCursorA(_instance, _name) { CURSOR }
    LoadCursorW(_instance, _name) { CURSOR }
    LoadCursorFromFileW(_path) { CURSOR }
    LoadIconA(_instance, _name) { CURSOR }
    LoadIconW(_instance, _name) { CURSOR }
    LoadImageA(_instance, _name, _kind, _width, _height, _flags) { CURSOR }
    LoadImageW(_instance, _name, _kind, _width, _height, _flags) { CURSOR }
    DestroyCursor(_cursor) { true }
    DestroyIcon(_icon) { true }
    GetRawInputDeviceList(_list, count, _size) {
        pc.cpu.memory.set(count, 0u32);
        0
    }
    GetRawInputDeviceInfoA(_device, _command, _data, _size) { -1 }
    GetRawInputDeviceInfoW(_device, _command, _data, _size) { -1 }
    RegisterRawInputDevices(_devices, _count, _size) { true }
    GetRawInputData(_input, _command, _data, _size, _header) { -1 }
    GetKeyboardLayout(_thread) { 0x0411_0411 }
    GetDoubleClickTime() { 500 }

    GetSystemMetrics(what) {
        match what {
            0 | 16 | 59 | 61 | 78 => DESKTOP.0,
            1 | 60 | 62 | 79 => DESKTOP.1,
            17 => DESKTOP.1 - 63,
            4 => 23,
            5 | 6 | 45 | 46 => 1,
            7 | 8 => 3,
            13 | 14 | 11 | 12 => 32,
            19 | 75 => 1,
            32 | 33 => 4,
            43 => 3,
            80 | 81 => 1,
            _ => 0,
        }
    }
    GetDC(_window) { SCREEN_CONTEXT }
    GetWindowDC(_window) { SCREEN_CONTEXT }
    ReleaseDC(_window, _context) { true }
    DrawTextW(_context, _text, _length, _rectangle, _format) { 16 }
    DrawTextA(_context, _text, _length, _rectangle, _format) { 16 }
    FillRect(_context, _rectangle, _brush) { true }
    GetSysColor(_n) { 0x00f0_f0f0 }
    MonitorFromWindow(_window, _flags) { MONITOR }
    MonitorFromPoint(_x, _y, _flags) { MONITOR }
    MonitorFromRect(_rectangle, _flags) { MONITOR }
    GetMonitorInfoA(_monitor, out) { pc.write_monitor(out, false) }
    GetMonitorInfoW(_monitor, out) { pc.write_monitor(out, true) }
    EnumDisplayMonitors(_context, _clip, function, parameter) {
        let rectangle = pc.allocate(16);
        pc.write_rectangle(rectangle, [0, 0, DESKTOP.0, DESKTOP.1]);
        Reply::Call(function, vec![MONITOR, 0, rectangle, parameter], Box::new(|_, _| 1.into()))
    }
    EnumDisplayDevicesA(_device, n, out, _flags) {
        if n == 0 {
            pc.put_text(out + 4, 32, r"\\.\DISPLAY1", false);
            pc.put_text(out + 36, 128, "Display", false);
            // It's the main one, and in use
            pc.cpu.memory.set(out + 164, 5u32);
        }
        n == 0
    }
    EnumDisplaySettingsA(_device, n, out) { (n == 0 || n >= u32::MAX - 1) && pc.write_display_settings(out, false) }
    EnumDisplaySettingsW(_device, n, out) { (n == 0 || n >= u32::MAX - 1) && pc.write_display_settings(out, true) }
    EnumDisplaySettingsExW(_device, n, out, _flags) {
        (n == 0 || n >= u32::MAX - 1) && pc.write_display_settings(out, true)
    }
    ChangeDisplaySettingsA(_mode, _flags) { 0 }
    ChangeDisplaySettingsW(_mode, _flags) { 0 }
    ChangeDisplaySettingsExW(_device, _mode, _window, _flags, _parameter) { 0 }
    SystemParametersInfoA(_action, _number, _data, _flags) { false }
    SystemParametersInfoW(_action, _number, _data, _flags) { false }
    SetProcessDPIAware() { true }

    OpenClipboard(_window) { true }
    CloseClipboard() { true }
    EmptyClipboard() {
        pc.user.clipboard.clear();
        true
    }
    SetClipboardData(format, data) {
        // (The program's own clipboard: the real one isn't its business)
        pc.user.clipboard.push((format, data));
        data
    }
    GetClipboardData(format) {
        pc.user.clipboard.iter().find(|known| known.0 == format).map_or(0, |known| known.1)
    }
    IsClipboardFormatAvailable(format) { pc.user.clipboard.iter().any(|known| known.0 == format) }

    MessageBoxA(_window, text, title, kind) {
        let title = if title == 0 { "エラー".into() } else { pc.ansi_text(title) };
        let text = if text == 0 { String::new() } else { pc.ansi_text(text) };
        pc.message_box(text, title, kind)
    }
    MessageBoxW(_window, text, title, kind) {
        let title = if title == 0 { "エラー".into() } else { pc.wide_text(title) };
        let text = if text == 0 { String::new() } else { pc.wide_text(text) };
        pc.message_box(text, title, kind)
    }
    MessageBeep(_kind) { true }
    DialogBoxParamA(module, name, parent, procedure, parameter) {
        pc.run_dialog(module, name, parent, procedure, parameter)
    }
    DialogBoxParamW(module, name, parent, procedure, parameter) {
        pc.run_dialog(module, name, parent, procedure, parameter)
    }
    CreateDialogParamW(module, name, parent, procedure, parameter) {
        match pc.dialog_template(module, name) {
            Some(template) => {
                let dialog = pc.new_dialog(template, parent, procedure, true);
                let start = vec![dialog, message::INIT_DIALOG, 0, parameter];
                Reply::Call(procedure, start, Box::new(move |_, _| dialog.into()))
            },
            None => pc.fail(error::RESOURCE_NAME_NOT_FOUND, 0).into(),
        }
    }
    EndDialog(dialog, result) {
        let dialog = pc.user.window(dialog).and_then(|window| window.dialog.as_mut());
        let known = dialog.is_some();
        if let Some(dialog) = dialog {
            dialog.result = Some(result);
        }
        known
    }
    IsDialogMessageW(dialog, message) {
        // Only the ones that `ask_dialogs` made
        let field = |n: u32| pc.cpu.memory.u32(message + 4 * n);
        let (window, kind, first, second) = (field(0), field(1), field(2), field(3));
        if window == dialog && dialog != 0 {
            let procedure = pc.user.window(window).map_or(0, |window| window.procedure);
            if procedure == 0 {
                return 0.into()
            }
            Reply::Call(procedure, vec![window, kind, first, second], Box::new(|_, _| 1.into()))
        } else {
            0.into()
        }
    }
    GetDlgItem(dialog, id) { pc.control(dialog, id).map_or(0, |window| window.handle) }
    GetDlgCtrlID(window) { pc.user.window(window).map_or(0, |window| window.id) }
    SetDlgItemTextA(dialog, id, text) {
        let text = pc.ansi_text(text);
        pc.control(dialog, id).map(|window| window.title = text).is_some()
    }
    SetDlgItemTextW(dialog, id, text) {
        let text = pc.wide_text(text);
        pc.control(dialog, id).map(|window| window.title = text).is_some()
    }
    GetDlgItemTextA(dialog, id, out, size) {
        let text = pc.control(dialog, id).map_or(String::new(), |window| window.title.clone());
        pc.put_text(out, size, &text, false)
    }
    GetDlgItemTextW(dialog, id, out, size) {
        let text = pc.control(dialog, id).map_or(String::new(), |window| window.title.clone());
        pc.put_text(out, size, &text, true)
    }
    SendDlgItemMessageW(dialog, id, kind, first, second) {
        let control = pc.control(dialog, id).map_or(0, |window| window.handle);
        pc.send(control, kind, first, second)
    }
}
