use crate::{
    asset::{Object, Sprite},
    gml::{InstanceVariable, Value},
    math::Real,
    numbermap::{NumberMap, NumberSet},
    types::ID,
    util,
};
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

// Default in GameMaker 8
const BBOX_DEFAULT: i32 = -100000;

// Rust can't represent this many decimal places yet I think. It's a TBYTE (10 bytes - 80-bit x87)
// definition in GM, except one that's used for `pi` constant, which is f64 and has an accurate 1:1
// representation (see `mappings.rs`).
const PI: f64 = 3.1415926535897932380;

/// IWannaOpen: set while a GameMaker: Studio game runs. Its runner keeps an instance's position, motion, image values
/// and depth as 32-bit floats, and works its motion out in them (gmsref/reference.txt). It also cuts the fraction off a
/// number a function needs whole, where GM8 rounds it (see `Value::int_arg`).
pub static GMS_FLOATS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[inline(always)]
pub fn gms_floats() -> bool {
    GMS_FLOATS.load(std::sync::atomic::Ordering::Relaxed)
}

/// IWannaOpen: a value as an instance keeps it: as it is in GM8, and rounded to a 32-bit float in GameMaker: Studio
#[inline(always)]
pub fn stored(value: Real) -> Real {
    if gms_floats() {
        Real::from(value.into_inner() as f32 as f64)
    } else {
        value
    }
}

/// IWannaOpen: one of an instance's built-in values (see `stored`)
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RealCell(Cell<Real>);

impl RealCell {
    pub fn new(value: Real) -> Self {
        Self(Cell::new(stored(value)))
    }

    #[inline(always)]
    pub fn get(&self) -> Real {
        self.0.get()
    }

    #[inline(always)]
    pub fn set(&self, value: Real) {
        self.0.set(stored(value))
    }
}

/// IWannaOpen: GameMaker: Studio's angle in radians, as a 32-bit float
pub fn gms_radians(degrees: Real) -> f32 {
    (degrees.into_inner() * std::f32::consts::PI as f64 / 180.0) as f32
}

/// IWannaOpen: the 32-bit cosine and sine of a 32-bit angle, worked out in 64 bits so that every platform gets the same
pub fn cos32(r: f32) -> f32 {
    (r as f64).cos() as f32
}

pub fn sin32(r: f32) -> f32 {
    (r as f64).sin() as f32
}

/// IWannaOpen: GameMaker: Studio's direction from 0 to 360: made a 32-bit float, then 360 taken off or added until it
/// is (it gives +0 for both 360 and -360)
pub fn gms_direction(direction: Real) -> Real {
    let mut d = direction.into_inner() as f32;
    if d.is_finite() && d.abs() < 16777216.0 {
        while d >= 360.0 {
            d -= 360.0;
        }
        while d < 0.0 {
            d += 360.0;
        }
    } else if d.is_finite() {
        d = d.rem_euclid(360.0);
    }
    Real::from(d as f64)
}

/// IWannaOpen: GameMaker: Studio's lengthdir: 32-bit, and a result within 0.0001 of a whole number is taken as that
/// number, keeping its sign (so a tiny negative one is -0)
/// Unlike instances' directions, its angle comes from 64-bit pi before it's made 32-bit.
pub fn gms_lengthdir(length: Real, direction: Real, cos: bool) -> Real {
    let r = direction.into_inner().to_radians() as f32;
    let length = length.into_inner();
    let v = if cos { (length * cos32(r) as f64) as f32 } else { -((length * sin32(r) as f64) as f32) };
    Real::from(if (v - v.round()).abs() < 0.0001 { v.round() } else { v } as f64)
}

/// IWannaOpen: GameMaker: Studio's speeds from a direction: like lengthdir, but a result near 0 is +0
fn gms_snap(v: f32) -> f32 {
    let whole = (v as f64 + 0.5).floor() as f32;
    if (v - whole).abs() < 0.0001 { whole } else { v }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum InstanceState {
    Active,
    Inactive,
    Deleted,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Instance {
    pub state: Cell<InstanceState>,
    pub id: Cell<ID>,
    pub object_index: Cell<ID>,
    pub solid: Cell<bool>,
    pub visible: Cell<bool>,
    pub persistent: Cell<bool>,
    pub depth: RealCell,
    pub sprite_index: Cell<i32>,
    pub image_alpha: RealCell,
    pub image_blend: Cell<i32>,
    pub image_index: RealCell,
    pub image_speed: RealCell,
    pub image_xscale: RealCell,
    pub image_yscale: RealCell,
    pub image_angle: RealCell,
    pub mask_index: Cell<i32>,
    pub direction: RealCell,
    pub friction: RealCell,
    pub gravity: RealCell,
    pub gravity_direction: RealCell,
    pub hspeed: RealCell,
    pub vspeed: RealCell,
    pub speed: RealCell,
    pub x: RealCell,
    pub y: RealCell,
    pub xprevious: RealCell,
    pub yprevious: RealCell,
    pub xstart: RealCell,
    pub ystart: RealCell,
    pub path_index: Cell<i32>,
    pub path_position: RealCell, // Normalized from 0 to 1
    pub path_positionprevious: RealCell,
    pub path_speed: RealCell,
    pub path_scale: RealCell,
    pub path_orientation: RealCell,
    pub path_endaction: Cell<i32>, // https://docs.yoyogames.com/source/dadiospice/002_reference/paths/path_start.html
    pub path_xstart: RealCell,
    pub path_ystart: RealCell,
    pub timeline_index: Cell<i32>,
    pub timeline_running: Cell<bool>,
    pub timeline_speed: RealCell,
    pub timeline_position: RealCell,
    pub timeline_loop: Cell<bool>,

    pub bbox_top: Cell<i32>,
    pub bbox_left: Cell<i32>,
    pub bbox_right: Cell<i32>,
    pub bbox_bottom: Cell<i32>,
    pub bbox_is_stale: Cell<bool>,

    pub fields: RefCell<NumberMap<usize, Field>>,
    /// IWannaOpen: the variables of a GameMaker: Studio game (see gms/vm.rs). Not saved in savestates.
    #[serde(skip)]
    pub gms_vars: RefCell<NumberMap<u32, crate::gms::vm::Var>>,
    /// IWannaOpen: when this instance joined its object's list in a GameMaker: Studio game (see instancelist.rs)
    #[serde(skip)]
    pub gms_serial: Cell<u64>,
    /// IWannaOpen: the depth this instance was put into the drawing order with in a GameMaker: Studio game. A change of
    /// `depth` only counts there later (see instancelist.rs)
    #[serde(skip)]
    pub gms_placed_depth: Cell<Real>,
    /// IWannaOpen: whether this instance was outside the room when last looked at, in a GameMaker: Studio game, whose
    /// outside room event only runs as it goes out (see game/events.rs)
    #[serde(skip)]
    pub gms_outside: Cell<bool>,
    pub alarms: RefCell<NumberMap<u32, i32>>,

    pub parents: Rc<RefCell<NumberSet<i32>>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Field {
    Single(Value),
    Array(NumberMap<u32, Value>),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct DummyFieldHolder {
    pub fields: NumberMap<usize, Field>,
    pub vars: NumberMap<InstanceVariable, Field>,
}

impl Instance {
    pub fn new(id: ID, x: Real, y: Real, object_index: i32, object: &Object) -> Self {
        Self::new_ext(
            id,
            x,
            y,
            object_index,
            Some(object),
            Real::from(1),
            Real::from(1),
            0xFFFFFF,
            Real::from(1),
            Real::from(0),
        )
    }

    pub fn new_dummy(object: Option<&Object>) -> Self {
        Self::new_ext(
            0,
            Real::from(0),
            Real::from(0),
            0,
            object,
            Real::from(1),
            Real::from(1),
            0xFFFFFF,
            Real::from(1),
            Real::from(0),
        )
    }

    pub fn new_ext(
        id: ID,
        x: Real,
        y: Real,
        object_index: i32,
        object: Option<&Object>,
        xscale: Real,
        yscale: Real,
        blend: i32,
        alpha: Real,
        angle: Real,
    ) -> Self {
        Self {
            id: Cell::new(id),
            x: RealCell::new(x),
            y: RealCell::new(y),
            object_index: Cell::new(object_index),
            solid: Cell::new(object.map(|x| x.solid).unwrap_or(false)),
            visible: Cell::new(object.map(|x| x.visible).unwrap_or(false)),
            persistent: Cell::new(object.map(|x| x.persistent).unwrap_or(false)),
            depth: RealCell::new(object.map(|x| x.depth.into()).unwrap_or(Real::from(0.0))),
            sprite_index: Cell::new(object.map(|x| x.sprite_index).unwrap_or(0)),
            image_blend: Cell::new(blend),
            image_alpha: RealCell::new(alpha),
            image_angle: RealCell::new(angle),
            mask_index: Cell::new(object.map(|x| x.mask_index).unwrap_or(0)),
            parents: object.map(|x| x.parents.clone()).unwrap_or_default(),
            xprevious: RealCell::new(x),
            yprevious: RealCell::new(y),
            xstart: RealCell::new(x),
            ystart: RealCell::new(y),
            state: Cell::new(InstanceState::Active),
            image_index: RealCell::new(Real::from(0.0)),
            image_speed: RealCell::new(Real::from(1.0)),
            image_xscale: RealCell::new(xscale),
            image_yscale: RealCell::new(yscale),
            direction: RealCell::new(Real::from(0.0)),
            gravity: RealCell::new(Real::from(0.0)),
            gravity_direction: RealCell::new(Real::from(270.0)),
            hspeed: RealCell::new(Real::from(0.0)),
            vspeed: RealCell::new(Real::from(0.0)),
            speed: RealCell::new(Real::from(0.0)),
            friction: RealCell::new(Real::from(0.0)),
            path_index: Cell::new(-1),
            path_position: RealCell::new(Real::from(0.0)),
            path_positionprevious: RealCell::new(Real::from(0.0)),
            path_speed: RealCell::new(Real::from(0.0)),
            path_scale: RealCell::new(Real::from(1.0)),
            path_orientation: RealCell::new(Real::from(0.0)),
            path_endaction: Cell::new(0),
            path_xstart: RealCell::new(Real::from(0.0)),
            path_ystart: RealCell::new(Real::from(0.0)),
            timeline_index: Cell::new(-1),
            timeline_running: Cell::new(false),
            timeline_speed: RealCell::new(Real::from(1.0)),
            timeline_position: RealCell::new(Real::from(0.0)),
            timeline_loop: Cell::new(false),
            bbox_top: Cell::new(BBOX_DEFAULT),
            bbox_left: Cell::new(BBOX_DEFAULT),
            bbox_right: Cell::new(BBOX_DEFAULT),
            bbox_bottom: Cell::new(BBOX_DEFAULT),
            bbox_is_stale: Cell::new(true),
            fields: Default::default(),
            gms_vars: Default::default(),
            gms_serial: Cell::new(0),
            gms_placed_depth: Cell::new(Real::default()),
            gms_outside: Cell::new(false),
            alarms: Default::default(),
        }
    }

    // Sets direction, also updating hspeed and vspeed
    pub fn set_direction(&self, direction: Real) {
        self.direction.set(if gms_floats() { gms_direction(direction) } else { direction.rem_euclid(Real::from(360.0)) });
        self.update_hvspeed()
    }

    // Sets speed, also updating hspeed and vspeed
    pub fn set_speed(&self, speed: Real) {
        self.speed.set(speed);
        self.update_hvspeed()
    }

    // Sets speed and direction, also updating hspeed and vspeed
    pub fn set_speed_direction(&self, speed: Real, direction: Real) {
        self.speed.set(speed);
        self.direction.set(if gms_floats() { gms_direction(direction) } else { direction.rem_euclid(Real::from(360.0)) });
        self.update_hvspeed();
    }

    // Sets hspeed, also updating direction and speed
    pub fn set_hspeed(&self, hspeed: Real) {
        let hspeed = stored(hspeed);
        if self.hspeed.get() != hspeed {
            self.hspeed.set(hspeed);
            self.update_speed_direction()
        }
    }

    // Sets vspeed, also updating direction and speed
    pub fn set_vspeed(&self, vspeed: Real) {
        let vspeed = stored(vspeed);
        if self.vspeed.get() != vspeed {
            self.vspeed.set(vspeed);
            self.update_speed_direction()
        }
    }

    // Sets hspeed and vspeed, also updating direction and speed
    pub fn set_hvspeed(&self, hspeed: Real, vspeed: Real) {
        let (hspeed, vspeed) = (stored(hspeed), stored(vspeed));
        if self.hspeed.get() != hspeed || self.vspeed.get() != vspeed {
            self.hspeed.set(hspeed);
            self.vspeed.set(vspeed);
            self.update_speed_direction();
        }
    }

    // Sets hspeed and vspeed based on direction and speed
    fn update_hvspeed(&self) {
        if gms_floats() {
            // IWannaOpen: GameMaker: Studio works these out in 32-bit floats, taking ones within 0.0001 of a whole
            // number as that number (and ones near 0 as +0)
            let r = gms_radians(self.direction.get());
            let speed = self.speed.get().into_inner() as f32;
            self.hspeed.set(Real::from(gms_snap(cos32(r) * speed) as f64));
            self.vspeed.set(Real::from(gms_snap(-(sin32(r) * speed)) as f64));
            return
        }
        let round_threshold = Real::from(0.0001); // The fudge-factor used by GM8
        let hspeed = self.direction.get().to_radians().cos() * self.speed.get();
        let vspeed = -self.direction.get().to_radians().sin() * self.speed.get();
        let rounded_hspeed = Real::from(hspeed.round());
        let rounded_vspeed = Real::from(vspeed.round());

        if (rounded_hspeed - hspeed).abs() < round_threshold {
            self.hspeed.set(rounded_hspeed);
        } else {
            self.hspeed.set(hspeed);
        }

        if (rounded_vspeed - vspeed).abs() < round_threshold {
            self.vspeed.set(rounded_vspeed);
        } else {
            self.vspeed.set(vspeed);
        }
    }

    // Sets direction and speed based on hspeed and vspeed
    fn update_speed_direction(&self) {
        if gms_floats() {
            // IWannaOpen: as GameMaker: Studio works them out, with no rounding to whole degrees
            let (h, v) = (self.hspeed.get().into_inner(), self.vspeed.get().into_inner());
            let speed = ((h * h + v * v) as f32).sqrt();
            let mut direction = (0.0 - v).atan2(h) as f32 as f64 * 180.0 / std::f32::consts::PI as f64;
            if direction < 0.0 {
                direction += 360.0;
            }
            self.direction.set(Real::from(direction));
            self.speed.set(Real::from(speed as f64));
            return
        }
        let direction = (-self.vspeed.get()).arctan2(self.hspeed.get()).to_degrees().rem_euclid(Real::from(360.0));
        self.direction.set(if (direction - direction.round()).abs() < 0.0001.into() { direction.round() } else { direction });
        self.speed.set((self.hspeed.get() * self.hspeed.get() + self.vspeed.get() * self.vspeed.get()).sqrt());
    }

    /// IWannaOpen: GameMaker: Studio's bounding box: left, right, top, bottom. Fitted to all 587 boxes and 432 edge
    /// collisions the real runner gave in gmsref/reference.txt. The mask's edges are placed from the 32-bit position
    /// and scale, rounded to whole pixels halves to even; a rotated mask's corners are turned by the 32-bit cosine and
    /// sine of the angle, and the box rounded the same way.
    fn gms_bbox(&self, sprite: &Sprite) -> [i32; 4] {
        fn round(v: f64) -> i64 {
            if (v - v.trunc()).abs() == 0.5 { 2 * (v / 2.0).round() as i64 } else { v.round() as i64 }
        }
        fn clamp(v: i64) -> i32 {
            v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
        }
        let (x, y) = (self.x.get().into_inner(), self.y.get().into_inner());
        let (xs, ys) = (self.image_xscale.get().into_inner(), self.image_yscale.get().into_inner());
        let (l, r) = (f64::from(sprite.bbox_left), f64::from(sprite.bbox_right));
        let (t, b) = (f64::from(sprite.bbox_top), f64::from(sprite.bbox_bottom));
        let (xo, yo) = (f64::from(sprite.origin_x), f64::from(sprite.origin_y));
        let angle = self.image_angle.get();
        if angle == Real::from(0.0) {
            let x0 = round(x + (l - xo) * xs);
            let x1 = round(x0 as f64 + (r + 1.0 - l) * xs);
            let y0 = round(y + (t - yo) * ys);
            let y1 = round(y0 as f64 + (b + 1.0 - t) * ys);
            return [clamp(x0.min(x1)), clamp(x0.max(x1) - 1), clamp(y0.min(y1)), clamp(y0.max(y1) - 1)]
        }
        let rad = gms_radians(angle);
        let (cos, sin) = (cos32(rad) as f64, sin32(rad) as f64);
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for dx in [(l - xo) * xs, (r + 1.0 - xo) * xs] {
            for dy in [(t - yo) * ys, (b + 1.0 - yo) * ys] {
                let px = x + (dx * cos + dy * sin);
                let py = y + (dy * cos - dx * sin);
                min_x = min_x.min(px);
                max_x = max_x.max(px);
                min_y = min_y.min(py);
                max_y = max_y.max(py);
            }
        }
        [clamp(round(min_x)), clamp(round(max_x) - 1), clamp(round(min_y)), clamp(round(max_y) - 1)]
    }

    // Updates the bbox variables if they're stale, otherwise does nothing
    pub fn update_bbox(&self, sprite: Option<&Sprite>) {
        // Do nothing if bbox isn't stale
        if self.bbox_is_stale.get() {
            // Also do nothing if the given Sprite is None
            if let (Some(sprite), true) = (sprite, gms_floats()) {
                let [left, right, top, bottom] = self.gms_bbox(sprite);
                self.bbox_left.set(left);
                self.bbox_right.set(right);
                self.bbox_top.set(top);
                self.bbox_bottom.set(bottom);
            } else if let Some(sprite) = sprite {
                // Get coordinates of top-left and bottom-right corners of the collider at self's x and y,
                // taking image scale (but not angle) into account
                let x = self.x.get();
                let y = self.y.get();
                let xscale = self.image_xscale.get();
                let yscale = self.image_yscale.get();
                let mut top_left_x =
                    (x - (Real::from(sprite.origin_x) * xscale)) + (Real::from(sprite.bbox_left) * xscale);
                let mut top_left_y =
                    (y - (Real::from(sprite.origin_y) * yscale)) + (Real::from(sprite.bbox_top) * yscale);
                let mut bottom_right_x =
                    top_left_x + (Real::from(sprite.bbox_right + 1 - sprite.bbox_left) * xscale) - Real::from(1.0);
                let mut bottom_right_y =
                    top_left_y + (Real::from(sprite.bbox_bottom + 1 - sprite.bbox_top) * yscale) - Real::from(1.0);

                // Make sure left/right and top/bottom are the right way around
                if xscale <= Real::from(0.0) {
                    std::mem::swap(&mut top_left_x, &mut bottom_right_x);
                }
                if yscale <= Real::from(0.0) {
                    std::mem::swap(&mut top_left_y, &mut bottom_right_y);
                }

                // Copy values for the other two corners (top-right, bottom-left)...
                let mut top_right_x = bottom_right_x;
                let mut top_right_y = top_left_y;
                let mut bottom_left_x = top_left_x;
                let mut bottom_left_y = bottom_right_y;

                // Rotate these points
                let angle = -self.image_angle.get().to_radians();
                let sin = angle.sin().into_inner();
                let cos = angle.cos().into_inner();
                util::rotate_around(top_left_x.as_mut_ref(), top_left_y.as_mut_ref(), x.into(), y.into(), sin, cos);
                util::rotate_around(top_right_x.as_mut_ref(), top_right_y.as_mut_ref(), x.into(), y.into(), sin, cos);
                util::rotate_around(
                    bottom_left_x.as_mut_ref(),
                    bottom_left_y.as_mut_ref(),
                    x.into(),
                    y.into(),
                    sin,
                    cos,
                );
                util::rotate_around(
                    bottom_right_x.as_mut_ref(),
                    bottom_right_y.as_mut_ref(),
                    x.into(),
                    y.into(),
                    sin,
                    cos,
                );

                // Set left to whichever x is lowest, right to whichever x is highest,
                // top to whichever y is lowest, and bottom to whichever y is highest.
                self.bbox_left.set(top_left_x.min(top_right_x.min(bottom_left_x.min(bottom_right_x))).round().to_i32());
                self.bbox_right
                    .set(top_left_x.max(top_right_x.max(bottom_left_x.max(bottom_right_x))).round().to_i32());
                self.bbox_top.set(top_left_y.min(top_right_y.min(bottom_left_y.min(bottom_right_y))).round().to_i32());
                self.bbox_bottom
                    .set(top_left_y.max(top_right_y.max(bottom_left_y.max(bottom_right_y))).round().to_i32());
            } else if gms_floats() {
                // IWannaOpen: in GameMaker: Studio, an instance without a mask has a box of one point, where it is,
                // rounded as the edges of boxes are (gmsref/reference.txt)
                fn round(v: f64) -> i32 {
                    let r = if (v - v.trunc()).abs() == 0.5 { 2.0 * (v / 2.0).round() } else { v.round() };
                    r.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
                }
                let (x, y) = (round(self.x.get().into_inner()), round(self.y.get().into_inner()));
                self.bbox_left.set(x);
                self.bbox_right.set(x);
                self.bbox_top.set(y);
                self.bbox_bottom.set(y);
            } else {
                // No valid collider provided - set default values and return
                self.bbox_top.set(BBOX_DEFAULT);
                self.bbox_left.set(BBOX_DEFAULT);
                self.bbox_right.set(BBOX_DEFAULT);
                self.bbox_bottom.set(BBOX_DEFAULT);
            }

            // Indicate bbox is no longer stale
            self.bbox_is_stale.set(false);
        }
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.state.get() == InstanceState::Active
    }

    pub fn set_sprite_index(&self, sprite_idx: i32, frame_count: usize) {
        if sprite_idx != self.sprite_index.get() {
            self.sprite_index.set(sprite_idx);
            self.bbox_is_stale.set(true);
        }

        if frame_count as f64 <= self.image_index.get().floor().into() {
            self.image_index.set(0.0.into());
        }
    }
}

impl Field {
    pub fn new(index: u32, value: Value) -> Self {
        match index {
            0 => Self::Single(value),
            i => {
                let mut array = NumberMap::default();
                array.insert(i, value);
                Self::Array(array)
            },
        }
    }

    pub fn get(&self, index: u32) -> Option<Value> {
        match (self, index) {
            (Self::Single(v), 0) => Some(v.clone()),
            (Self::Array(m), i) => match m.get(&i) {
                Some(v) => Some(v.clone()),
                None => {
                    if m.iter().any(|(k, _)| *k > i && *k < (((i / 32000) + 1) * 32000)) {
                        Some(Value::Real(Real::from(0.0)))
                    } else {
                        None
                    }
                },
            },
            _ => None,
        }
    }

    pub fn set(&mut self, index: u32, value: Value) {
        match self {
            Self::Single(v) => match index {
                0 => {
                    *v = value;
                },
                i => {
                    let mut array = NumberMap::with_capacity_and_hasher(2, Default::default());
                    array.insert(0, v.clone());
                    array.insert(i, value);
                    *self = Self::Array(array);
                },
            },
            Self::Array(m) => {
                m.insert(index, value);
            },
        }
    }
}

impl DummyFieldHolder {
    pub fn new() -> Self {
        Self::default()
    }
}
