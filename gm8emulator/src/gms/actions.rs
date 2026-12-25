//! GameMaker: Studio's functions for drag-and-drop actions, where they differ from GameMaker 8's (IWannaOpen).
//!
//! Fitted to what the real runner (GameMaker: Studio 1.4.1804) gave in a test game (gmsref/reference.txt, group misc9).

use super::{
    kernel::{opengmk, Function},
    vm::Var,
};
use crate::{
    game::Game,
    gml::{self, Context},
    instance::{cos32, gms_radians, sin32, Instance},
    math::Real,
};

fn real(args: &[Var], i: usize) -> gml::Result<Real> {
    args.get(i).map_or(Ok(0.0), Var::real).map(Real::from)
}

fn this<'a>(game: &'a Game, context: &Context) -> &'a Instance {
    game.room.instance_list.get(context.this)
}

/// ("000010000", speed): starts moving in one of the directions marked 1, from down left (0) to up right (8), with 4
/// for stopping. It picks places until it finds a marked one. As a relative action it only adds to the speed.
fn action_move(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let marks = match args.first() {
        Some(Var::Str(s)) => s.as_ref().to_vec(),
        _ => Vec::new(),
    };
    if marks.len() != 9 {
        return opengmk(game, context, "action_move", &args)
    }
    if marks.contains(&b'1') {
        let picked = loop {
            let i = game.rand.next_u32() as usize % 9;
            if marks[i] == b'1' {
                break i
            }
        };
        let instance = this(game, context);
        let speed = if context.relative { real(&args, 1)? + instance.speed.get() } else { real(&args, 1)? };
        let speed = if picked == 4 { Real::from(0.0) } else { speed };
        let direction = [225.0, 270.0, 315.0, 180.0, 0.0, 0.0, 135.0, 90.0, 45.0][picked];
        instance.set_speed_direction(speed, Real::from(direction));
    }
    Ok(Var::Real(0.0))
}

/// (direction, speed): as a relative action it adds the motion, not taking results near 0 as 0
fn action_set_motion(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    if !context.relative {
        return opengmk(game, context, "action_set_motion", &args)
    }
    let (r, speed) = (gms_radians(real(&args, 0)?), real(&args, 1)?.into_inner() as f32);
    let instance = this(game, context);
    let add = |old: Real, by: f32| Real::from(f64::from(old.into_inner() as f32 + by));
    instance.set_hvspeed(add(instance.hspeed.get(), cos32(r) * speed), add(instance.vspeed.get(), -(sin32(r) * speed)));
    Ok(Var::Real(0.0))
}

/// (direction, gravity): as a relative action it adds both (GM8 adds the gravity to the direction by mistake)
fn action_set_gravity(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (mut direction, mut gravity) = (real(&args, 0)?, real(&args, 1)?);
    let instance = this(game, context);
    if context.relative {
        direction = direction + instance.gravity_direction.get();
        gravity = gravity + instance.gravity.get();
    }
    instance.gravity_direction.set(direction);
    instance.gravity.set(gravity);
    Ok(Var::Real(0.0))
}

/// (steps, alarm): as a relative action it adds to the steps left, which are 0 for an alarm that isn't set
fn action_set_alarm(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let alarm = args.get(1).map_or(Ok(0), Var::int)? as u32;
    let unset = this(game, context).alarms.borrow().get(&alarm).map_or(true, |&left| left < 0);
    if context.relative && unset {
        context.relative = false;
        let result = opengmk(game, context, "action_set_alarm", &args);
        context.relative = true;
        return result
    }
    opengmk(game, context, "action_set_alarm", &args)
}

/// The action's function with this name, if GameMaker: Studio's works differently from OpenGMK's
pub fn find(name: &str) -> Option<Function> {
    Some(Function(match name {
        "action_move" => action_move,
        "action_set_motion" => action_set_motion,
        "action_set_gravity" => action_set_gravity,
        "action_set_alarm" => action_set_alarm,
        _ => return None,
    }))
}
