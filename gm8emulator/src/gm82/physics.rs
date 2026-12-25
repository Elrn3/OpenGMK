//! ExtremePhysics.dll, Maarten Baert's extension for things that fall, roll and hang on each other.
//!
//! Written for IWannaOpen after the extension's manual (maartenbaert.be/extremephysics) and after how games use it.
//! None of it is taken from the extension itself, whose licence (LGPL) doesn't fit IWannaOpen's. The manual doesn't say
//! how everything is calculated. How two materials' numbers go together, how hard things bounce and how far they
//! overlap was found by measuring a video of the game (WannaFest 22), whose first stage now goes as in that video; the
//! rest moves much like with the original, but maybe not exactly the same.
//!
//! This file has the functions that games call. How things move is in physics/world.rs, and what shapes are and where
//! they touch is in physics/shapes.rs.

pub mod shapes;
pub mod world;

use super::{real, text, uint};
use crate::{
    game::Game,
    gml::{self, Function, Value},
};
use shapes::{divide, touch, v, Form, Place, V};
use world::{
    overlap, Body, Filter, Force, Joint, Kind, Limit, List, Material, Polygon, Settings, Sleeping, Spring, View, Water,
    World,
};

#[derive(Default)]
pub struct State {
    worlds: List<World>,
    /// Where the pictures for debugging are drawn: how much bigger, how far turned and where
    drawn: Option<(f64, f64, V)>,
}

/// What functions give: a number, 1 or 0 for yes or no, and 1 if there's nothing to say
trait Answer {
    fn answer(self) -> f64;
}

impl Answer for f64 {
    fn answer(self) -> f64 {
        self
    }
}

impl Answer for u32 {
    fn answer(self) -> f64 {
        self.into()
    }
}

impl Answer for bool {
    fn answer(self) -> f64 {
        self.into()
    }
}

impl Answer for () {
    fn answer(self) -> f64 {
        1.0
    }
}

/// A function about a world, whose number is always the first argument: `world!(|world, args| what it gives)`. It gives
/// 0 if something that it's about doesn't exist.
macro_rules! world {
    (|$world:ident, $args:ident| $body:expr) => {
        Function::Engine(|game, $args| {
            let world = game.gm82.physics.worlds.get_mut(id($args, 0));
            let answer = world.and_then(|$world| Some(Answer::answer((|| $body)()?)));
            Ok(Value::from(answer.unwrap_or(0.0)))
        })
    };
}

/// And one about a body in it, or about a shape of that
macro_rules! body {
    (|$body:ident, $args:ident| $does:expr) => {
        world!(|world, $args| {
            let $body = world.bodies.get_mut(id($args, 1))?;
            Some($does)
        })
    };
}
macro_rules! shape {
    (|$shape:ident, $args:ident| $does:expr) => {
        world!(|world, $args| {
            let $shape = world.bodies.get_mut(id($args, 1))?.shapes.get_mut(id($args, 2))?;
            Some($does)
        })
    };
}

/// What there is for every list. The number of the thing is argument `$i`.
macro_rules! listed {
    ($what:expr, $i:expr, |$world:ident, $args:ident| $list:expr) => {
        match $what {
            "count" => world!(|$world, $args| Some($list.count())),
            "first" => world!(|$world, $args| Some($list.first())),
            "last" => world!(|$world, $args| Some($list.last())),
            "next" => world!(|$world, $args| Some($list.next(id($args, $i)))),
            "previous" => world!(|$world, $args| Some($list.previous(id($args, $i)))),
            "exists" => world!(|$world, $args| Some($list.exists(id($args, $i)))),
            _ => return None,
        }
    };
}

/// What there is for everything a game can keep numbers with
macro_rules! kept {
    ($what:expr, $i:expr, |$world:ident, $args:ident| $thing:expr) => {
        match $what {
            "get_uservar" => world!(|$world, $args| $thing.vars.get(index($args, $i)).copied()),
            "set_uservar" => world!(|$world, $args| {
                *$thing.vars.get_mut(index($args, $i))? = real($args, $i + 1);
                Some(())
            }),
            _ => return None,
        }
    };
}

pub fn lookup(sym: &str) -> Option<Function> {
    let name = sym.strip_prefix("ep_")?;
    if let Some(function) = main(name) {
        return Some(function)
    }
    let (thing, what) = name.split_once('_')?;
    // What every kind of thing in a world has
    if let Some(function) = list(thing, what).or_else(|| uservar(thing, what)) {
        return Some(function)
    }
    match thing {
        "world" => world(what),
        "polygon" => polygon(what),
        "body" => body(what),
        "force" => force(what),
        "shape" => shape(what),
        "contact" => contact(what),
        "hingejoint" => joint::<HINGE>(what),
        "distancejoint" => joint::<DISTANCE>(what),
        "railjoint" => joint::<RAIL>(what),
        "sliderjoint" => joint::<SLIDER>(what),
        "view" => view(what),
        "water" => water(what),
        "debugdraw" => debug_draw(what),
        _ => None,
    }
}

/// The number of something, 0 for nothing
fn id(args: &[Value], i: usize) -> u32 {
    real(args, i) as u32
}

/// A place in a list, which is beyond all lists if it's below 0
fn index(args: &[Value], i: usize) -> usize {
    let x = real(args, i);
    if x > -1.0 { x as usize } else { usize::MAX }
}

fn yes(args: &[Value], i: usize) -> bool {
    real(args, i) != 0.0
}

fn point(args: &[Value], i: usize) -> V {
    v(real(args, i), real(args, i + 1))
}

fn filter(args: &[Value], i: usize) -> Filter {
    let [first, second, group] = [0, 1, 2].map(|k| uint(real(args, i + k)));
    Filter { masks: [first, second], group }
}

/// Corners in any order as a rectangle
fn rectangle(args: &[Value], i: usize) -> [V; 2] {
    let (a, b) = (point(args, i), point(args, i + 2));
    [v(a.x.min(b.x), a.y.min(b.y)), v(a.x.max(b.x), a.y.max(b.y))]
}

const HINGE: usize = Kind::Hinge as usize;
const DISTANCE: usize = Kind::Distance as usize;
const RAIL: usize = Kind::Rail as usize;
const SLIDER: usize = Kind::Slider as usize;

fn main(name: &str) -> Option<Function> {
    Some(match name {
        "version" => Function::Pure(|_| Ok("ExtremePhysics 2.2".into())),
        // These connect it to the runner, and say where messages go. There are none.
        "gm_functions_init" | "gm_functions_init_address" | "set_show_errors" | "set_log_file" | "message"
        | "print_object_tree" => Function::Pure(|_| Ok(Value::from(1.0))),
        "first_world" => Function::Engine(|game, _| Ok(Value::from(game.gm82.physics.worlds.first().answer()))),
        "last_world" => Function::Engine(|game, _| Ok(Value::from(game.gm82.physics.worlds.last().answer()))),
        "collision_test_box_box" => Function::Engine(test_two::<BOX, BOX>),
        "collision_test_box_line" => Function::Engine(test_two::<BOX, LINE>),
        "collision_test_box_circle" => Function::Engine(test_two::<BOX, CIRCLE>),
        "collision_test_box_polygon" => Function::Engine(test_two::<BOX, POLYGON>),
        "collision_test_line_line" => Function::Engine(test_two::<LINE, LINE>),
        "collision_test_line_circle" => Function::Engine(test_two::<LINE, CIRCLE>),
        "collision_test_line_polygon" => Function::Engine(test_two::<LINE, POLYGON>),
        "collision_test_circle_circle" => Function::Engine(test_two::<CIRCLE, CIRCLE>),
        "collision_test_circle_polygon" => Function::Engine(test_two::<CIRCLE, POLYGON>),
        "collision_test_polygon_polygon" => Function::Engine(test_two::<POLYGON, POLYGON>),
        "ray_cast_box" => Function::Engine(ray_cast::<BOX>),
        "ray_cast_line" => Function::Engine(ray_cast::<LINE>),
        "ray_cast_circle" => Function::Engine(ray_cast::<CIRCLE>),
        "ray_cast_polygon" => Function::Engine(ray_cast::<POLYGON>),
        _ => return None,
    })
}

const BOX: usize = 0;
const LINE: usize = 1;
const CIRCLE: usize = 2;
const POLYGON: usize = 3;

/// The shape that some arguments describe, and which argument comes after it
fn form<const FORM: usize>(world: &World, args: &[Value], i: usize) -> Option<(Form, usize)> {
    Some(match FORM {
        BOX => {
            let place = Place::new(point(args, i + 2), real(args, i + 4));
            (Form::rectangle(real(args, i), real(args, i + 1)).placed(&place), i + 5)
        },
        LINE => (Form::line(point(args, i), point(args, i + 2)), i + 4),
        CIRCLE => (Form::Circle { middle: point(args, i + 1), radius: real(args, i) }, i + 3),
        _ => {
            let place = Place::new(point(args, i + 1), real(args, i + 3));
            (world.polygons.get(id(args, i))?.form.as_ref()?.placed(&place), i + 4)
        },
    })
}

/// The same for functions that aren't about a world, where the polygon's comes before it
fn form_anywhere<const FORM: usize>(game: &Game, args: &[Value], i: usize) -> Option<(Form, usize)> {
    match FORM {
        POLYGON => form::<FORM>(game.gm82.physics.worlds.get(id(args, i))?, args, i + 1),
        _ => form::<FORM>(&World::default(), args, i),
    }
}

/// Whether two shapes overlap by more than the last argument
fn test_two<const A: usize, const B: usize>(game: &mut Game, args: &[Value]) -> gml::Result<Value> {
    let overlaps = || {
        let (a, i) = form_anywhere::<A>(game, args, 0)?;
        let (b, i) = form_anywhere::<B>(game, args, i)?;
        let threshold = real(args, i);
        Some(overlap(&touch(&a, &b, -threshold, -threshold)?, threshold))
    };
    Ok(Value::from(overlaps().unwrap_or(false).answer()))
}

fn ray_cast<const FORM: usize>(game: &mut Game, args: &[Value]) -> gml::Result<Value> {
    let way = point(args, 2);
    let hit = form_anywhere::<FORM>(game, args, 4).and_then(|(form, _)| form.ray(point(args, 0), way));
    Ok(Value::from(hit.map_or(-1.0, |t| t * way.length())))
}

fn list(thing: &str, what: &str) -> Option<Function> {
    Some(match thing {
        "world" => {
            // A world's own list is what "ep_world_body_count" and "ep_world_first_body" are about
            let ends = |end: &'static str| what.strip_prefix(end).map(|thing| (thing, &end[..end.len() - 1]));
            let asked = what.strip_suffix("_count").map(|thing| (thing, "count"));
            if let Some((thing, what)) = asked.or_else(|| ends("first_")).or_else(|| ends("last_")) {
                return match (thing, what) {
                    ("shape", "count") => Some(world!(|world, _args| {
                        Some(world.bodies.iter().map(|(_, body)| body.shapes.count()).sum::<f64>())
                    })),
                    ("force", "count") => Some(world!(|world, _args| {
                        Some(world.bodies.iter().map(|(_, body)| body.forces.count()).sum::<f64>())
                    })),
                    ("world" | "shape" | "force", _) => None,
                    _ => list(thing, what),
                }
            }
            match what {
                "exists" => world!(|_world, _args| Some(true)),
                "next" => Function::Engine(|game, args| {
                    Ok(Value::from(game.gm82.physics.worlds.next(id(args, 0)).answer()))
                }),
                "previous" => Function::Engine(|game, args| {
                    Ok(Value::from(game.gm82.physics.worlds.previous(id(args, 0)).answer()))
                }),
                _ => return None,
            }
        },
        "polygon" => listed!(what, 1, |world, args| world.polygons),
        "body" => {
            let asked = match what {
                "first_shape" => ("shape", "first"),
                "last_shape" => ("shape", "last"),
                "shape_count" => ("shape", "count"),
                "first_force" => ("force", "first"),
                "last_force" => ("force", "last"),
                "force_count" => ("force", "count"),
                _ => return Some(listed!(what, 1, |world, args| world.bodies)),
            };
            return list(asked.0, asked.1)
        },
        "shape" => listed!(what, 2, |world, args| world.bodies.get(id(args, 1))?.shapes),
        "force" => listed!(what, 2, |world, args| world.bodies.get(id(args, 1))?.forces),
        "contact" => listed!(what, 1, |world, args| world.contacts),
        "hingejoint" => listed!(what, 1, |world, args| world.joints[HINGE]),
        "distancejoint" => listed!(what, 1, |world, args| world.joints[DISTANCE]),
        "railjoint" => listed!(what, 1, |world, args| world.joints[RAIL]),
        "sliderjoint" => listed!(what, 1, |world, args| world.joints[SLIDER]),
        "view" => listed!(what, 1, |world, args| world.views),
        "water" => listed!(what, 1, |world, args| world.waters),
        _ => return None,
    })
}

fn uservar(thing: &str, what: &str) -> Option<Function> {
    Some(match thing {
        "world" => kept!(what, 1, |world, args| world),
        "polygon" => kept!(what, 2, |world, args| world.polygons.get_mut(id(args, 1))?),
        "body" => kept!(what, 2, |world, args| world.bodies.get_mut(id(args, 1))?),
        "shape" => kept!(what, 3, |world, args| world.bodies.get_mut(id(args, 1))?.shapes.get_mut(id(args, 2))?),
        "force" => kept!(what, 3, |world, args| world.bodies.get_mut(id(args, 1))?.forces.get_mut(id(args, 2))?),
        "hingejoint" => kept!(what, 2, |world, args| world.joints[HINGE].get_mut(id(args, 1))?),
        "distancejoint" => kept!(what, 2, |world, args| world.joints[DISTANCE].get_mut(id(args, 1))?),
        "railjoint" => kept!(what, 2, |world, args| world.joints[RAIL].get_mut(id(args, 1))?),
        "sliderjoint" => kept!(what, 2, |world, args| world.joints[SLIDER].get_mut(id(args, 1))?),
        "view" => kept!(what, 2, |world, args| world.views.get_mut(id(args, 1))?),
        "water" => kept!(what, 2, |world, args| world.waters.get_mut(id(args, 1))?),
        _ => return None,
    })
}

fn world(what: &str) -> Option<Function> {
    Some(match what {
        "create" => Function::Engine(|game, _| Ok(Value::from(game.gm82.physics.worlds.add(World::default()).answer()))),
        "destroy" => {
            Function::Engine(|game, args| Ok(Value::from(game.gm82.physics.worlds.remove(id(args, 0)).is_some().answer())))
        },
        "clear" => world!(|world, _args| Some(world.clear())),
        "set_settings" => world!(|world, args| {
            let settings = Settings {
                timestep: real(args, 1),
                iterations: uint(real(args, 2)),
                position_iterations: uint(real(args, 3)),
                contact_threshold: real(args, 4),
                speed_threshold: real(args, 5),
                baumgarte: real(args, 6),
                mass_bias: real(args, 7),
                position_factor: real(args, 8),
            };
            if settings.timestep != world.settings.timestep {
                world.wake();
            }
            world.settings = settings;
            Some(())
        }),
        "set_sleeping" => world!(|world, args| {
            world.sleeping = Sleeping {
                enabled: yes(args, 1),
                time: real(args, 2),
                unseen_time: real(args, 3),
                speed: real(args, 4),
                turning: real(args, 5),
            };
            Some(())
        }),
        // This only makes the original faster
        "set_primary_axis" => world!(|_world, _args| Some(())),
        "update_contacts" => world!(|world, _args| Some(world.update_contacts())),
        "simulate_step" => world!(|world, _args| Some(world.step())),
        "collision_test_box" => Function::Engine(test_world::<BOX>),
        "collision_test_line" => Function::Engine(test_world::<LINE>),
        "collision_test_circle" => Function::Engine(test_world::<CIRCLE>),
        "collision_test_polygon" => Function::Engine(test_world::<POLYGON>),
        "ray_cast" => world!(|world, args| Some(world.ray(None, point(args, 1), point(args, 3), &filter(args, 5)))),
        "get_collision_body" => world!(|world, args| Some(world.hits.get(index(args, 1))?[0])),
        "get_collision_shape" => world!(|world, args| Some(world.hits.get(index(args, 1))?[1])),
        "multipoly_begin" => world!(|world, args| {
            world.multipoly = vec![V::default(); id(args, 1).min(10000) as usize];
            Some(())
        }),
        "multipoly_set_vertex" => world!(|world, args| {
            *world.multipoly.get_mut(index(args, 1))? = point(args, 2);
            Some(())
        }),
        "multipoly_end" => world!(|world, _args| {
            world.multipoly_parts = [0; 2];
            let parts = divide(&std::mem::take(&mut world.multipoly))?;
            let ids: Vec<u32> = parts
                .into_iter()
                .map(|corners| {
                    let form = Form::polygon(&corners);
                    world.polygons.add(Polygon { corners, form, vars: Default::default() })
                })
                .collect();
            world.multipoly_parts = [*ids.first()?, *ids.last()?];
            Some(())
        }),
        "multipoly_get_first" => world!(|world, _args| Some(world.multipoly_parts[0])),
        "multipoly_get_last" => world!(|world, _args| Some(world.multipoly_parts[1])),
        "serialize" => Function::Engine(|game, args| {
            let data = game.gm82.physics.worlds.get(id(args, 0)).and_then(|world| bincode::serialize(world).ok());
            Ok(Value::from(data.map_or(String::new(), hex::encode)))
        }),
        "unserialize" => world!(|world, args| {
            *world = bincode::deserialize(&hex::decode(text(args, 1)).ok()?).ok()?;
            Some(())
        }),
        _ => return None,
    })
}

fn test_world<const FORM: usize>(game: &mut Game, args: &[Value]) -> gml::Result<Value> {
    let count = game.gm82.physics.worlds.get_mut(id(args, 0)).and_then(|world| {
        let (form, i) = form::<FORM>(world, args, 1)?;
        Some(world.test(None, &form, real(args, i), &filter(args, i + 1)))
    });
    Ok(Value::from(count.unwrap_or(0.0)))
}

fn test_body<const FORM: usize>(game: &mut Game, args: &[Value]) -> gml::Result<Value> {
    let count = game.gm82.physics.worlds.get_mut(id(args, 0)).and_then(|world| {
        let (form, i) = form::<FORM>(world, args, 2)?;
        Some(world.test(Some(id(args, 1)), &form, real(args, i), &filter(args, i + 1)))
    });
    Ok(Value::from(count.unwrap_or(0.0)))
}

fn test_shape<const FORM: usize>(game: &mut Game, args: &[Value]) -> gml::Result<Value> {
    let overlaps = game.gm82.physics.worlds.get_mut(id(args, 0)).and_then(|world| {
        world.place_shapes();
        let (form, i) = form::<FORM>(world, args, 3)?;
        Some(world.bodies.get(id(args, 1))?.shapes.get(id(args, 2))?.overlaps(&form, real(args, i)))
    });
    Ok(Value::from(overlaps.unwrap_or(false).answer()))
}

fn polygon(what: &str) -> Option<Function> {
    /// The direction and the length of the side from one corner to the next
    fn side(polygon: &Polygon, i: usize) -> Option<V> {
        Some(polygon.corners[(i + 1) % polygon.corners.len()] - *polygon.corners.get(i)?)
    }
    Some(match what {
        "create" => world!(|world, args| {
            let corners = vec![V::default(); id(args, 1).min(10000) as usize];
            Some(world.polygons.add(Polygon { corners, form: None, vars: Default::default() }))
        }),
        "destroy" => world!(|world, args| {
            let polygon = id(args, 1);
            Some(!world.polygon_in_use(polygon) && world.polygons.remove(polygon).is_some())
        }),
        "set_vertex" => world!(|world, args| {
            *world.polygons.get_mut(id(args, 1))?.corners.get_mut(index(args, 2))? = point(args, 3);
            Some(())
        }),
        "initialize" => world!(|world, args| {
            let polygon = world.polygons.get_mut(id(args, 1))?;
            polygon.form = Form::polygon(&polygon.corners);
            Some(polygon.form.is_some())
        }),
        "get_vertex_count" => world!(|world, args| Some(world.polygons.get(id(args, 1))?.corners.len() as f64)),
        "get_vertex_x" => world!(|world, args| Some(world.polygons.get(id(args, 1))?.corners.get(index(args, 2))?.x)),
        "get_vertex_y" => world!(|world, args| Some(world.polygons.get(id(args, 1))?.corners.get(index(args, 2))?.y)),
        "get_vertex_normal_x" => world!(|world, args| {
            Some(side(world.polygons.get(id(args, 1))?, index(args, 2))?.turned().lengthened(1.0).x)
        }),
        "get_vertex_normal_y" => world!(|world, args| {
            Some(side(world.polygons.get(id(args, 1))?, index(args, 2))?.turned().lengthened(1.0).y)
        }),
        "get_edge_length" => world!(|world, args| {
            Some(side(world.polygons.get(id(args, 1))?, index(args, 2))?.length())
        }),
        _ => return None,
    })
}

fn body(what: &str) -> Option<Function> {
    // Which of its joints is the first, the last, or the one next to another one
    if let Some((ask, kind)) = what.rsplit_once('_').filter(|(ask, kind)| ask.starts_with("get_") && kind.ends_with("joint")) {
        return match kind {
            "hingejoint" => joint_of_body::<HINGE>(ask),
            "distancejoint" => joint_of_body::<DISTANCE>(ask),
            "railjoint" => joint_of_body::<RAIL>(ask),
            "sliderjoint" => joint_of_body::<SLIDER>(ask),
            _ => None,
        }
    }
    Some(match what {
        "create_static" => world!(|world, _args| Some(world.bodies.add(Body::new(true, false)))),
        "create_dynamic" => world!(|world, args| Some(world.bodies.add(Body::new(false, yes(args, 1))))),
        "destroy" => world!(|world, args| Some(world.remove_body(id(args, 1)))),
        "is_static" => body!(|body, args| body.fixed),
        "is_norotation" => body!(|body, args| body.no_rotation),
        "is_sleeping" => body!(|body, args| body.sleeping),
        "stable_timer" => body!(|body, args| body.still_time),
        "out_of_view_timer" => body!(|body, args| body.unseen_time),

        "calculate_mass" => body!(|body, args| body.calculate_mass()),
        "set_mass" => body!(|body, args| body.mass = real(args, 2)),
        "set_inertia" => body!(|body, args| body.inertia = real(args, 2)),
        "set_center" => body!(|body, args| body.set_center(point(args, 2), yes(args, 4))),
        "get_mass" => body!(|body, args| body.mass),
        "get_inertia" => body!(|body, args| body.inertia),
        "get_center_of_mass_x" => body!(|body, args| body.center.x),
        "get_center_of_mass_y" => body!(|body, args| body.center.y),

        "set_position" => body!(|body, args| body.put(V::default(), point(args, 2), real(args, 4))),
        "set_position_center" => body!(|body, args| body.put(body.center, point(args, 2), real(args, 4))),
        "set_position_local_point" => body!(|body, args| body.put(point(args, 5), point(args, 2), real(args, 4))),
        "get_x" => body!(|body, args| body.origin().x),
        "get_y" => body!(|body, args| body.origin().y),
        "get_x_center" => body!(|body, args| body.at.x),
        "get_y_center" => body!(|body, args| body.at.y),
        "get_rot" => body!(|body, args| body.angle),
        "coord_local_to_world_x" => body!(|body, args| body.place().point(point(args, 2)).x),
        "coord_local_to_world_y" => body!(|body, args| body.place().point(point(args, 2)).y),
        "coord_world_to_local_x" => body!(|body, args| body.place().own_point(point(args, 2)).x),
        "coord_world_to_local_y" => body!(|body, args| body.place().own_point(point(args, 2)).y),
        "vect_local_to_world_x" => body!(|body, args| body.place().direction(point(args, 2)).x),
        "vect_local_to_world_y" => body!(|body, args| body.place().direction(point(args, 2)).y),
        "vect_world_to_local_x" => body!(|body, args| body.place().own_direction(point(args, 2)).x),
        "vect_world_to_local_y" => body!(|body, args| body.place().own_direction(point(args, 2)).y),

        "set_velocity_center" => body!(|body, args| body.set_speed(point(args, 2), real(args, 4))),
        "set_velocity_local_point" => body!(|body, args| {
            let turning = real(args, 4);
            body.set_speed(point(args, 2) - body.arm(point(args, 5)).turned() * turning, turning)
        }),
        "get_xvel_center" => body!(|body, args| body.speed.x),
        "get_yvel_center" => body!(|body, args| body.speed.y),
        "get_xvel_local_point" => body!(|body, args| body.speed_at(point(args, 2)).x),
        "get_yvel_local_point" => body!(|body, args| body.speed_at(point(args, 2)).y),
        "get_rotvel" => body!(|body, args| body.turning),
        "set_max_velocity" => body!(|body, args| (body.max_speed, body.max_turning) = (real(args, 2), real(args, 3))),
        "set_gravity" => body!(|body, args| {
            let gravity = point(args, 2);
            if gravity != body.gravity {
                body.gravity = gravity;
                body.wake();
            }
        }),
        "set_damping" => body!(|body, args| (body.damping, body.turn_damping) = (real(args, 2), real(args, 3))),
        "store_impulses" => body!(|body, args| body.keeps = [yes(args, 2), yes(args, 3)]),
        "set_sleeping" => body!(|body, args| {
            (body.may_sleep, body.may_sleep_unseen) = (yes(args, 2), yes(args, 3));
            if body.sleeping {
                body.wake();
            }
        }),
        "apply_impulse" => body!(|body, args| {
            let push = if yes(args, 7) { body.place().direction(point(args, 4)) } else { point(args, 4) };
            body.pushed(body.arm(point(args, 2)), push, real(args, 6), yes(args, 8), yes(args, 9))
        }),
        "apply_impulse_relative" => body!(|body, args| {
            body.pushed(point(args, 2), point(args, 4), real(args, 6), yes(args, 7), yes(args, 8))
        }),

        "collision_test_box" => Function::Engine(test_body::<BOX>),
        "collision_test_line" => Function::Engine(test_body::<LINE>),
        "collision_test_circle" => Function::Engine(test_body::<CIRCLE>),
        "collision_test_polygon" => Function::Engine(test_body::<POLYGON>),
        "ray_cast" => world!(|world, args| {
            Some(world.ray(Some(id(args, 1)), point(args, 2), point(args, 4), &filter(args, 6)))
        }),

        "boxchain_begin" => body!(|body, args| body.chain = vec![V::default(); id(args, 2).min(10000) as usize]),
        "boxchain_set_vertex" => world!(|world, args| {
            *world.bodies.get_mut(id(args, 1))?.chain.get_mut(index(args, 2))? = point(args, 3);
            Some(())
        }),
        "boxchain_end" => body!(|body, args| {
            let corners = std::mem::take(&mut body.chain);
            let boxes = chain(&corners, yes(args, 2), yes(args, 3), real(args, 4), real(args, 5));
            let ids: Vec<u32> = boxes.into_iter().map(|form| body.add_shape(form, real(args, 6), 0)).collect();
            body.chain_shapes = [ids.first(), ids.last()].map(|id| id.copied().unwrap_or(0));
            !ids.is_empty()
        }),
        "boxchain_get_first" => body!(|body, args| body.chain_shapes[0]),
        "boxchain_get_last" => body!(|body, args| body.chain_shapes[1]),
        _ => return None,
    })
}

/// A row of boxes along a line with corners, which meet without gaps. `above` and `below` are how thick it is on each
/// side. The first and the last corner can be there only to say how the ends are cut.
fn chain(corners: &[V], circular: bool, only_ends: bool, above: f64, below: f64) -> Vec<Form> {
    let n = corners.len();
    let sides = if circular { n } else { n.saturating_sub(1) };
    let out = |i: usize| (corners[(i + 1) % n] - corners[i % n]).turned().lengthened(1.0);
    // Where the boxes at a corner meet: in the middle between the directions of both, and further out the more they turn
    let meet = |i: usize| {
        let sides = match i % n {
            0 if !circular => [out(0); 2],
            last if last == n - 1 && !circular => [out(n - 2); 2],
            i => [out(i + n - 1), out(i)],
        };
        let middle = (sides[0] + sides[1]).lengthened(1.0);
        let along = middle.dot(sides[0]);
        if along > 0.1 { middle * (1.0 / along) } else { sides[1] }
    };
    let used = if only_ends && !circular { 1..sides.saturating_sub(1) } else { 0..sides };
    used.filter(|&i| corners[i] != corners[(i + 1) % n])
        .map(|i| {
            let (a, b) = (corners[i], corners[(i + 1) % n]);
            let (at_a, at_b) = (meet(i), meet(i + 1));
            Form::polygon(&[a + at_a * above, b + at_b * above, b - at_b * below, a - at_a * below])
                .unwrap_or_else(|| Form::line(a, b))
        })
        .collect()
}

fn joint_of_body<const KIND: usize>(ask: &str) -> Option<Function> {
    macro_rules! joints {
        (|$ids:ident, $args:ident| $which:expr) => {
            world!(|world, $args| {
                let body = id($args, 1);
                let joints = world.joints[KIND].iter().filter(|(_, joint)| joint.bodies.contains(&body));
                #[allow(unused_mut)]
                let mut $ids = joints.map(|(id, _)| id);
                Some($which.unwrap_or(0))
            })
        };
    }
    Some(match ask {
        "get_first" => joints!(|ids, args| ids.next()),
        "get_last" => joints!(|ids, args| ids.next_back()),
        "get_next" => joints!(|ids, args| ids.skip_while(|&i| i != id(args, 2)).nth(1)),
        "get_previous" => joints!(|ids, args| ids.rev().skip_while(|&i| i != id(args, 2)).nth(1)),
        _ => return None,
    })
}

fn force(what: &str) -> Option<Function> {
    Some(match what {
        "create" => body!(|body, args| {
            body.forces.add(Force {
                at: point(args, 2),
                turns_along: yes(args, 4),
                ignore_mass: yes(args, 5),
                ..Default::default()
            })
        }),
        "destroy" => body!(|body, args| body.forces.remove(id(args, 2)).is_some()),
        "set_force" => world!(|world, args| {
            let body = world.bodies.get_mut(id(args, 1))?;
            let force = body.forces.get_mut(id(args, 2))?;
            (force.force, force.torque) = (point(args, 3), real(args, 5));
            if yes(args, 6) {
                body.wake();
            }
            Some(())
        }),
        _ => return None,
    })
}

fn shape(what: &str) -> Option<Function> {
    macro_rules! contacts {
        (|$ids:ident, $args:ident| $which:expr) => {
            world!(|world, $args| {
                let (body, shape) = (id($args, 1), id($args, 2));
                let touching = world.contacts.iter().filter(|(_, c)| c.is_of(body, shape));
                #[allow(unused_mut)]
                let mut $ids = touching.map(|(id, _)| id);
                Some($which.unwrap_or(0))
            })
        };
    }
    Some(match what {
        "create_box" => body!(|body, args| {
            let place = Place::new(point(args, 4), real(args, 6));
            body.add_shape(Form::rectangle(real(args, 2), real(args, 3)).placed(&place), real(args, 7), 0)
        }),
        "create_line" => body!(|body, args| {
            body.add_shape(Form::line(point(args, 2), point(args, 4)), real(args, 6), 0)
        }),
        "create_circle" => body!(|body, args| {
            body.add_shape(Form::Circle { middle: point(args, 3), radius: real(args, 2) }, real(args, 6), 0)
        }),
        "create_polygon" => world!(|world, args| {
            let polygon = id(args, 2);
            let place = Place::new(point(args, 3), real(args, 5));
            let form = world.polygons.get(polygon)?.form.as_ref()?.placed(&place);
            Some(world.bodies.get_mut(id(args, 1))?.add_shape(form, real(args, 6), polygon))
        }),
        "destroy" => world!(|world, args| Some(world.remove_shape(id(args, 1), id(args, 2)))),
        "set_material" => world!(|world, args| {
            let shape = world.bodies.get_mut(id(args, 1))?.shapes.get_mut(id(args, 2))?;
            let material = Material {
                restitution: real(args, 3),
                friction: real(args, 4),
                outwards: real(args, 5),
                around: real(args, 6),
            };
            if material != std::mem::replace(&mut shape.material, material) {
                world.wake_touching(id(args, 1), id(args, 2));
            }
            Some(())
        }),
        "set_collision" => shape!(|shape, args| shape.filter = filter(args, 3)),
        "collision_test_box" => Function::Engine(test_shape::<BOX>),
        "collision_test_line" => Function::Engine(test_shape::<LINE>),
        "collision_test_circle" => Function::Engine(test_shape::<CIRCLE>),
        "collision_test_polygon" => Function::Engine(test_shape::<POLYGON>),
        "ray_cast" => world!(|world, args| {
            world.place_shapes();
            let shape = world.bodies.get(id(args, 1))?.shapes.get(id(args, 2))?;
            let way = point(args, 5);
            Some(shape.placed().ray(point(args, 3), way).map_or(-1.0, |t| t * way.length()))
        }),
        "get_first_contact" => contacts!(|ids, args| ids.next()),
        "get_last_contact" => contacts!(|ids, args| ids.next_back()),
        "get_next_contact" => contacts!(|ids, args| ids.skip_while(|&i| i != id(args, 3)).nth(1)),
        "get_previous_contact" => contacts!(|ids, args| ids.rev().skip_while(|&i| i != id(args, 3)).nth(1)),
        _ => return None,
    })
}

fn contact(what: &str) -> Option<Function> {
    macro_rules! contact {
        (|$contact:ident| $gives:expr) => {
            world!(|world, args| {
                let $contact = world.contacts.get(id(args, 1))?;
                Some($gives)
            })
        };
    }
    Some(match what {
        "destroy" => world!(|world, args| Some(world.remove_contact(id(args, 1)))),
        "get_body1" => contact!(|contact| contact.bodies[0]),
        "get_body2" => contact!(|contact| contact.bodies[1]),
        "get_shape1" => contact!(|contact| contact.shapes[0]),
        "get_shape2" => contact!(|contact| contact.shapes[1]),
        "get_normal_x" => contact!(|contact| contact.normal().x),
        "get_normal_y" => contact!(|contact| contact.normal().y),
        _ => {
            return match what.strip_prefix("get_point1_") {
                Some(what) => point_of_contact::<0>(what),
                None => point_of_contact::<1>(what.strip_prefix("get_point2_")?),
            }
        },
    })
}

fn point_of_contact<const POINT: usize>(what: &str) -> Option<Function> {
    macro_rules! point {
        (|$point:ident| $gives:expr) => {
            world!(|world, args| {
                let $point = world.contacts.get(id(args, 1))?.points[POINT];
                Some($gives)
            })
        };
    }
    Some(match what {
        "active" => point!(|point| point.active),
        "x" => point!(|point| point.at.x),
        "y" => point!(|point| point.at.y),
        "separation" => point!(|point| point.separation),
        // These are what the last step changed the speeds with, not forces that need time to do that
        "normalforce" => point!(|point| point.push),
        "tangentforce" => point!(|point| point.friction),
        "normalveldelta" => point!(|point| point.speed),
        "tangentveldelta" => point!(|point| point.slip),
        _ => return None,
    })
}

fn joint<const KIND: usize>(what: &str) -> Option<Function> {
    macro_rules! joint {
        (|$joint:ident| $gives:expr) => {
            world!(|world, args| {
                let $joint = world.joints[KIND].get(id(args, 1))?;
                Some($gives)
            })
        };
    }
    macro_rules! change {
        (|$joint:ident, $args:ident| $change:expr) => {
            world!(|world, $args| world.change_joint(KIND, id($args, 1), |$joint| $change))
        };
    }
    fn limit(args: &[Value]) -> Limit {
        let [max_force, value, restitution, speed] = [2, 3, 4, 5].map(|i| real(args, i));
        Limit { max_force, value, restitution, speed, reached: false }
    }
    fn spring(args: &[Value]) -> Spring {
        let [strength, value, damping] = [2, 3, 4].map(|i| real(args, i));
        Spring { strength, value, damping }
    }
    Some(match what {
        "create" => world!(|world, args| {
            let kind = [Kind::Hinge, Kind::Distance, Kind::Rail, Kind::Slider][KIND];
            let mut joint = Joint::new(kind, [id(args, 1), id(args, 2)], [point(args, 3), point(args, 5)]);
            match kind {
                Kind::Hinge => joint.reference = real(args, 7),
                Kind::Distance => (),
                Kind::Rail | Kind::Slider => (joint.rail_end, joint.reference) = (point(args, 7), real(args, 9)),
            }
            world.add_joint(joint)
        }),
        "destroy" => world!(|world, args| Some(world.remove_joint(KIND, id(args, 1)))),
        "get_body1" => joint!(|joint| joint.bodies[0]),
        "get_body2" => joint!(|joint| joint.bodies[1]),
        "get_rotation" | "get_distance" | "get_position" => {
            world!(|world, args| world.joint_value(world.joints[KIND].get(id(args, 1))?))
        },
        "get_xforce" | "get_normal_force" => joint!(|joint| joint.held[0]),
        "get_yforce" | "get_torque" => joint!(|joint| joint.held[1]),
        "get_combined_force" => joint!(|joint| joint.holds_with()),
        "get_motor_force" | "get_motor_torque" => joint!(|joint| joint.motor_push),
        "get_limit_force" | "get_limit_torque" => joint!(|joint| joint.limit_push[0] + joint.limit_push[1]),
        "set_max_force" | "set_max_normal_force" => change!(|joint, args| joint.max_force = real(args, 2)),
        "set_max_combined_force" => {
            change!(|joint, args| (joint.max_force, joint.radius) = (real(args, 2), real(args, 3)))
        },
        "set_motor" => change!(|joint, args| (joint.motor_force, joint.motor_speed) = (real(args, 2), real(args, 3))),
        "set_limit_settings" => {
            change!(|joint, args| (joint.contact_threshold, joint.speed_threshold) = (real(args, 2), real(args, 3)))
        },
        "set_lower_limit" => change!(|joint, args| joint.set_limit(0, limit(args))),
        "set_upper_limit" => change!(|joint, args| joint.set_limit(1, limit(args))),
        "set_lower_spring" => change!(|joint, args| joint.springs[0] = spring(args)),
        "set_upper_spring" => change!(|joint, args| joint.springs[1] = spring(args)),
        _ => return None,
    })
}

fn view(what: &str) -> Option<Function> {
    Some(match what {
        "create" => world!(|world, _args| Some(world.views.add(View::default()))),
        "destroy" => world!(|world, args| Some(world.views.remove(id(args, 1)).is_some())),
        "set_rectangle" => world!(|world, args| Some(world.views.get_mut(id(args, 1))?.corners = rectangle(args, 2))),
        _ => return None,
    })
}

fn water(what: &str) -> Option<Function> {
    Some(match what {
        "create" => world!(|world, _args| Some(world.waters.add(Water::default()))),
        "destroy" => world!(|world, args| {
            world.wake();
            Some(world.waters.remove(id(args, 1)).is_some())
        }),
        "set_parameters" => world!(|world, args| {
            let water = world.waters.get_mut(id(args, 1))?;
            [water.density, water.linear_drag, water.quadratic_drag] = [2, 3, 4].map(|i| real(args, i));
            (water.speed, water.gravity) = (point(args, 5), point(args, 7));
            Some(())
        }),
        "set_collision" => world!(|world, args| Some(world.waters.get_mut(id(args, 1))?.filter = filter(args, 2))),
        "set_rectangle" => world!(|world, args| Some(world.waters.get_mut(id(args, 1))?.corners = rectangle(args, 2))),
        _ => return None,
    })
}

/// Lines from place to place, each in a colour
type Lines = Vec<(V, V, i32)>;

fn debug_draw(what: &str) -> Option<Function> {
    macro_rules! draw {
        (|$world:ident, $args:ident, $lines:ident| $body:expr) => {
            Function::Engine(|game, $args| {
                let mut $lines = Lines::new();
                let $world = game.gm82.physics.worlds.get_mut(id($args, 0));
                let exists = $world.map(|$world| $body).is_some();
                draw_lines(game, &$lines);
                Ok(Value::from(exists.answer()))
            })
        };
    }
    Some(match what {
        "set_transformation" => Function::Engine(|game, args| {
            game.gm82.physics.drawn = Some((real(args, 3), real(args, 2), point(args, 0)));
            Ok(Value::from(1.0))
        }),
        "bodies" => draw!(|world, args, lines| {
            world.place_shapes();
            for (_, body) in world.bodies.iter() {
                let colour = real(args, if body.fixed { 1 } else { 2 }) as i32;
                for (_, shape) in body.shapes.iter() {
                    match shape.placed() {
                        Form::Circle { middle, radius } => {
                            circle(&mut lines, *middle, *radius, colour);
                            let edge = Place::new(*middle, body.angle).point(v(*radius, 0.0));
                            lines.push((*middle, edge, colour));
                        },
                        Form::Sides { corners, .. } => outline(&mut lines, corners, colour),
                    }
                }
            }
        }),
        "links" => draw!(|world, args, lines| {
            world.place_shapes();
            let [shapes, contacts, joints] = [1, 2, 3].map(|i| real(args, i) as i32);
            for (_, body) in world.bodies.iter() {
                lines.extend(body.shapes.iter().map(|(_, shape)| (body.at, shape.placed().area().1, shapes)));
            }
            for (_, contact) in world.contacts.iter() {
                for point in contact.points.iter().filter(|point| point.active) {
                    let bodies = contact.bodies.iter().filter_map(|&id| world.bodies.get(id));
                    lines.extend(bodies.map(|body| (body.at, point.at, contacts)));
                }
            }
            for (_, joint) in world.joints.iter().flat_map(List::iter) {
                for (&body, end) in joint.bodies.iter().zip(joint.ends) {
                    lines.extend(world.bodies.get(body).map(|body| (body.at, body.place().point(end), joints)));
                }
            }
        }),
        "views" => draw!(|world, args, lines| {
            for (_, view) in world.views.iter() {
                let [a, b] = view.corners;
                outline(&mut lines, &[a, v(b.x, a.y), b, v(a.x, b.y)], real(args, 1) as i32);
            }
        }),
        "velocity" => draw!(|world, args, lines| {
            for (_, body) in world.bodies.iter() {
                arrows(&mut lines, body.at, body.speed, body.turning, args);
            }
        }),
        "forces" => draw!(|world, args, lines| {
            for (_, body) in world.bodies.iter().filter(|(_, body)| !body.fixed) {
                arrows(&mut lines, body.at, body.gravity * body.mass, 0.0, args);
                for (_, force) in body.forces.iter() {
                    let place = body.place();
                    let way = if force.turns_along { place.direction(force.force) } else { force.force };
                    arrows(&mut lines, place.point(force.at), way, force.torque, args);
                }
            }
        }),
        "constraints" => draw!(|world, args, lines| {
            let [contacts, joints] = [1, 2].map(|i| real(args, i) as i32);
            for (_, contact) in world.contacts.iter() {
                let along = contact.normal().turned() * 4.0;
                for point in contact.points.iter().filter(|point| point.active) {
                    lines.push((point.at - along, point.at + along, contacts));
                }
            }
            for (_, joint) in world.joints.iter().flat_map(List::iter) {
                let [Some(a), Some(b)] = joint.bodies.map(|id| world.bodies.get(id)) else { continue };
                let (a, b) = (a.place().point(joint.ends[0]), b.place());
                lines.push((a, b.point(joint.ends[1]), joints));
                if matches!(joint.kind, Kind::Rail | Kind::Slider) {
                    lines.push((b.point(joint.ends[1]), b.point(joint.rail_end), joints));
                }
            }
        }),
        _ => return None,
    })
}

fn outline(lines: &mut Lines, corners: &[V], colour: i32) {
    lines.extend((0..corners.len()).map(|i| (corners[i], corners[(i + 1) % corners.len()], colour)));
}

fn circle(lines: &mut Lines, middle: V, radius: f64, colour: i32) {
    let edge = |i| Place::new(middle, i as f64 * std::f64::consts::PI / 12.0).point(v(radius, 0.0));
    outline(lines, &(0..24).map(edge).collect::<Vec<_>>(), colour);
}

/// Something with a direction, and a part of a circle for how much it turns. The colour and the sizes are arguments.
fn arrows(lines: &mut Lines, at: V, way: V, turning: f64, args: &[Value]) {
    let (colour, size, turn_size) = (real(args, 1) as i32, real(args, 2), real(args, 3));
    lines.push((at, at + way * size, colour));
    let step = (turning * turn_size).max(-6.2).min(6.2) / 16.0;
    if step != 0.0 {
        let edge = |i: i32| Place::new(at, step * i as f64).point(v(16.0, 0.0));
        lines.extend((0..16).map(|i| (edge(i), edge(i + 1), colour)));
    }
}

fn draw_lines(game: &mut Game, lines: &Lines) {
    let (scale, angle, at) = game.gm82.physics.drawn.unwrap_or((1.0, 0.0, V::default()));
    let place = Place::new(at, angle);
    let alpha = game.draw_alpha.into();
    for &(a, b, colour) in lines {
        let (a, b) = (place.point(a * scale), place.point(b * scale));
        game.renderer.draw_line(a.x, a.y, b.x, b.y, None, colour, colour, alpha);
    }
}
