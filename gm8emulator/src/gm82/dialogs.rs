//! Windows_Dialogs.dll ("GM Windows Dialogs"): Windows' message, input, file, colour, font and search dialogs for
//! GameMaker 8. Written after the extension's list of functions and constants and what such dialogs do in Delphi
//! programs; nothing is taken from the extension itself.
//!
//! Messages and input boxes are shown like GM8's own (see game/dialogs.rs). The others are closed at once without
//! choosing anything, and only remember what the game set.

use super::{real, text};
use crate::{
    game::{
        dialogs::{Answer, Dialog},
        Game,
    },
    gml::{Function, Value},
};
use std::collections::HashMap;

#[derive(Default)]
pub struct State {
    /// What wd_message_show will say
    message: Vec<u8>,
    /// What was typed into the last wd_input_query
    typed: Option<crate::gml::String>,
    /// What was set for the dialogs that aren't shown, under the name of the function that set it
    set: HashMap<&'static str, Value>,
    /// The options that were set, under the same names and the option's number
    options: HashMap<(&'static str, i32), bool>,
}

/// The buttons' names, by the extension's constants from 1 (wd_mb_ok) on
const BUTTONS: [&str; 7] = ["OK", "Cancel", "Yes", "No", "Abort", "Retry", "Ignore"];
const OK: i32 = 1;
const CANCEL: i32 = 2;
const NO: i32 = 4;

/// `set` and `get` functions for something that has no effect here, and what it is to begin with
macro_rules! remembered {
    ($sym:expr, $($set:literal, $get:literal = $first:expr;)*) => {
        match $sym {
            $(
                $set => Some(Function::Engine(|game, args| {
                    if let Some(value) = args.get(0) {
                        game.gm82.dialogs.set.insert($set, value.clone());
                    }
                    Ok(1.0.into())
                })),
                $get => Some(Function::Volatile(|game, _| {
                    Ok(game.gm82.dialogs.set.get($set).cloned().unwrap_or_else(|| $first.into()))
                })),
            )*
            _ => None,
        }
    };
}

/// The same for options, which have a number
macro_rules! options {
    ($sym:expr, $($set:literal, $get:literal;)*) => {
        match $sym {
            $(
                $set => Some(Function::Engine(|game, args| {
                    game.gm82.dialogs.options.insert(($set, real(args, 0) as i32), real(args, 1) != 0.0);
                    Ok(1.0.into())
                })),
                $get => Some(Function::Volatile(|game, args| {
                    let option = ($set, real(args, 0) as i32);
                    Ok(game.gm82.dialogs.options.get(&option).copied().unwrap_or(false).into())
                })),
            )*
            _ => None,
        }
    };
}

/// The function of the DLL with this name
pub fn lookup(sym: &str) -> Option<Function> {
    Some(match sym {
        "__wd_init" => super::reals!(|| 1.0),
        "__wd_message_simple" => Function::Engine(|game, args| {
            let text = game.decode_str(text(args, 0)).into_owned();
            game.ask(Dialog::Message { text });
            Ok(1.0.into())
        }),
        "wd_message_set_text" => Function::Engine(|game, args| {
            game.gm82.dialogs.message = text(args, 0).to_vec();
            Ok(1.0.into())
        }),
        // The kind of picture beside the text, and up to three buttons (and where on the screen)
        "__wd_message_show" | "__wd_message_show_pos" => {
            Function::Engine(|game, args| Ok(show_message(game, [1, 2, 3].map(|i| real(args, i) as i32)).into()))
        },
        // The title, the question and what's in the field to begin with
        "__wd_input_box" => Function::Engine(|game, args| Ok(input(game, args).1.into())),
        "__wd_input_query" => Function::Engine(|game, args| {
            let (answer, typed) = input(game, args);
            game.gm82.dialogs.typed = Some(typed);
            Ok((answer.button == 1).into())
        }),
        "wd_input_query_get_text" => {
            Function::Volatile(|game, _| Ok(game.gm82.dialogs.typed.clone().map_or("".into(), Value::from)))
        },

        // Closed without choosing, and no button of the search dialogs is ever pressed
        "__wd_color_dialog_show" | "__wd_open_dialog_show" | "__wd_save_dialog_show" | "__wd_open_picture_show"
        | "__wd_save_picture_show" | "__wd_font_dialog_show" | "__wd_find_dialog_show" | "__wd_find_dialog_show_pos"
        | "__wd_replace_dialog_show" | "__wd_replace_dialog_show_pos" | "wd_find_dialog_hide" | "wd_find_dialog_find"
        | "wd_replace_dialog_hide" | "wd_replace_dialog_find" | "wd_replace_dialog_replace" => super::reals!(|| 0.0),
        _ => {
            return remembered!(sym,
                "wd_color_dialog_set_color", "wd_color_dialog_get_color" = 0.0;
                "wd_open_dialog_set_file", "wd_open_dialog_get_file" = "";
                "wd_save_dialog_set_file", "wd_save_dialog_get_file" = "";
                "wd_open_picture_set_file", "wd_open_picture_get_file" = "";
                "wd_save_picture_set_file", "wd_save_picture_get_file" = "";
                "wd_find_dialog_set_text", "wd_find_dialog_get_text" = "";
                "wd_replace_dialog_set_text", "wd_replace_dialog_get_text" = "";
                "wd_replace_dialog_set_replace", "wd_replace_dialog_get_replace" = "";
                "wd_font_dialog_set_color", "wd_font_dialog_get_color" = 0.0;
                "wd_font_dialog_set_size", "wd_font_dialog_get_size" = 8.0;
                "wd_font_dialog_set_name", "wd_font_dialog_get_name" = "MS Sans Serif";
                "wd_font_dialog_set_style", "wd_font_dialog_get_style" = 0.0;
            )
            .or_else(|| {
                options!(sym,
                    "wd_find_dialog_set_option", "wd_find_dialog_get_option";
                    "wd_replace_dialog_set_option", "wd_replace_dialog_get_option";
                )
            })
            .or_else(|| {
                // The folder, kinds of files, title and options of a dialog that isn't shown can't be asked for
                let file_dialog = ["wd_open_dialog_", "wd_save_dialog_", "wd_open_picture_", "wd_save_picture_"];
                let set = file_dialog.iter().find_map(|name| sym.strip_prefix(name))?;
                let known = ["set_folder", "set_filter", "set_extension", "set_caption", "set_option"].contains(&set);
                known.then(|| super::reals!(|| 1.0))
            })
        },
    })
}

/// Shows the message with these buttons, and gives the one that was pressed
fn show_message(game: &mut Game, wanted: [i32; 3]) -> f64 {
    let text = game.decode_str(&game.gm82.dialogs.message).into_owned();
    let label = |button: i32| BUTTONS.get(usize::try_from(button - 1).ok()?).map(|label| label.to_string());
    let answer = game.ask(Dialog::Buttons { text, buttons: wanted.map(label) });
    let pressed = usize::from(answer.button).checked_sub(1).and_then(|i| wanted.get(i).copied());
    // Closing the window counts as the button that Esc presses
    f64::from(pressed.unwrap_or_else(|| *[CANCEL, NO].iter().find(|button| wanted.contains(button)).unwrap_or(&OK)))
}

/// Asks for a line of text. Closing the box gives what was in it at first.
fn input(game: &mut Game, args: &[Value]) -> (Answer, crate::gml::String) {
    let [title, question, first] = [0, 1, 2].map(|i| game.decode_str(text(args, i)).into_owned());
    let text = [title, question].iter().filter(|line| !line.is_empty()).cloned().collect::<Vec<_>>().join("\n");
    let answer = game.ask(Dialog::Input { text, default: first, number: false });
    let typed = game.encode_typed(&answer.text);
    (answer, typed)
}
