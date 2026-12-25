//! GM8's pop-up boxes: show_message, show_message_ext, show_question, get_string and get_integer, which the "Display
//! Message" and "If a question" actions use too (local change for the IWannaOpen port; upstream OpenGMK has none of
//! them). GM8 shows them in a window of their own, and the game waits until the player closes it. Here a front end
//! shows them (the Android app shows Android dialogs, see `set_handler`). Without one, as on the PC, they're logged and
//! answered from GM8DEV_ANSWERS (see devtest.rs), or as if the player pressed the first button and kept any default
//! text, so that test runs go on.

use std::sync::OnceLock;

/// A box the game shows. The texts are ready to show: GM8's "#" for a new line is a line break, and the "&" that marks
/// a button's shortcut key is gone.
#[derive(Clone, Debug)]
pub enum Dialog {
    /// show_message: the text and OK
    Message { text: String },
    /// show_message_ext: up to three buttons, `None` where the game left one out
    Buttons { text: String, buttons: [Option<String>; 3] },
    /// show_question: Yes (button 1) and No (button 2)
    Question { text: String },
    /// One of Windows' own boxes, which only programs in the small PC show (see pc.rs): up to three buttons with
    /// Windows' words for them, which are in the player's language, by number: 1 is OK, 2 Cancel, 3 Abort, 4 Retry,
    /// 5 Ignore, 6 Yes, 7 No, 10 Try Again and 11 Continue
    MessageBox { text: String, buttons: [Option<u8>; 3] },
    /// get_string, or get_integer if `number`: a field holding `default` to begin with, and OK
    Input { text: String, default: String, number: bool },
}

/// How the player closed a box
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    /// The button pressed, counting from 1 (OK and Yes are 1, No is 2), or 0 if the box was closed without one, as Esc
    /// does in GM8
    pub button: u8,
    /// What was typed in an input box
    pub text: String,
}

impl Dialog {
    /// The answer when the box is closed without a button: any default text stays.
    pub fn closed(&self) -> Answer {
        Answer { button: 0, text: self.default_text() }
    }

    /// The answer when the first button is pressed, keeping any default text (GM8 gives Enter to that button).
    pub fn first_button(&self) -> Answer {
        let button = match self {
            Self::Buttons { buttons, .. } => buttons.iter().position(Option::is_some).map_or(0, |i| i as u8 + 1),
            _ => 1,
        };
        Answer { button, text: self.default_text() }
    }

    fn default_text(&self) -> String {
        match self {
            Self::Input { default, .. } => default.clone(),
            _ => String::new(),
        }
    }
}

type Handler = Box<dyn Fn(&Dialog) -> Answer + Send + Sync>;

static HANDLER: OnceLock<Handler> = OnceLock::new();

/// Lets the front end show the boxes: `handler` shows one and returns once the player has closed it. It's called on the
/// game's thread, which waits for it as GM8 does. Only the first call counts.
pub fn set_handler(handler: impl Fn(&Dialog) -> Answer + Send + Sync + 'static) {
    let _ = HANDLER.set(Box::new(handler));
}

/// Shows a box and returns the player's answer.
pub fn ask(dialog: Dialog) -> Answer {
    if let Some(handler) = HANDLER.get() {
        return handler(&dialog)
    }
    let answer = match crate::devtest::take_dialog_answer() {
        Some(text) => match dialog {
            Dialog::Input { .. } => Answer { button: 1, text },
            _ => Answer { button: text.trim().parse().unwrap_or(1), text: String::new() },
        },
        None => dialog.first_button(),
    };
    eprintln!("pop-up box {:?} answered with {:?}", dialog, answer);
    answer
}

/// The text of a box as GM8 shows it: "#" starts a new line, and "\#" is a "#".
pub fn message_text(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&'#') => {
                chars.next();
                shown.push('#');
            },
            '#' => shown.push('\n'),
            c => shown.push(c),
        }
    }
    shown
}

/// A button's label as GM8 shows it: an "&" marks the next character as the button's shortcut key, and "&&" is an "&".
pub fn button_label(label: &str) -> String {
    let mut shown = String::with_capacity(label.len());
    let mut chars = label.chars();
    while let Some(c) = chars.next() {
        match c {
            '&' => shown.extend(chars.next()),
            c => shown.push(c),
        }
    }
    shown
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texts_as_gm8_shows_them() {
        assert_eq!(message_text("Line 1#Line 2"), "Line 1\nLine 2");
        assert_eq!(message_text(r"No. \#1#done\"), "No. #1\ndone\\");
        assert_eq!(button_label("&Yes"), "Yes");
        assert_eq!(button_label("Save && &quit"), "Save & quit");
        assert_eq!(button_label("trailing&"), "trailing");
    }

    #[test]
    fn default_answers() {
        let buttons = Dialog::Buttons { text: String::new(), buttons: [None, Some("B".into()), Some("C".into())] };
        assert_eq!(buttons.first_button(), Answer { button: 2, text: String::new() });
        assert_eq!(buttons.closed().button, 0);
        let input = Dialog::Input { text: "Name?".into(), default: "Kid".into(), number: false };
        assert_eq!(input.first_button(), Answer { button: 1, text: "Kid".into() });
        assert_eq!(input.closed(), Answer { button: 0, text: "Kid".into() });
    }
}
