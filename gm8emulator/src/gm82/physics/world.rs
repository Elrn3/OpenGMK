//! The worlds of ExtremePhysics: bodies with shapes, what holds them together, and how they move.
//!
//! A step works as in most engines of this kind (sequential impulses, as in Erin Catto's talks): forces change the
//! speeds, then everything that bodies mustn't do (go into each other, leave a joint) is put right one after the other
//! again and again until it nearly fits together, then the bodies move, and what's still wrong about their places is
//! put right the same way. What the pushes were is where the next step starts from.

use super::shapes::{cut_out, touch, Form, Place, Touch, V};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Things in the order in which they were made. Their numbers count from 1 and aren't given a second time.
#[derive(Clone, Serialize, Deserialize)]
pub struct List<T> {
    last: u32,
    all: Vec<(u32, T)>,
}

impl<T> Default for List<T> {
    fn default() -> Self {
        Self { last: 0, all: Vec::new() }
    }
}

impl<T> List<T> {
    pub fn add(&mut self, thing: T) -> u32 {
        self.last += 1;
        self.all.push((self.last, thing));
        self.last
    }

    fn place_of(&self, id: u32) -> Option<usize> {
        self.all.binary_search_by_key(&id, |(id, _)| *id).ok()
    }

    pub fn get(&self, id: u32) -> Option<&T> {
        self.place_of(id).map(|i| &self.all[i].1)
    }

    pub fn get_mut(&mut self, id: u32) -> Option<&mut T> {
        self.place_of(id).map(|i| &mut self.all[i].1)
    }

    pub fn exists(&self, id: u32) -> bool {
        self.place_of(id).is_some()
    }

    pub fn remove(&mut self, id: u32) -> Option<T> {
        self.place_of(id).map(|i| self.all.remove(i).1)
    }

    pub fn clear(&mut self) {
        self.all.clear();
    }

    pub fn count(&self) -> f64 {
        self.all.len() as f64
    }

    /// The numbers of neighbours, 0 for none
    pub fn first(&self) -> u32 {
        self.all.first().map_or(0, |(id, _)| *id)
    }

    pub fn last(&self) -> u32 {
        self.all.last().map_or(0, |(id, _)| *id)
    }

    pub fn next(&self, id: u32) -> u32 {
        self.place_of(id).and_then(|i| self.all.get(i + 1)).map_or(0, |(id, _)| *id)
    }

    pub fn previous(&self, id: u32) -> u32 {
        self.place_of(id).and_then(|i| self.all.get(i.checked_sub(1)?)).map_or(0, |(id, _)| *id)
    }

    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (u32, &T)> {
        self.all.iter().map(|(id, thing)| (*id, thing))
    }
}

/// What a game can keep with everything
pub type Vars = [f64; 5];

/// Which shapes meet each other
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct Filter {
    pub masks: [u32; 2],
    pub group: u32,
}

impl Filter {
    pub fn meets(&self, other: &Self) -> bool {
        (self.masks[0] & other.masks[1] != 0 || self.masks[1] & other.masks[0] != 0)
            && (self.group == 0 || self.group != other.group)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Material {
    pub restitution: f64,
    pub friction: f64,
    /// How fast the surface goes outwards, for things that bounce, and around the shape counterclockwise, for belts
    pub outwards: f64,
    pub around: f64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Shape {
    /// As seen from the body's origin
    own: Form,
    /// In the world, as of the last `place_shapes`, and its lowest and highest coordinates there
    placed: Form,
    bounds: [V; 2],
    density: f64,
    /// The polygon it's made of, which stays as long as the shape does
    polygon: u32,
    pub filter: Filter,
    pub material: Material,
    pub vars: Vars,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Force {
    /// Seen from the body's origin
    pub at: V,
    pub turns_along: bool,
    pub ignore_mass: bool,
    pub force: V,
    pub torque: f64,
    pub vars: Vars,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Body {
    pub fixed: bool,
    pub no_rotation: bool,
    pub mass: f64,
    pub inertia: f64,
    /// The centre of its mass, as seen from its origin
    pub center: V,
    /// Where that is in the world
    pub at: V,
    pub angle: f64,
    pub speed: V,
    pub turning: f64,
    pub max_speed: f64,
    pub max_turning: f64,
    pub gravity: V,
    pub damping: f64,
    pub turn_damping: f64,
    /// Whether what contacts and joints push with is kept for the next step
    pub keeps: [bool; 2],
    pub may_sleep: bool,
    pub may_sleep_unseen: bool,
    pub sleeping: bool,
    /// How long it has been nearly still and out of all views
    pub still_time: f64,
    pub unseen_time: f64,
    pub shapes: List<Shape>,
    pub forces: List<Force>,
    /// The corners of a chain of boxes that's being made, and the first and last box of the finished one
    pub chain: Vec<V>,
    pub chain_shapes: [u32; 2],
    pub vars: Vars,
    /// Whether its shapes aren't where they should be
    moved: bool,
    /// Whether the game changed how it moves since the last step
    changed: bool,
}

/// Where two shapes touch
#[derive(Clone, Serialize, Deserialize)]
pub struct Contact {
    pub bodies: [u32; 2],
    pub shapes: [u32; 2],
    touch: Touch,
    /// The direction and the ends of the points as the bodies see them from their centres
    own_normal: V,
    own_ends: [[V; 2]; 2],
    pub points: [Point; 2],
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct Point {
    pub active: bool,
    pub at: V,
    pub separation: f64,
    /// What it pushed with in the last step
    pub push: f64,
    pub friction: f64,
    /// How fast the bodies went away from and along each other before that
    pub speed: f64,
    pub slip: f64,
    corner: u32,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Kind {
    Hinge,
    Distance,
    Rail,
    Slider,
}

pub const KINDS: usize = 4;

/// A joint has something along which its bodies can still move: the angle between them, a distance, or the place on a
/// rail. That's what its motor, its limits and its springs are for.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Joint {
    pub kind: Kind,
    pub bodies: [u32; 2],
    /// Where it holds them, as seen from their origins
    pub ends: [V; 2],
    /// Where the rail ends that starts at the second body's point
    pub rail_end: V,
    /// The difference between the angles that counts as 0
    pub reference: f64,
    /// The most it holds with, or 0, and the radius with which a slider's torque counts for that
    pub max_force: f64,
    pub radius: f64,
    pub motor_force: f64,
    pub motor_speed: f64,
    pub contact_threshold: f64,
    pub speed_threshold: f64,
    pub limits: [Limit; 2],
    pub springs: [Spring; 2],
    /// What it pushed with in the last step
    pub held: [f64; 2],
    pub motor_push: f64,
    pub limit_push: [f64; 2],
    pub vars: Vars,
}

/// The lowest or the highest value
#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    pub max_force: f64,
    pub value: f64,
    pub restitution: f64,
    pub speed: f64,
    pub reached: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Spring {
    pub strength: f64,
    pub value: f64,
    pub damping: f64,
}

/// The part of a world that the game looks at
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct View {
    pub corners: [V; 2],
    pub vars: Vars,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Water {
    pub corners: [V; 2],
    pub density: f64,
    pub linear_drag: f64,
    pub quadratic_drag: f64,
    pub speed: V,
    pub gravity: V,
    pub filter: Filter,
    pub vars: Vars,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Polygon {
    pub corners: Vec<V>,
    /// What it is after ep_polygon_initialize
    pub form: Option<Form>,
    pub vars: Vars,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct Settings {
    pub timestep: f64,
    pub iterations: u32,
    pub position_iterations: u32,
    pub contact_threshold: f64,
    pub speed_threshold: f64,
    pub baumgarte: f64,
    pub mass_bias: f64,
    pub position_factor: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            timestep: 1.0,
            iterations: 20,
            position_iterations: 10,
            contact_threshold: 0.1,
            speed_threshold: 0.5,
            baumgarte: 0.1,
            mass_bias: 0.5,
            position_factor: 1.0,
        }
    }
}

/// When bodies fall asleep: a time of 0 is never
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct Sleeping {
    pub enabled: bool,
    pub time: f64,
    pub unseen_time: f64,
    pub speed: f64,
    pub turning: f64,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct World {
    pub settings: Settings,
    pub sleeping: Sleeping,
    pub polygons: List<Polygon>,
    pub bodies: List<Body>,
    pub contacts: List<Contact>,
    pub joints: [List<Joint>; KINDS],
    pub views: List<View>,
    pub waters: List<Water>,
    /// The bodies and shapes that the last test found
    pub hits: Vec<[u32; 2]>,
    /// The corners of a polygon that's being divided, and the first and the last polygon that came out of one
    pub multipoly: Vec<V>,
    pub multipoly_parts: [u32; 2],
    pub vars: Vars,
}

impl Default for Water {
    fn default() -> Self {
        Self {
            corners: Default::default(),
            density: 0.0,
            linear_drag: 0.0,
            quadratic_drag: 0.0,
            speed: V::default(),
            gravity: V::default(),
            filter: Filter { masks: [u32::MAX; 2], group: 0 },
            vars: Vars::default(),
        }
    }
}

impl Body {
    pub fn new(fixed: bool, no_rotation: bool) -> Self {
        Self {
            fixed,
            no_rotation,
            mass: 1.0,
            inertia: 1.0,
            center: V::default(),
            at: V::default(),
            angle: 0.0,
            speed: V::default(),
            turning: 0.0,
            max_speed: 0.0,
            max_turning: 0.0,
            gravity: V::default(),
            damping: 0.0,
            turn_damping: 0.0,
            keeps: [true; 2],
            may_sleep: true,
            may_sleep_unseen: true,
            sleeping: false,
            still_time: 0.0,
            unseen_time: 0.0,
            shapes: List::default(),
            forces: List::default(),
            chain: Vec::new(),
            chain_shapes: [0; 2],
            vars: Vars::default(),
            moved: true,
            changed: false,
        }
    }

    /// Seen from its centre
    fn center_place(&self) -> Place {
        Place::new(self.at, self.angle)
    }

    pub fn origin(&self) -> V {
        self.center_place().point(-self.center)
    }

    /// Seen from its origin
    pub fn place(&self) -> Place {
        Place::new(self.origin(), self.angle)
    }

    pub fn wake(&mut self) {
        self.sleeping = false;
        self.still_time = 0.0;
        self.unseen_time = 0.0;
        self.changed = true;
    }

    /// Puts it to where `own`, a point as seen from its origin, is at `at`
    pub fn put(&mut self, own: V, at: V, angle: f64) {
        let center = Place::new(at, angle).point(self.center - own);
        if center != self.at || angle != self.angle {
            self.at = center;
            self.angle = angle;
            self.moved = true;
            self.wake();
        }
    }

    pub fn set_speed(&mut self, speed: V, turning: f64) {
        if speed != self.speed || turning != self.turning {
            self.speed = speed;
            self.turning = turning;
            self.wake();
        }
    }

    /// From its centre to a point as seen from its origin
    pub fn arm(&self, own: V) -> V {
        Place::new(V::default(), self.angle).direction(own - self.center)
    }

    pub fn speed_at(&self, own: V) -> V {
        self.speed + self.arm(own).turned() * self.turning
    }

    fn lightness(&self) -> f64 {
        if self.fixed || self.mass <= 0.0 { 0.0 } else { 1.0 / self.mass }
    }

    fn looseness(&self) -> f64 {
        if self.fixed || self.no_rotation || self.inertia <= 0.0 { 0.0 } else { 1.0 / self.inertia }
    }

    /// A sudden push at the end of an arm from its centre
    pub fn push(&mut self, arm: V, push: V, torque: f64, ignore_mass: bool) {
        let (lightness, looseness) = match ignore_mass {
            true => (!self.fixed as u32 as f64, !(self.fixed || self.no_rotation) as u32 as f64),
            false => (self.lightness(), self.looseness()),
        };
        self.speed += push * lightness;
        self.turning += (arm.turned().dot(push) + torque) * looseness;
    }

    /// A push from the game. One that doesn't wake a body does nothing to one that's asleep.
    pub fn pushed(&mut self, arm: V, push: V, torque: f64, ignore_mass: bool, awake: bool) {
        if awake {
            self.wake();
        }
        if !self.sleeping {
            self.push(arm, push, torque, ignore_mass);
        }
    }

    /// Works out its mass, its centre and how hard it is to turn. It stays where it is. False if it has no mass.
    pub fn calculate_mass(&mut self) -> bool {
        let parts: Vec<(f64, V, f64)> = self
            .shapes
            .iter()
            .map(|(_, shape)| {
                let (area, middle, turning) = shape.own.area();
                (area * shape.density, middle, turning * shape.density)
            })
            .collect();
        let mass: f64 = parts.iter().map(|part| part.0).sum();
        if !(mass > 0.0) {
            return false
        }
        let center = parts.iter().fold(V::default(), |sum, part| sum + part.1 * part.0) * (1.0 / mass);
        let place = self.place();
        self.mass = mass;
        self.inertia = parts.iter().map(|&(mass, middle, turning)| {
            turning + mass * (middle - center).dot(middle - center)
        }).sum();
        self.speed = self.speed_at(center);
        self.center = center;
        self.at = place.point(center);
        true
    }

    /// Moves its centre of mass, but not the body
    pub fn set_center(&mut self, center: V, update_inertia: bool) {
        let place = self.place();
        self.speed = self.speed_at(center);
        if update_inertia {
            self.inertia += self.mass * (center - self.center).dot(center - self.center);
        }
        self.center = center;
        self.at = place.point(center);
    }

    pub fn add_shape(&mut self, form: Form, density: f64, polygon: u32) -> u32 {
        self.moved = true;
        self.shapes.add(Shape {
            placed: form.clone(),
            bounds: form.bounds(),
            own: form,
            density,
            polygon,
            filter: Filter::default(),
            material: Material::default(),
            vars: Vars::default(),
        })
    }

    fn place_shapes(&mut self) {
        if self.moved {
            let place = self.place();
            for (_, shape) in &mut self.shapes.all {
                shape.own.place_into(&place, &mut shape.placed);
                shape.bounds = shape.placed.bounds();
            }
            self.moved = false;
        }
    }

    fn limit_speed(&mut self) {
        let speed = self.speed.length();
        if self.max_speed > 0.0 && speed > self.max_speed {
            self.speed = self.speed * (self.max_speed / speed);
        }
        if self.max_turning > 0.0 {
            self.turning = self.turning.max(-self.max_turning).min(self.max_turning);
        }
    }
}

impl Contact {
    fn update(&mut self, touch: Touch, bodies: [&Body; 2]) {
        let places = bodies.map(Body::center_place);
        self.own_normal = touch.side.map_or(V::default(), |side| places[side].own_direction(touch.normal));
        let old = std::mem::take(&mut self.points);
        for (i, meeting) in touch.points[..touch.count].iter().enumerate() {
            self.own_ends[i] = [0, 1].map(|k| places[k].own_point(meeting.ends[k]));
            let known = old.iter().find(|point| point.active && point.corner == meeting.corner);
            self.points[i] = Point {
                active: true,
                at: meeting.ends[0] + touch.normal * (touch.radii[0] + meeting.separation / 2.0),
                separation: meeting.separation,
                corner: meeting.corner,
                ..known.copied().unwrap_or_default()
            };
        }
        self.touch = touch;
    }

    /// From the first body to the second
    pub fn normal(&self) -> V {
        self.touch.normal
    }

    pub fn is_of(&self, body: u32, shape: u32) -> bool {
        (0..2).any(|k| self.bodies[k] == body && self.shapes[k] == shape)
    }
}

/// How a body moves while a step is worked out
struct Motion {
    lightness: f64,
    looseness: f64,
    at: V,
    angle: f64,
    speed: V,
    turning: f64,
}

impl Motion {
    fn of(body: &Body) -> Self {
        Self {
            lightness: if body.sleeping { 0.0 } else { body.lightness() },
            looseness: if body.sleeping { 0.0 } else { body.looseness() },
            at: body.at,
            angle: body.angle,
            speed: body.speed,
            turning: body.turning,
        }
    }
}

/// A direction in which one body moves away from another, or in which they turn against each other
#[derive(Clone, Copy)]
struct Row {
    bodies: [usize; 2],
    direction: V,
    turns: [f64; 2],
    /// How much push changes that speed by 1
    mass: f64,
}

impl Row {
    fn new(moving: &[Motion], bodies: [usize; 2], direction: V, turns: [f64; 2]) -> Self {
        let mut row = Self { bodies, direction, turns, mass: 0.0 };
        let give = row.shared_give(&row, moving);
        row.mass = if give > 0.0 { 1.0 / give } else { 0.0 };
        row
    }

    /// For points at the ends of arms from the bodies' centres
    fn between(moving: &[Motion], bodies: [usize; 2], arms: [V; 2], direction: V) -> Self {
        let turns = [direction.dot(arms[0].turned()), -direction.dot(arms[1].turned())];
        Self::new(moving, bodies, direction, turns)
    }

    /// How much a push along the other row changes the speed along this one
    fn shared_give(&self, other: &Self, moving: &[Motion]) -> f64 {
        let [a, b] = self.bodies.map(|i| &moving[i]);
        self.direction.dot(other.direction) * (a.lightness + b.lightness)
            + self.turns[0] * other.turns[0] * a.looseness
            + self.turns[1] * other.turns[1] * b.looseness
    }

    fn speed(&self, moving: &[Motion]) -> f64 {
        let [a, b] = self.bodies.map(|i| &moving[i]);
        self.direction.dot(a.speed - b.speed) + self.turns[0] * a.turning + self.turns[1] * b.turning
    }

    fn push(&self, moving: &mut [Motion], push: f64) {
        for (k, sign) in [(0, 1.0), (1, -1.0)] {
            let body = &mut moving[self.bodies[k]];
            body.speed += self.direction * (push * body.lightness * sign);
            body.turning += self.turns[k] * push * body.looseness;
        }
    }

    /// The same for the bodies' places
    fn shift(&self, moving: &mut [Motion], push: f64) {
        for (k, sign) in [(0, 1.0), (1, -1.0)] {
            let body = &mut moving[self.bodies[k]];
            body.at += self.direction * (push * body.lightness * sign);
            body.angle += self.turns[k] * push * body.looseness;
        }
    }

    /// Pushes until the speed is what's wanted. `total` is all it has pushed in this step, and has limits.
    fn solve(&self, moving: &mut [Motion], total: &mut f64, wanted: f64, limits: [f64; 2], relax: f64) {
        let push = (wanted - self.speed(moving)) * self.mass * relax;
        let new = (*total + push).max(limits[0]).min(limits[1]);
        self.push(moving, new - *total);
        *total = new;
    }
}

/// What both rows together have to push with to change both speeds by this much
fn solve_two(rows: &[Row; 2], moving: &[Motion], changes: [f64; 2]) -> [f64; 2] {
    let give = [0, 1].map(|i| [0, 1].map(|j| rows[i].shared_give(&rows[j], moving)));
    let size = give[0][0] * give[1][1] - give[0][1] * give[1][0];
    if size > 1e-12 * give[0][0] * give[1][1] {
        [
            (give[1][1] * changes[0] - give[0][1] * changes[1]) / size,
            (give[0][0] * changes[1] - give[1][0] * changes[0]) / size,
        ]
    } else {
        // One of them can't change anything
        [changes[0] * rows[0].mass, if rows[0].mass == 0.0 { changes[1] * rows[1].mass } else { 0.0 }]
    }
}

/// What a joint does at the moment
struct Hold {
    /// What it doesn't allow, and how far that has gone wrong
    fixed: Vec<Row>,
    errors: [f64; 2],
    /// Along which its bodies can move, and how far that is
    along: Row,
    value: f64,
}

impl Joint {
    pub fn new(kind: Kind, bodies: [u32; 2], ends: [V; 2]) -> Self {
        Self {
            kind,
            bodies,
            ends,
            rail_end: V::default(),
            reference: 0.0,
            max_force: 0.0,
            radius: 0.0,
            motor_force: 0.0,
            motor_speed: 0.0,
            contact_threshold: 0.0,
            speed_threshold: 0.0,
            limits: Default::default(),
            springs: Default::default(),
            held: Default::default(),
            motor_push: 0.0,
            limit_push: Default::default(),
            vars: Vars::default(),
        }
    }

    /// `ends` and `rail` are as seen from the bodies' centres here
    fn hold(&self, moving: &[Motion], bodies: [usize; 2], ends: [V; 2], rail: V) -> Hold {
        let [a, b] = bodies.map(|i| &moving[i]);
        let mut arms =
            [Place::new(V::default(), a.angle).direction(ends[0]), Place::new(V::default(), b.angle).direction(ends[1])];
        let apart = a.at + arms[0] - b.at - arms[1];
        let angle = a.angle - b.angle - self.reference;
        let turning = Row::new(moving, bodies, V::default(), [1.0, -1.0]);
        match self.kind {
            Kind::Hinge => Hold {
                fixed: [V { x: 1.0, y: 0.0 }, V { x: 0.0, y: 1.0 }]
                    .iter()
                    .map(|&d| Row::between(moving, bodies, arms, d))
                    .collect(),
                errors: [apart.x, apart.y],
                along: turning,
                value: angle,
            },
            Kind::Distance => {
                let value = apart.length();
                let direction = apart.lengthened(1.0);
                Hold {
                    fixed: Vec::new(),
                    errors: [0.0; 2],
                    along: Row::between(moving, bodies, arms, direction),
                    value,
                }
            },
            Kind::Rail | Kind::Slider => {
                let along = Place::new(V::default(), b.angle).direction(rail).lengthened(1.0);
                // The second body's point is the one on the rail where the first one's is now
                arms[1] = a.at + arms[0] - b.at;
                let across = Row::between(moving, bodies, arms, along.turned());
                Hold {
                    fixed: if self.kind == Kind::Slider { vec![across, turning] } else { vec![across] },
                    errors: [apart.dot(along.turned()), angle],
                    along: Row::between(moving, bodies, arms, along),
                    value: apart.dot(along),
                }
            },
        }
    }

    /// Its lowest or its highest value
    pub fn set_limit(&mut self, which: usize, limit: Limit) {
        self.limits[which] = Limit { reached: self.limits[which].reached, ..limit };
    }

    /// How much it had to hold its bodies with in the last step
    pub fn holds_with(&self) -> f64 {
        match self.kind {
            Kind::Hinge => V { x: self.held[0], y: self.held[1] }.length(),
            Kind::Slider if self.radius > 0.0 => self.held[0].abs() + self.held[1].abs() / self.radius,
            _ => self.held[0].abs(),
        }
    }

    /// Whether that's more than it may, and if so, only as much as that
    fn limit_held(&mut self, timestep: f64) -> bool {
        let (now, most) = (self.holds_with(), self.max_force * timestep);
        if self.max_force <= 0.0 || now <= most {
            return false
        }
        let factor = most / now;
        self.held[0] *= factor;
        if self.kind == Kind::Hinge || self.radius > 0.0 {
            self.held[1] *= factor;
        }
        true
    }
}

/// A joint while a step is worked out
struct Working {
    list: usize,
    joint: usize,
    bodies: [usize; 2],
    ends: [V; 2],
    rail: V,
    hold: Hold,
    /// The speeds that its limits want, for those that are reached
    wanted: [Option<f64>; 2],
    /// Whether it had to give way, so that it doesn't put the places right either
    gave_way: bool,
}

/// A point of a contact while a step is worked out
struct Touching {
    contact: usize,
    point: usize,
    normal: Row,
    tangent: Row,
    wanted: f64,
    slip: f64,
    friction: f64,
}

impl World {
    /// Where the shapes are, for bodies that moved
    pub fn place_shapes(&mut self) {
        self.bodies.all.iter_mut().for_each(|(_, body)| body.place_shapes());
    }

    pub fn remove_shape(&mut self, body: u32, shape: u32) -> bool {
        let removed = self.bodies.get_mut(body).and_then(|b| b.shapes.remove(shape)).is_some();
        self.end_contacts(|_, contact| contact.is_of(body, shape));
        removed
    }

    pub fn remove_contact(&mut self, contact: u32) -> bool {
        self.end_contacts(|id, _| id == contact)
    }

    pub fn remove_body(&mut self, body: u32) -> bool {
        self.end_contacts(|_, contact| contact.bodies.contains(&body));
        for list in &mut self.joints {
            let (gone, left) = std::mem::take(&mut list.all).into_iter().partition(|(_, j)| j.bodies.contains(&body));
            list.all = left;
            let gone: Vec<(u32, Joint)> = gone;
            for id in gone.iter().flat_map(|(_, joint)| joint.bodies) {
                self.bodies.get_mut(id).map(Body::wake);
            }
        }
        self.bodies.remove(body).is_some()
    }

    /// None if it's for a body that doesn't exist
    pub fn add_joint(&mut self, joint: Joint) -> Option<u32> {
        let bodies = joint.bodies;
        if bodies[0] == bodies[1] || !bodies.iter().all(|&id| self.bodies.exists(id)) {
            return None
        }
        self.wake_all(&bodies);
        Some(self.joints[joint.kind as usize].add(joint))
    }

    pub fn change_joint(&mut self, kind: usize, id: u32, change: impl FnOnce(&mut Joint)) -> Option<()> {
        let joint = self.joints[kind].get_mut(id)?;
        let before = joint.clone();
        change(joint);
        if *joint != before {
            self.wake_all(&before.bodies);
        }
        Some(())
    }

    pub fn remove_joint(&mut self, kind: usize, joint: u32) -> bool {
        let joint = self.joints[kind].remove(joint);
        if let Some(joint) = &joint {
            self.wake_all(&joint.bodies);
        }
        joint.is_some()
    }

    fn wake_all(&mut self, bodies: &[u32]) {
        for &id in bodies {
            self.bodies.get_mut(id).map(Body::wake);
        }
    }

    pub fn wake(&mut self) {
        self.bodies.all.iter_mut().for_each(|(_, body)| body.wake());
    }

    pub fn wake_touching(&mut self, body: u32, shape: u32) {
        let touching = self.contacts.iter().filter(|(_, contact)| contact.is_of(body, shape));
        let bodies: Vec<u32> = touching.flat_map(|(_, contact)| contact.bodies).collect();
        self.wake_all(&bodies);
    }

    /// Whether a shape is made of it
    pub fn polygon_in_use(&self, polygon: u32) -> bool {
        self.bodies.iter().any(|(_, body)| body.shapes.iter().any(|(_, shape)| shape.polygon == polygon))
    }

    fn end_contacts(&mut self, which: impl Fn(u32, &Contact) -> bool) -> bool {
        let mut woken = Vec::new();
        self.contacts.all.retain(|(id, contact)| {
            let ends = which(*id, contact);
            if ends {
                woken.extend(contact.bodies);
            }
            !ends
        });
        self.wake_all(&woken);
        !woken.is_empty()
    }

    /// Everything but the world itself
    pub fn clear(&mut self) {
        self.polygons.clear();
        self.bodies.clear();
        self.contacts.clear();
        self.joints.iter_mut().for_each(List::clear);
        self.views.clear();
        self.waters.clear();
        self.hits.clear();
        self.multipoly.clear();
        self.multipoly_parts = [0; 2];
    }

    /// Finds out what touches. Shapes start to when they overlap by more than the threshold, and stop when there's
    /// more than that between them.
    pub fn update_contacts(&mut self) {
        self.place_shapes();
        let threshold = self.settings.contact_threshold;
        let mut known = HashSet::new();
        let mut woken = Vec::new();
        let bodies = &self.bodies;
        self.contacts.all.retain_mut(|(_, contact)| {
            let touch = (|| {
                let pair = [bodies.get(contact.bodies[0])?, bodies.get(contact.bodies[1])?];
                let shapes = [pair[0].shapes.get(contact.shapes[0])?, pair[1].shapes.get(contact.shapes[1])?];
                if !shapes[0].filter.meets(&shapes[1].filter) {
                    return None
                }
                Some((touch(&shapes[0].placed, &shapes[1].placed, threshold, threshold)?, pair))
            })();
            match touch {
                Some((touch, pair)) => {
                    contact.update(touch, pair);
                    known.insert((contact.bodies, contact.shapes));
                    true
                },
                None => {
                    woken.extend(contact.bodies);
                    false
                },
            }
        });
        self.wake_all(&woken);

        // Only shapes that look for others can meet, and only if one of them can move. Of all others, only those are
        // looked at that begin further to the right than this one and before it ends.
        struct Entry<'a> {
            body: u32,
            shape: u32,
            bounds: [V; 2],
            what: &'a Shape,
            looks: bool,
            moves: bool,
        }
        let mut order: Vec<Entry> = Vec::new();
        for (id, body) in self.bodies.iter() {
            order.extend(body.shapes.iter().map(|(shape, what)| Entry {
                body: id,
                shape,
                bounds: what.bounds,
                what,
                looks: what.filter.masks[1] != 0,
                moves: !body.fixed,
            }));
        }
        order.sort_by(|a, b| a.bounds[0].x.total_cmp(&b.bounds[0].x));
        let mut open: [Vec<usize>; 4] = Default::default();
        let mut new = Vec::new();
        for (i, entry) in order.iter().enumerate() {
            for (kind, list) in open.iter_mut().enumerate() {
                if !(entry.looks || kind & 1 != 0) || !(entry.moves || kind & 2 != 0) {
                    continue
                }
                list.retain(|&j| order[j].bounds[1].x >= entry.bounds[0].x);
                for other in list.iter().map(|&j| &order[j]) {
                    if other.bounds[1].y < entry.bounds[0].y
                        || other.bounds[0].y > entry.bounds[1].y
                        || other.body == entry.body
                        || !other.what.filter.meets(&entry.what.filter)
                    {
                        continue
                    }
                    // Games expect the direction from the ground to a ball, and not the other way around
                    let round = |entry: &Entry| matches!(entry.what.own, Form::Circle { .. });
                    let [first, second] = if round(other) && !round(entry) { [entry, other] } else { [other, entry] };
                    let (bodies, shapes) = ([first.body, second.body], [first.shape, second.shape]);
                    if known.contains(&(bodies, shapes))
                        || known.contains(&([second.body, first.body], [second.shape, first.shape]))
                    {
                        continue
                    }
                    let found = touch(&first.what.placed, &second.what.placed, -threshold, threshold);
                    if let Some(touch) = found.filter(|touch| overlap(touch, threshold)) {
                        new.push((bodies, shapes, touch));
                    }
                }
            }
            open[entry.looks as usize | (entry.moves as usize) << 1].push(i);
        }
        for (bodies, shapes, touch) in new {
            let mut contact = Contact {
                bodies,
                shapes,
                touch,
                own_normal: V::default(),
                own_ends: Default::default(),
                points: Default::default(),
            };
            if let [Some(a), Some(b)] = bodies.map(|id| self.bodies.get(id)) {
                contact.update(touch, [a, b]);
                self.contacts.add(contact);
            }
        }
    }

    /// The bodies that hold on to each other, as pairs of places in the list, and whether they have to be awake
    fn links(&self) -> Vec<[usize; 2]> {
        let contacts = self.contacts.iter().map(|(_, contact)| contact.bodies);
        let joints = self.joints.iter().flat_map(|list| list.iter().map(|(_, joint)| joint.bodies));
        contacts
            .chain(joints)
            .filter_map(|[a, b]| Some([self.bodies.place_of(a)?, self.bodies.place_of(b)?]))
            .collect()
    }

    /// Which group each body is in: bodies that hold on to each other fall asleep and wake up together
    fn groups(&self, links: &[[usize; 2]]) -> Vec<usize> {
        let mut group: Vec<usize> = (0..self.bodies.all.len()).collect();
        fn top(group: &mut [usize], mut i: usize) -> usize {
            while group[i] != i {
                group[i] = group[group[i]];
                i = group[i];
            }
            i
        }
        for &[a, b] in links {
            if !self.bodies.all[a].1.fixed && !self.bodies.all[b].1.fixed {
                let (a, b) = (top(&mut group, a), top(&mut group, b));
                group[a.max(b)] = a.min(b);
            }
        }
        (0..group.len()).map(|i| top(&mut group, i)).collect()
    }

    fn wake_groups(&mut self) {
        if !self.bodies.iter().any(|(_, body)| body.sleeping) {
            return
        }
        let links = self.links();
        let groups = self.groups(&links);
        let mut awake = vec![!self.sleeping.enabled; groups.len()];
        for (i, (_, body)) in self.bodies.iter().enumerate() {
            let seen = body.unseen_time > 0.0 && self.sleeping.unseen_time > 0.0 && self.is_seen(body);
            if !body.fixed && (!body.sleeping || seen) {
                awake[groups[i]] = true;
            }
        }
        // What a fixed body does that the game moves
        for [a, b] in links {
            for (fixed, other) in [(a, b), (b, a)] {
                let body = &self.bodies.all[fixed].1;
                if body.fixed && (body.changed || body.speed != V::default() || body.turning != 0.0) {
                    awake[groups[other]] = true;
                }
            }
        }
        for (i, (_, body)) in self.bodies.all.iter_mut().enumerate() {
            if body.sleeping && awake[groups[i]] {
                body.wake();
            }
        }
    }

    fn is_seen(&self, body: &Body) -> bool {
        self.views.all.is_empty()
            || self.views.iter().any(|(_, view)| {
                body.shapes.iter().any(|(_, shape)| {
                    let ([low, high], [left_top, right_bottom]) = (shape.bounds, view.corners);
                    low.x <= right_bottom.x && low.y <= right_bottom.y && high.x >= left_top.x && high.y >= left_top.y
                })
            })
    }

    fn fall_asleep(&mut self, time: f64) {
        let rules = self.sleeping;
        if !rules.enabled || (rules.time <= 0.0 && rules.unseen_time <= 0.0) {
            return
        }
        let seen: Vec<bool> = match rules.unseen_time > 0.0 {
            true => self.bodies.iter().map(|(_, body)| self.is_seen(body)).collect(),
            false => vec![true; self.bodies.all.len()],
        };
        for (i, (_, body)) in self.bodies.all.iter_mut().enumerate() {
            let still = body.speed.length() < rules.speed && body.turning.abs() < rules.turning;
            body.still_time = if still && body.may_sleep { body.still_time + time } else { 0.0 };
            body.unseen_time = if !seen[i] && body.may_sleep_unseen { body.unseen_time + time } else { 0.0 };
        }
        let ready = |body: &Body| {
            (rules.time > 0.0 && body.still_time >= rules.time)
                || (rules.unseen_time > 0.0 && body.unseen_time >= rules.unseen_time)
        };
        if !self.bodies.iter().any(|(_, body)| !body.fixed && !body.sleeping && ready(body)) {
            return
        }
        let groups = self.groups(&self.links());
        let mut sleepy = vec![true; groups.len()];
        for (i, (_, body)) in self.bodies.iter().enumerate() {
            if !body.fixed && !body.sleeping && !ready(body) {
                sleepy[groups[i]] = false;
            }
        }
        for (i, (_, body)) in self.bodies.all.iter_mut().enumerate() {
            if !body.fixed && sleepy[groups[i]] {
                body.sleeping = true;
                body.speed = V::default();
                body.turning = 0.0;
            }
        }
    }

    /// Gravity, forces, water and damping
    fn apply_forces(&mut self, time: f64) {
        for (_, body) in &mut self.bodies.all {
            if body.fixed || body.sleeping {
                continue
            }
            if body.lightness() > 0.0 {
                body.speed += body.gravity * time;
            }
            let forces: Vec<(V, V, f64, bool)> = body
                .forces
                .iter()
                .map(|(_, f)| {
                    let place = Place::new(V::default(), body.angle);
                    let force = if f.turns_along { place.direction(f.force) } else { f.force };
                    (body.arm(f.at), force, f.torque, f.ignore_mass)
                })
                .collect();
            for (arm, force, torque, ignore_mass) in forces {
                body.push(arm, force * time, torque * time, ignore_mass);
            }
            for (_, water) in &self.waters.all {
                water.push(body, time);
            }
            body.speed = body.speed * (1.0 - body.damping * time).max(0.0);
            body.turning *= (1.0 - body.turn_damping * time).max(0.0);
            body.limit_speed();
        }
    }

    pub fn step(&mut self) {
        let settings = self.settings;
        let time = settings.timestep;
        let per_time = if time > 0.0 { 1.0 / time } else { 0.0 };
        let relax = 1.0 + settings.mass_bias.max(-1.0).min(0.99);
        self.wake_groups();
        self.apply_forces(time);
        let mut moving: Vec<Motion> = self.bodies.iter().map(|(_, body)| Motion::of(body)).collect();
        let works = |bodies: [usize; 2]| bodies.iter().any(|&i| moving[i].lightness > 0.0 || moving[i].looseness > 0.0);

        // What has to be worked out
        let mut holds = Vec::new();
        for (list, joints) in self.joints.iter().enumerate() {
            for (i, (_, joint)) in joints.iter().enumerate() {
                let [Some(a), Some(b)] = joint.bodies.map(|id| self.bodies.place_of(id)) else { continue };
                if a == b || !works([a, b]) {
                    continue
                }
                let centers = [a, b].map(|k| self.bodies.all[k].1.center);
                let ends = [joint.ends[0] - centers[0], joint.ends[1] - centers[1]];
                let rail = joint.rail_end - joint.ends[1];
                holds.push(Working {
                    list,
                    joint: i,
                    bodies: [a, b],
                    ends,
                    rail,
                    hold: joint.hold(&moving, [a, b], ends, rail),
                    wanted: [None; 2],
                    gave_way: false,
                });
            }
        }
        let mut touching = Vec::new();
        for (i, (_, contact)) in self.contacts.all.iter_mut().enumerate() {
            let [Some(a), Some(b)] = contact.bodies.map(|id| self.bodies.place_of(id)) else { continue };
            if !works([a, b]) {
                continue
            }
            let pair = [&self.bodies.all[a].1, &self.bodies.all[b].1];
            let materials = [0, 1].map(|k| pair[k].shapes.get(contact.shapes[k]).map_or(Material::default(), |s| s.material));
            let normal = contact.touch.normal;
            let keeps = pair[0].keeps[0] && pair[1].keeps[0];
            for (p, point) in contact.points.iter_mut().enumerate().filter(|(_, point)| point.active) {
                // Away from the first body is what counts
                let arms = [point.at - moving[b].at, point.at - moving[a].at];
                let row = Row::between(&moving, [b, a], arms, normal);
                let tangent = Row::between(&moving, [b, a], arms, normal.turned());
                point.speed = row.speed(&moving);
                point.slip = tangent.speed(&moving);
                if !keeps {
                    (point.push, point.friction) = (0.0, 0.0);
                }
                // The numbers that the real WannaFest22 shows need the geometric mean (see the test `ball`)
                let mean = |a: f64, b: f64| (a * b).max(0.0).sqrt();
                let bounce = mean(materials[0].restitution, materials[1].restitution);
                touching.push(Touching {
                    contact: i,
                    point: p,
                    normal: row,
                    tangent,
                    wanted: materials[0].outwards
                        + materials[1].outwards
                        + bounce * (-point.speed - settings.speed_threshold).max(0.0)
                        + settings.baumgarte * (-point.separation - settings.contact_threshold).max(0.0) * per_time,
                    slip: materials[0].around + materials[1].around,
                    friction: mean(materials[0].friction, materials[1].friction),
                });
            }
        }

        // Springs are forces. Limits that aren't reached don't do anything.
        for work in &mut holds {
            let joint = &mut self.joints[work.list].all[work.joint].1;
            let (along, value) = (work.hold.along, work.hold.value);
            let speed = along.speed(&moving);
            for (k, spring) in joint.springs.iter().enumerate() {
                let out = value - spring.value;
                if spring.strength != 0.0 && (if k == 0 { out < 0.0 } else { out > 0.0 }) {
                    along.push(&mut moving, -(spring.strength * out + spring.damping * speed) * time);
                }
            }
            let threshold = joint.contact_threshold;
            for (k, limit) in joint.limits.iter_mut().enumerate() {
                // How far the value is from what it may be, and how fast it gets further
                let (left, leaving) = match k {
                    0 => (value - limit.value, speed - limit.speed),
                    _ => (limit.value - value, limit.speed - speed),
                };
                limit.reached = limit.max_force > 0.0 && left < if limit.reached { threshold } else { -threshold };
                if limit.reached {
                    let bounce = limit.restitution * (-leaving - joint.speed_threshold).max(0.0);
                    let error = settings.baumgarte * (-left - threshold).max(0.0) * per_time;
                    work.wanted[k] = Some(limit.speed + if k == 0 { bounce + error } else { -bounce - error });
                } else {
                    joint.limit_push[k] = 0.0;
                }
            }
            let pair = work.bodies.map(|i| self.bodies.all[i].1.keeps[1]);
            if !(pair[0] && pair[1]) {
                (joint.held, joint.motor_push, joint.limit_push) = Default::default();
            }
            if joint.motor_force <= 0.0 {
                joint.motor_push = 0.0;
            }
            // The last step's pushes are the best guess for this one's
            for (row, held) in work.hold.fixed.iter().zip(joint.held) {
                row.push(&mut moving, held);
            }
            along.push(&mut moving, joint.motor_push + joint.limit_push[0] + joint.limit_push[1]);
        }
        for touching in &touching {
            let point = &self.contacts.all[touching.contact].1.points[touching.point];
            touching.normal.push(&mut moving, point.push);
            touching.tangent.push(&mut moving, point.friction);
        }

        for _ in 0..settings.iterations {
            for work in &mut holds {
                let joint = &mut self.joints[work.list].all[work.joint].1;
                let along = work.hold.along;
                if joint.motor_force > 0.0 {
                    let most = joint.motor_force * time;
                    along.solve(&mut moving, &mut joint.motor_push, joint.motor_speed, [-most, most], relax);
                }
                for (k, wanted) in work.wanted.iter().enumerate() {
                    if let Some(wanted) = wanted {
                        let most = joint.limits[k].max_force * time;
                        let limits = if k == 0 { [0.0, most] } else { [-most, 0.0] };
                        along.solve(&mut moving, &mut joint.limit_push[k], *wanted, limits, relax);
                    }
                }
                let before = joint.held;
                match work.hold.fixed[..] {
                    [a, b] => {
                        let rows = [a, b];
                        let push = solve_two(&rows, &moving, rows.map(|row| -row.speed(&moving) * relax));
                        joint.held[0] += push[0];
                        joint.held[1] += push[1];
                    },
                    [row] => joint.held[0] -= row.speed(&moving) * row.mass * relax,
                    _ => (),
                }
                work.gave_way = joint.limit_held(time);
                for (k, row) in work.hold.fixed.iter().enumerate() {
                    row.push(&mut moving, joint.held[k] - before[k]);
                }
            }
            for touching in &touching {
                let point = &mut self.contacts.all[touching.contact].1.points[touching.point];
                let most = touching.friction * point.push;
                touching.tangent.solve(&mut moving, &mut point.friction, touching.slip, [-most, most], relax);
                touching.normal.solve(&mut moving, &mut point.push, touching.wanted, [0.0, f64::INFINITY], relax);
            }
        }

        for ((_, body), motion) in self.bodies.all.iter_mut().zip(&mut moving) {
            if body.sleeping {
                continue
            }
            (body.speed, body.turning) = (motion.speed, motion.turning);
            if !body.fixed {
                body.limit_speed();
            }
            motion.at += body.speed * time;
            motion.angle += body.turning * time;
        }

        for _ in 0..settings.position_iterations {
            let mut worst = 0.0f64;
            for work in &holds {
                let joint = &self.joints[work.list].all[work.joint].1;
                for (k, limit) in joint.limits.iter().enumerate() {
                    if !limit.reached || joint.limit_push[k].abs() >= limit.max_force * time {
                        continue
                    }
                    let hold = joint.hold(&moving, work.bodies, work.ends, work.rail);
                    let stays = if k == 0 { joint.contact_threshold } else { -joint.contact_threshold };
                    let error = hold.value - limit.value + stays;
                    if if k == 0 { error < 0.0 } else { error > 0.0 } {
                        hold.along.shift(&mut moving, -error * hold.along.mass * settings.position_factor);
                        worst = worst.max(error.abs());
                    }
                }
                if work.gave_way || work.hold.fixed.is_empty() {
                    continue
                }
                let hold = joint.hold(&moving, work.bodies, work.ends, work.rail);
                let changes = hold.errors.map(|error| -error * settings.position_factor);
                match hold.fixed[..] {
                    [a, b] => {
                        let push = solve_two(&[a, b], &moving, changes);
                        a.shift(&mut moving, push[0]);
                        b.shift(&mut moving, push[1]);
                    },
                    _ => hold.fixed[0].shift(&mut moving, changes[0] * hold.fixed[0].mass),
                }
                worst = hold.errors[..hold.fixed.len()].iter().fold(worst, |worst, error| worst.max(error.abs()));
            }
            for touching in &touching {
                let contact = &self.contacts.all[touching.contact].1;
                let [b, a] = touching.normal.bodies;
                let places = [a, b].map(|i| Place::new(moving[i].at, moving[i].angle));
                let ends = [0, 1].map(|k| places[k].point(contact.own_ends[touching.point][k]));
                let radii = contact.touch.radii;
                let (normal, distance) = match contact.touch.side {
                    Some(side) => {
                        let normal = places[side].direction(contact.own_normal);
                        (normal, normal.dot(ends[1] - ends[0]))
                    },
                    None => {
                        let apart = ends[1] - ends[0];
                        let distance = apart.length();
                        if distance == 0.0 {
                            continue
                        }
                        (apart * (1.0 / distance), distance)
                    },
                };
                let separation = distance - radii[0] - radii[1];
                // As much overlap stays as a new contact needs, also in the real game
                let error = separation + settings.contact_threshold;
                if error < 0.0 {
                    let at = ends[0] + normal * (radii[0] + separation / 2.0);
                    let row = Row::between(&moving, [b, a], [at - moving[b].at, at - moving[a].at], normal);
                    row.shift(&mut moving, -error * row.mass * settings.position_factor);
                    worst = worst.max(-error);
                }
            }
            if worst < 1e-10 {
                break
            }
        }

        for ((_, body), motion) in self.bodies.all.iter_mut().zip(&moving) {
            if !body.sleeping && (body.at != motion.at || body.angle != motion.angle) {
                (body.at, body.angle) = (motion.at, motion.angle);
                body.moved = true;
            }
            body.changed = false;
        }
        if self.sleeping.enabled && self.sleeping.unseen_time > 0.0 {
            self.place_shapes();
        }
        self.fall_asleep(time);
    }

    /// Counts the shapes that `form` overlaps, and remembers them
    pub fn test(&mut self, body: Option<u32>, form: &Form, threshold: f64, filter: &Filter) -> f64 {
        self.place_shapes();
        self.hits.clear();
        let [low, high] = form.bounds();
        for (id, tested) in self.bodies.iter().filter(|(id, _)| body.map_or(true, |body| body == *id)) {
            for (shape, what) in tested.shapes.iter() {
                let [from, to] = what.bounds;
                let near = low.x <= to.x && low.y <= to.y && high.x >= from.x && high.y >= from.y;
                if near && what.filter.meets(filter) && what.overlaps(form, threshold) {
                    self.hits.push([id, shape]);
                }
            }
        }
        self.hits.len() as f64
    }

    /// How far it is from there to the first shape in this direction, or -1
    pub fn ray(&mut self, body: Option<u32>, from: V, way: V, filter: &Filter) -> f64 {
        self.place_shapes();
        self.hits.clear();
        let mut nearest = f64::INFINITY;
        for (id, tested) in self.bodies.iter().filter(|(id, _)| body.map_or(true, |body| body == *id)) {
            for (shape, what) in tested.shapes.iter().filter(|(_, what)| what.filter.meets(filter)) {
                if let Some(t) = what.placed.ray(from, way).filter(|&t| t < nearest) {
                    nearest = t;
                    self.hits = vec![[id, shape]];
                }
            }
        }
        if nearest.is_finite() { nearest * way.length() } else { -1.0 }
    }

    /// The number a joint's angle, distance or place on its rail has at the moment
    pub fn joint_value(&self, joint: &Joint) -> Option<f64> {
        let bodies = [self.bodies.get(joint.bodies[0])?, self.bodies.get(joint.bodies[1])?];
        let moving = bodies.map(Motion::of);
        let ends = [0, 1].map(|k| joint.ends[k] - bodies[k].center);
        Some(joint.hold(&moving, [0, 1], ends, joint.rail_end - joint.ends[1]).value)
    }
}

/// Whether shapes overlap by more than the threshold
pub fn overlap(touch: &Touch, threshold: f64) -> bool {
    touch.points[..touch.count].iter().any(|point| point.separation < -threshold)
}

impl Shape {
    pub fn overlaps(&self, form: &Form, threshold: f64) -> bool {
        touch(&self.placed, form, -threshold, -threshold).is_some_and(|touch| overlap(&touch, threshold))
    }

    /// In the world, as of the last `place_shapes`
    pub fn placed(&self) -> &Form {
        &self.placed
    }
}

impl Water {
    /// It carries what's in it and slows it down. The manual only says that this is much simpler than real water.
    fn push(&self, body: &mut Body, time: f64) {
        let place = body.place();
        let mut parts = Vec::new();
        for (_, shape) in body.shapes.iter().filter(|(_, shape)| shape.filter.meets(&self.filter)) {
            let corners = match shape.own.placed(&place) {
                Form::Sides { corners, .. } => corners,
                Form::Circle { middle, radius } => (0..32)
                    .map(|i| Place::new(V::default(), i as f64 * -std::f64::consts::PI / 16.0))
                    .map(|turned| middle + turned.direction(V { x: radius, y: 0.0 }))
                    .collect(),
            };
            let (area, middle, _) = super::shapes::area(&cut_out(&corners, self.corners[0], self.corners[1]));
            if area > 0.0 {
                parts.push((area, middle - body.at));
            }
        }
        for (area, arm) in parts {
            let against = self.speed - body.speed - arm.turned() * body.turning;
            let drag = self.linear_drag + self.quadratic_drag * against.length();
            let torque = -body.turning * drag * area * area / (2.0 * std::f64::consts::PI);
            body.push(arm, (against * (drag * area) - self.gravity * (self.density * area)) * time, torque * time, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERYTHING: Filter = Filter { masks: [1, 1], group: 0 };

    /// With things that fall by 0.3 and don't bounce
    fn world() -> World {
        let mut world = World::default();
        world.settings.timestep = 1.0 / 8.0;
        world.settings.baumgarte = 0.0;
        world.sleeping = Sleeping { enabled: true, time: 60.0, unseen_time: 0.0, speed: 0.01, turning: 0.001 };
        world
    }

    fn add(world: &mut World, fixed: bool, form: Form, density: f64, at: V) -> u32 {
        let mut body = Body::new(fixed, false);
        body.put(V::default(), at, 0.0);
        let shape = body.add_shape(form, density, 0);
        let shape = body.shapes.get_mut(shape).unwrap();
        shape.filter = EVERYTHING;
        shape.material = Material { restitution: 0.0, friction: 1.0, ..Default::default() };
        body.calculate_mass();
        body.gravity = V { x: 0.0, y: 0.3 };
        world.bodies.add(body)
    }

    fn at(x: f64, y: f64) -> V {
        V { x, y }
    }

    fn material(world: &mut World, body: u32) -> &mut Material {
        &mut world.bodies.get_mut(body).unwrap().shapes.get_mut(1).unwrap().material
    }

    fn frames(world: &mut World, count: usize) {
        for _ in 0..count * 8 {
            world.update_contacts();
            world.step();
        }
    }

    fn body(world: &World, id: u32) -> &Body {
        world.bodies.get(id).unwrap()
    }

    fn near(a: f64, b: f64, by: f64) -> bool {
        (a - b).abs() <= by
    }

    /// The ball of WannaFest22, which is light and has something heavy hanging in it. The game shows twice its speed,
    /// so a video tells how the original extension lets it bounce.
    #[test]
    fn ball() {
        let mut world = world();
        let floor = add(&mut world, true, Form::rectangle(800.0, 32.0), 1.0, at(400.0, 316.0));
        *material(&mut world, floor) = Material { restitution: 0.9, friction: 0.2, ..Default::default() };
        let ball = add(&mut world, false, Form::Circle { middle: V::default(), radius: 16.0 }, 0.01, at(100.0, 134.0));
        *material(&mut world, ball) = Material { restitution: 0.3, friction: 0.1, ..Default::default() };
        world.bodies.get_mut(ball).unwrap().gravity = V::default();
        let heavy = add(&mut world, false, Form::Circle { middle: V::default(), radius: 4.0 }, 2.0, at(100.0, 134.0));
        world.bodies.get_mut(heavy).unwrap().shapes.get_mut(1).unwrap().filter = Filter::default();
        world.add_joint(Joint::new(Kind::Hinge, [ball, heavy], [V::default(); 2])).unwrap();
        let mut hits = Vec::new();
        let mut shown = Vec::new();
        let mut ground = 0;
        for _ in 0..90 {
            let before = body(&world, ball).at;
            for _ in 0..8 {
                world.update_contacts();
                world.step();
                for (_, contact) in world.contacts.iter() {
                    // From the floor to the ball
                    assert_eq!((contact.bodies, contact.normal()), ([floor, ball], at(0.0, -1.0)));
                    hits.extend((contact.points[0].push > 100.0).then_some(contact.points[0].push));
                    ground = 5;
                }
            }
            // The game slows it down a little while it's near the ground
            world.bodies.get_mut(ball).unwrap().damping = if ground > 0 { 0.05 } else { 0.0 };
            ground -= 1;
            shown.push(((body(&world, ball).at - before).length() * 2.0) as i32);
        }
        assert_eq!(shown[28..78], [
            15, 16, 16, 17, 14, 8, 7, 7, 6, 6, 5, 5, 4, 3, 3, 2, 2, 1, 1, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 6, 6, 7,
            7, 8, 0, 3, 2, 2, 1, 1, 0, 0, 0, 1, 1, 2, 2, 3,
        ]);
        // The game starts when the ball hits the floor with more than 1000
        assert!(hits.len() >= 2 && hits[0] > 1100.0 && hits[0] < 1500.0 && hits[1] < hits[0] / 1.9, "{hits:?}");
        assert!(near(body(&world, ball).at.y, 284.1, 0.05) && near(body(&world, heavy).at.y, 284.1, 0.1));
        frames(&mut world, 100);
        assert!(body(&world, ball).sleeping && body(&world, heavy).sleeping);
    }

    #[test]
    fn stacks() {
        let mut world = world();
        let floor = add(&mut world, true, Form::rectangle(800.0, 32.0), 1.0, at(400.0, 316.0));
        let boxes: Vec<u32> = (0..5)
            .map(|i| add(&mut world, false, Form::rectangle(20.0, 20.0), 0.1, at(400.0, 289.0 - 21.0 * i as f64)))
            .collect();
        frames(&mut world, 120);
        for (i, &id) in boxes.iter().enumerate() {
            let body = body(&world, id);
            assert!(near(body.at.x, 400.0, 0.1) && near(body.at.y, 290.1 - 19.9 * i as f64, 0.1) && body.sleeping);
        }
        // Every box has two points with the one below
        assert!(world.contacts.iter().all(|(_, contact)| contact.points.iter().all(|point| point.active)));
        assert_eq!(world.contacts.count(), 5.0);
        // They wake up together
        world.bodies.get_mut(boxes[4]).unwrap().pushed(V::default(), at(0.0, -1.0), 0.0, true, true);
        frames(&mut world, 1);
        assert!(boxes.iter().all(|&id| !body(&world, id).sleeping));
        // And when what they stand on goes away, they fall
        frames(&mut world, 120);
        world.remove_body(floor);
        frames(&mut world, 10);
        assert!(boxes.iter().all(|&id| body(&world, id).speed.y > 2.0));
    }

    #[test]
    fn belts() {
        let mut world = world();
        let floor = add(&mut world, true, Form::rectangle(800.0, 32.0), 1.0, at(400.0, 316.0));
        material(&mut world, floor).around = 2.0;
        let thing = add(&mut world, false, Form::rectangle(20.0, 20.0), 0.1, at(400.0, 290.0));
        frames(&mut world, 40);
        // Counterclockwise around the floor is to the left on top of it
        assert!(near(body(&world, thing).speed.x, -2.0, 0.01) && body(&world, thing).at.x < 330.0);
        // A platform that moves takes along what stands on it
        material(&mut world, floor).around = 0.0;
        world.bodies.get_mut(floor).unwrap().set_speed(at(1.0, 0.0), 0.0);
        let from = body(&world, thing).at.x;
        frames(&mut world, 100);
        assert!(near(body(&world, thing).speed.x, 1.0, 0.01) && body(&world, thing).at.x > from + 80.0);
        assert!(near(body(&world, floor).at.x, 500.0, 1e-6));
        // Something that throws upwards
        material(&mut world, floor).outwards = 5.0;
        frames(&mut world, 1);
        assert!(body(&world, thing).speed.y < -4.0);
    }

    #[test]
    fn friction() {
        // On a slope of 1 to 2 things stay if the friction is above a half
        for (friction, stays) in [(0.6, true), (0.4, false)] {
            let mut world = world();
            let slope = Form::polygon(&[at(0.0, 0.0), at(200.0, 100.0), at(0.0, 100.0)]).unwrap();
            let slope = add(&mut world, true, slope, 1.0, V::default());
            material(&mut world, slope).friction = friction;
            let angle = -(0.5f64.atan());
            let thing = add(&mut world, false, Form::rectangle(20.0, 10.0), 0.1, V::default());
            let on_top = at(100.0, 50.0) + at(0.5, -1.0).lengthened(5.0);
            world.bodies.get_mut(thing).unwrap().put(V::default(), on_top, angle);
            material(&mut world, thing).friction = friction;
            frames(&mut world, 30);
            assert_eq!(body(&world, thing).at.x - on_top.x < 2.0, stays, "{:?}", body(&world, thing).at);
            assert!(near(body(&world, thing).angle, angle, 0.02));
        }
    }

    #[test]
    fn who_meets_whom() {
        let filter = |a, b, group| Filter { masks: [a, b], group };
        assert!(filter(1, 0, 0).meets(&filter(0, 1, 0)) && filter(0, 1, 0).meets(&filter(1, 0, 0)));
        assert!(!filter(1, 0, 0).meets(&filter(1, 0, 0)) && !filter(1, 1, 3).meets(&filter(1, 1, 3)));
        assert!(filter(1, 1, 3).meets(&filter(1, 1, 4)) && !filter(1, 1, 0).meets(&filter(2, 2, 0)));

        let mut world = world();
        let floor = add(&mut world, true, Form::rectangle(100.0, 32.0), 1.0, at(50.0, 116.0));
        world.bodies.get_mut(floor).unwrap().shapes.get_mut(1).unwrap().filter = filter(1, 0, 0);
        let test = |world: &mut World, y, filter| {
            world.test(None, &Form::Circle { middle: at(50.0, y), radius: 10.0 }, 0.0, &filter)
        };
        assert_eq!(test(&mut world, 91.0, EVERYTHING), 1.0);
        assert_eq!(world.hits, [[floor, 1]]);
        assert_eq!(test(&mut world, 89.0, EVERYTHING), 0.0);
        assert_eq!(test(&mut world, 91.0, filter(1, 0, 0)), 0.0);
        assert_eq!(world.ray(None, at(50.0, 0.0), at(0.0, 2.0), &EVERYTHING), 100.0);
        assert_eq!(world.ray(Some(floor), at(50.0, 0.0), at(0.0, -2.0), &EVERYTHING), -1.0);
        assert_eq!(world.ray(Some(floor + 1), at(50.0, 0.0), at(0.0, 2.0), &EVERYTHING), -1.0);
    }

    #[test]
    fn ropes() {
        let mut world = world();
        let hook = add(&mut world, true, Form::rectangle(2.0, 2.0), 1.0, at(100.0, 100.0));
        let mut last = hook;
        let parts: Vec<u32> = (1..=5)
            .map(|i| {
                let ball = Form::Circle { middle: V::default(), radius: 4.0 };
                let part = add(&mut world, false, ball, 0.02, at(100.0 + 16.0 * i as f64, 100.0));
                world.bodies.get_mut(part).unwrap().shapes.get_mut(1).unwrap().filter = Filter::default();
                let mut joint = Joint::new(Kind::Distance, [last, part], [V::default(); 2]);
                joint.set_limit(1, Limit { max_force: 1e7, value: 16.0, ..Default::default() });
                world.add_joint(joint).unwrap();
                last = part;
                part
            })
            .collect();
        let mut lowest = 0.0f64;
        for _ in 0..200 {
            frames(&mut world, 1);
            let mut from = body(&world, hook).at;
            for &part in &parts {
                let to = body(&world, part).at;
                assert!((to - from).length() < 16.5, "{}", (to - from).length());
                from = to;
            }
            lowest = lowest.max(from.y);
        }
        assert!(lowest > 175.0);
        // What it hangs on can go
        world.remove_body(hook);
        assert_eq!(world.joints[Kind::Distance as usize].count(), 4.0);
    }

    #[test]
    fn hinges_and_motors() {
        let mut world = world();
        let post = add(&mut world, true, Form::rectangle(2.0, 2.0), 1.0, at(100.0, 100.0));
        let wheel = add(&mut world, false, Form::rectangle(40.0, 4.0), 0.1, at(120.0, 100.0));
        world.bodies.get_mut(wheel).unwrap().shapes.get_mut(1).unwrap().filter = Filter::default();
        let mut joint = Joint::new(Kind::Hinge, [wheel, post], [at(-20.0, 0.0), V::default()]);
        joint.motor_force = 1e6;
        joint.motor_speed = 0.1;
        let joint = world.add_joint(joint).unwrap();
        frames(&mut world, 10);
        let turned = body(&world, wheel);
        assert!(near(turned.turning, 0.1, 1e-6) && near(turned.angle, 1.0, 1e-3));
        let held = turned.place().point(at(-20.0, 0.0));
        assert!((held - at(100.0, 100.0)).length() < 0.01);
        let value = |world: &World| world.joint_value(world.joints[Kind::Hinge as usize].get(joint).unwrap()).unwrap();
        assert!(near(value(&world), 1.0, 1e-3));
        // It doesn't turn further than its highest value
        let limit = Limit { max_force: 1e7, value: 1.5, ..Default::default() };
        world.change_joint(Kind::Hinge as usize, joint, |joint| joint.set_limit(1, limit)).unwrap();
        frames(&mut world, 20);
        assert!(near(value(&world), 1.5, 0.02), "{}", value(&world));
        // Without a motor it hangs down
        world.change_joint(Kind::Hinge as usize, joint, |joint| joint.motor_force = 0.0).unwrap();
        world.bodies.get_mut(wheel).unwrap().turn_damping = 0.05;
        frames(&mut world, 600);
        assert!(body(&world, wheel).at.y > 119.0);
    }

    #[test]
    fn rails_and_springs() {
        for kind in [Kind::Rail, Kind::Slider] {
            let mut world = world();
            let post = add(&mut world, true, Form::rectangle(2.0, 2.0), 1.0, at(100.0, 100.0));
            let lift = add(&mut world, false, Form::rectangle(40.0, 4.0), 0.1, at(100.0, 120.0));
            for id in [post, lift] {
                world.bodies.get_mut(id).unwrap().shapes.get_mut(1).unwrap().filter = Filter::default();
            }
            // Not held at its middle: a slider keeps it from turning
            let mut joint = Joint::new(kind, [lift, post], [at(10.0, 0.0), at(10.0, 0.0)]);
            joint.rail_end = at(10.0, 200.0);
            joint.springs[1] = Spring { strength: 0.48, value: 20.0, damping: 2.0 };
            let joint = world.add_joint(joint).unwrap();
            world.bodies.get_mut(lift).unwrap().turn_damping = 0.05;
            frames(&mut world, 400);
            // Its mass is 16, so it pulls with 4.8, which needs 10 more
            let held = world.joints[kind as usize].get(joint).unwrap();
            assert!(near(world.joint_value(held).unwrap(), 30.0, 0.2), "{:?}", world.joint_value(held));
            let place = body(&world, lift).place().point(at(10.0, 0.0));
            assert!(near(place.x, 110.0, 0.01) && near(place.y, 130.0, 0.2));
            assert_eq!(near(body(&world, lift).angle, 0.0, 0.01), kind == Kind::Slider);
        }
    }

    #[test]
    fn floating() {
        let mut world = world();
        let water = world.waters.add(Water::default());
        let water = world.waters.get_mut(water).unwrap();
        (water.corners, water.density) = ([at(0.0, 100.0), at(200.0, 300.0)], 0.2);
        (water.gravity, water.linear_drag) = (at(0.0, 0.3), 0.01);
        let thing = add(&mut world, false, Form::rectangle(20.0, 20.0), 0.1, at(100.0, 95.0));
        frames(&mut world, 300);
        // Half as heavy as the water, so half of it is in there
        assert!(near(body(&world, thing).at.y, 100.0, 0.1), "{:?}", body(&world, thing).at);
    }

    #[test]
    fn sleeping_out_of_view() {
        let mut world = world();
        world.sleeping = Sleeping { enabled: true, time: 0.0, unseen_time: 10.0, speed: 0.0, turning: 0.0 };
        let view = world.views.add(View { corners: [at(0.0, 0.0), at(100.0, 100.0)], vars: Vars::default() });
        let thing = add(&mut world, false, Form::rectangle(20.0, 20.0), 0.1, at(50.0, 50.0));
        world.bodies.get_mut(thing).unwrap().gravity = V::default();
        world.bodies.get_mut(thing).unwrap().speed = at(1.0, 0.0);
        frames(&mut world, 60);
        assert!(!body(&world, thing).sleeping && body(&world, thing).at.x > 109.0);
        frames(&mut world, 15);
        assert!(body(&world, thing).sleeping);
        world.views.get_mut(view).unwrap().corners[1].x = 300.0;
        frames(&mut world, 1);
        assert!(!body(&world, thing).sleeping);
    }

    #[test]
    fn centres() {
        let mut body = Body::new(false, false);
        body.put(V::default(), at(100.0, 100.0), 0.0);
        body.add_shape(Form::rectangle(10.0, 10.0).placed(&Place::new(at(20.0, 0.0), 0.0)), 1.0, 0);
        assert!(body.calculate_mass());
        assert!(near(body.mass, 100.0, 1e-9) && near(body.inertia, 100.0 * 200.0 / 12.0, 1e-6));
        // It has turned around another place, but its origin is still where it was
        assert_eq!((body.at, body.origin()), (at(120.0, 100.0), at(100.0, 100.0)));
        body.put(V::default(), at(100.0, 100.0), std::f64::consts::FRAC_PI_2);
        assert!((body.at - at(100.0, 80.0)).length() < 1e-9);
        body.set_speed(V::default(), 0.1);
        let edge = body.speed_at(V::default());
        assert!(near(edge.x, 2.0, 1e-9) && near(edge.y, 0.0, 1e-9));
        assert!(!Body::new(false, false).calculate_mass());
    }
}
