//! The small GameMaker 8.2 extensions for things that only a Windows computer has: gm82joy.dll (joysticks),
//! gm82drag.dll (files dropped onto the window), gm82live.dll (changing a game while it runs) and gm82alpha.dll
//! (windows that can be seen through). There's nothing of that here, which is what all of them answer.
//!
//! gm82joy's answers are the ones of gm82joy.c (github.com/GM82Project/gm82joy), copyright (c) 2021 renex and
//! skyfloogle, under its zlib-style licence, and gm82drag's are the ones of gm8runner (github.com/cubeww/gm8runner),
//! under the MIT licence. The notices are in IWannaOpen's docs/licences.md.

use super::reals;
use crate::gml::Function;

/// The function of one of these DLLs with this name
pub fn lookup(sym: &str) -> Option<Function> {
    Some(match sym {
        // No joystick, and none that was plugged in or out since the last look
        "joy_init" | "joy_update" | "joy_count" => reals!(|| 0.0),
        "joy_name" | "sdl_get_error" => Function::Pure(|_| Ok("".into())),
        "joy_axes" | "joy_buttons" | "joy_hats" | "joy_balls" | "joy_hat" | "joy_rumble" => reals!(|| -1.0),
        "joy_axis" | "joy_button" | "joy_button_pressed" | "joy_button_released" | "joy_hat_x" | "joy_hat_y"
        | "joy_ball_x" | "joy_ball_y" => reals!(|| 0.0),

        "AcceptFiles" | "ClearLastDrop" => reals!(|| 1.0),
        "CheckDraggedNum" => reals!(|| -1.0),
        "CheckDraggedFname" => Function::Pure(|_| Ok("".into())),

        "__gm82live_dll_fw_init" => reals!(|| 0.0),
        "__gm82live_dll_fw_poll" => Function::Pure(|_| Ok("".into())),

        "__gm82alpha_setchromakey" | "__gm82alpha_setcomposite" => reals!(|| 0.0),

        // Games only name these to have Windows load the DLLs
        "D3DXCheckVersion" | "FMOD_Debug_GetLevel" => reals!(|| 0.0),
        _ => return None,
    })
}
