//! GameMaker: Studio's collision functions, where they differ from GameMaker 8's (IWannaOpen).
//!
//! The bounding boxes and masks themselves are in instance.rs and game.rs. These were checked against the real runner
//! (GameMaker: Studio 1.4.1804) in a test game (gmsref/reference.txt).

use super::{kernel::Function, vm::Var};
use crate::{
    game::Game,
    gml::{self, Context},
};

fn real(args: &[Var], i: usize) -> gml::Result<f64> {
    args.get(i).map_or(Ok(0.0), Var::real)
}

/// collision_rectangle takes its corners as they are: a rectangle reaching 64 touches a box whose left edge is 64, and
/// one starting at 79.875 touches a box whose right edge is 79
fn collision_rectangle(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (x1, y1, x2, y2) = (real(&args, 0)?, real(&args, 1)?, real(&args, 2)?, real(&args, 3)?);
    let object = real(&args, 4)? as i32;
    let precise = args.get(5).map_or(false, Var::truthy);
    let not_me = args.get(6).map_or(false, Var::truthy);
    let rect = (x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2));
    let found = game.find_instance_with(object, |handle| {
        (!not_me || handle != context.this) && game.gms_check_collision_rectangle(handle, rect, precise)
    });
    Ok(Var::Real(match found {
        Some(handle) => game.room.instance_list.get(handle).id.get().into(),
        None => f64::from(gml::NOONE),
    }))
}

/// The collision function with this name, if GameMaker: Studio's works differently from OpenGMK's
pub fn find(name: &str) -> Option<Function> {
    Some(Function(match name {
        "collision_rectangle" => collision_rectangle,
        _ => return None,
    }))
}
