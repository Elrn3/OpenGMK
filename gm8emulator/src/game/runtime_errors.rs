//! What happens after a runtime error (local change for the Android port, not upstream).
//!
//! In GM8 a runtime error doesn't have to end the game. Unless the game is set to "Abort on all error messages", the
//! player can ignore the error (or never sees it, when "Display error messages" is off), and the game goes on
//! without the rest of the action that failed. Some games depend on this, for example by going to a room that doesn't
//! exist when they start. Upstream OpenGMK ends the game on every error, which is right for making TASes, so this is
//! only done when a front end that just plays games sets `Game::ignore_errors`.

use crate::{
    game::{Game, GetAsset},
    gml::{
        self, mappings::find_function_by_address, runtime::Instruction, Context, FunctionPtr, FunctionTryFromEnum, Value,
    },
};
use std::{rc::Rc, sync::Mutex};

/// Messages of ignored errors that the front end hasn't taken yet (the Android app shows them briefly)
static IGNORED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Takes the messages of the errors ignored since the last call.
pub fn take_ignored_errors() -> Vec<String> {
    IGNORED.lock().map(|mut ignored| std::mem::take(&mut *ignored)).unwrap_or_default()
}

impl Game {
    /// Handles a runtime error that happened at the place `place` describes. Returns the error if it ends the game;
    /// otherwise it's logged and passed on to the front end, and the caller goes on as GM8 would.
    pub fn runtime_error(&mut self, error: gml::Error, place: impl FnOnce(&Game) -> String) -> gml::Result<()> {
        if !self.ignore_errors || self.abort_on_errors {
            return Err(error)
        }
        let message = format!("{} ({})", error, place(self));
        self.note_error(message);
        Ok(())
    }

    /// Runs the creation code of a room or an instance. A mistake in it doesn't end the game either.
    pub fn run_creation_code(
        &mut self,
        code: Result<Rc<[Instruction]>, String>,
        context: &mut Context,
        place: impl FnOnce(&Game) -> String,
    ) -> gml::Result<()> {
        let result = match code {
            Ok(code) => self.execute(&code, context).map(|_| ()),
            Err(message) => Err(gml::Error::FunctionError("compiler".into(), message)),
        };
        result.or_else(|error| self.runtime_error(error, place))
    }

    /// Handles an error that a built-in function has reported. GM8 shows it like the others, but then goes on with the
    /// code, and the function gives 0. I Wanna Be The Guy: Remastered, for one, looks at error_occurred after
    /// surface_set_target.
    pub(crate) fn function_error<T: FunctionTryFromEnum>(
        &mut self,
        error: gml::Error,
        function: &FunctionPtr<T>,
    ) -> gml::Result<Value> {
        match error {
            // GM8 finds this one when it compiles the code, so none of that runs
            gml::Error::WrongArgumentCount(..) => Err(error),
            gml::Error::FunctionError(..) => self.goes_on_after(error),
            _ if !self.ignore_errors || self.abort_on_errors => Err(error),
            _ => {
                let name = find_function_by_address(function).map_or("", |(_, name)| name);
                self.goes_on_after(gml::Error::FunctionError(name.into(), error.to_string()))
            },
        }
    }

    /// Handles an error after which GM8 goes on with the next statement, once the player has ignored it: one that the
    /// game shows itself, or a mistake in code that it has compiled. The function that made it gives 0.
    pub fn goes_on_after(&mut self, error: gml::Error) -> gml::Result<Value> {
        if !self.ignore_errors || self.abort_on_errors {
            return Err(error)
        }
        self.note_error(error.to_string());
        Ok(Default::default())
    }

    /// Lets the game know of an error through its variables, and the front end too unless the game has turned the
    /// messages off (GM8.2's error_set_enabled)
    fn note_error(&mut self, message: String) {
        eprintln!("ERROR (ignored, as GM8 allows): {}", message);
        self.error_occurred = true;
        self.error_last = match self.encode_str_maybe(&message) {
            Some(bytes) => bytes.into_owned().into(),
            None => message.as_str().into(),
        };
        if !self.gm82.core.show_errors {
            return
        }
        if let Ok(mut ignored) = IGNORED.lock() {
            // A game can make the same error every frame: keep only a few for the front end
            if ignored.len() < 10 {
                ignored.push(message);
            }
        }
    }

    /// Describes an action like GM8's error messages do, e.g. "action 2 of the Step event of object player".
    pub fn describe_action(&self, object: i32, event_type: usize, event_number: usize, action: usize) -> String {
        let object_name = match self.assets.objects.get_asset(object) {
            Some(object) => self.decode_str(object.name.as_ref()).into_owned(),
            None => format!("#{}", object),
        };
        let event = match (event_type, event_number) {
            (0, _) => "Create".to_string(),
            (1, _) => "Destroy".to_string(),
            (2, n) => format!("Alarm {}", n),
            (3, 1) => "Begin Step".to_string(),
            (3, 2) => "End Step".to_string(),
            (3, _) => "Step".to_string(),
            (4, n) => match self.assets.objects.get_asset(n as i32) {
                Some(other) => format!("Collision with {}", self.decode_str(other.name.as_ref())),
                None => format!("Collision with #{}", n),
            },
            (5, n) => format!("Keyboard {}", n),
            (6, n) => format!("Mouse {}", n),
            (7, n) => format!("Other {}", n),
            (8, _) => "Draw".to_string(),
            (9, n) => format!("Key Press {}", n),
            (10, n) => format!("Key Release {}", n),
            (11, n) => format!("Trigger {}", n),
            (t, n) => format!("{} {}", t, n),
        };
        format!("action {} of the {} event of object {}", action + 1, event, object_name)
    }
}
