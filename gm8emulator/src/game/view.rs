use crate::{math::Real, util};
use serde::{Deserialize, Serialize};

/// An instance of a view in a room
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct View {
    /// Whether to draw this view
    pub visible: bool,

    /// Region of the room this view is looking at - x coordinate
    pub source_x: i32,

    /// Region of the room this view is looking at - y coordinate
    pub source_y: i32,

    /// Region of the room this view is looking at - width
    pub source_w: i32,

    /// Region of the room this view is looking at - height
    pub source_h: i32,

    /// Port on screen to draw this view to - x coordinate
    pub port_x: i32,

    /// Port on screen to draw this view to - y coordinate
    pub port_y: i32,

    /// Port on screen to draw this view to - width
    pub port_w: u32,

    /// Port on screen to draw this view to - height
    pub port_h: u32,

    /// Angle to which this view is rotated on the screen
    pub angle: Real,

    /// Target object ID this view should follow
    pub follow_target: i32,

    /// Horizontal border within which to follow an instance
    pub follow_hborder: i32,

    /// Vertical border within which to follow an instance
    pub follow_vborder: i32,

    /// Horizontal speed with which to follow an instance
    pub follow_hspeed: i32,

    /// Vertical speed with which to follow an instance
    pub follow_vspeed: i32,

    /// IWannaOpen: what to add to the region's x, y, width and height above. GameMaker: Studio keeps their fractions
    /// (gmsref's view8), but GameMaker 8 rounds them, so there these stay 0.
    pub source_fraction: [f64; 4],
}

impl View {
    /// IWannaOpen: the region of the room this view is looking at (x, y, width, height), with its fractions
    pub fn source(&self) -> [f64; 4] {
        let whole = [self.source_x, self.source_y, self.source_w, self.source_h];
        std::array::from_fn(|i| f64::from(whole[i]) + self.source_fraction[i])
    }

    /// IWannaOpen: sets the x (0), y (1), width (2) or height (3) of the region with its fraction
    pub fn set_source(&mut self, index: usize, value: f64) {
        let whole = value.floor();
        *[&mut self.source_x, &mut self.source_y, &mut self.source_w, &mut self.source_h][index] = whole as i32;
        self.source_fraction[index] = if value.is_finite() { value - whole } else { 0.0 };
    }

    /// IWannaOpen: moves the view after the instance at (x, y) as GameMaker: Studio does. It goes by whole pixels,
    /// leaving out the fraction of the instance's place, and never faster than the view's speeds: with a speed of 0 it
    /// stays, even if the borders meet in the middle. (gmsref/reference.txt, group view9. How a view at a fraction of a
    /// pixel or outside of the room follows hasn't been checked.)
    pub fn gms_follow(&mut self, x: Real, y: Real, room_width: i32, room_height: i32) {
        fn follow(place: Real, view: i32, size: i32, border: i32, speed: i32, room: i32) -> i32 {
            let place = place.into_inner().floor() as i32;
            let target = if border >= size / 2 {
                place - size / 2
            } else if place - border < view {
                place - border
            } else if place + border > view + size {
                place + border - size
            } else {
                view
            };
            let target = target.max(0).min(room - size);
            if speed < 0 { target } else { view + (target - view).clamp(-speed, speed) }
        }
        let new_x = follow(x, self.source_x, self.source_w, self.follow_hborder, self.follow_hspeed, room_width);
        let new_y = follow(y, self.source_y, self.source_h, self.follow_vborder, self.follow_vspeed, room_height);
        if new_x != self.source_x {
            self.set_source(0, new_x.into());
        }
        if new_y != self.source_y {
            self.set_source(1, new_y.into());
        }
    }

    /// Returns bool indicating whether the given point is inside this view's port on screen
    pub fn contains_point(&self, x: i32, y: i32) -> bool {
        x >= self.port_x
            && y >= self.port_y
            && x < (self.port_x + self.port_w as i32)
            && y < (self.port_y + self.port_h as i32)
    }

    /// Transforms a point on screen to a point relative to this view in room-space
    pub fn transform_point(&self, x: i32, y: i32) -> (i32, i32) {
        let [src_x, src_y, src_w, src_h] = self.source();
        let mut x = src_x + (src_w * f64::from(x - self.port_x) / f64::from(self.port_w));
        let mut y = src_y + (src_h * f64::from(y - self.port_y) / f64::from(self.port_h));
        let angle = self.angle.to_radians();
        util::rotate_around(
            &mut x,
            &mut y,
            src_x + (src_w / 2.0),
            src_y + (src_h / 2.0),
            angle.sin().into(),
            angle.cos().into(),
        );
        (Real::from(x).round().to_i32(), Real::from(y).round().to_i32())
    }

    /// IWannaOpen: the other way round: where a point in the room is on screen
    pub fn point_on_screen(&self, x: i32, y: i32) -> (i32, i32) {
        let [src_x, src_y, src_w, src_h] = self.source();
        let (mut x, mut y) = (f64::from(x), f64::from(y));
        let angle = (-self.angle).to_radians();
        util::rotate_around(
            &mut x,
            &mut y,
            src_x + (src_w / 2.0),
            src_y + (src_h / 2.0),
            angle.sin().into(),
            angle.cos().into(),
        );
        let x = f64::from(self.port_x) + (x - src_x) * f64::from(self.port_w) / src_w;
        let y = f64::from(self.port_y) + (y - src_y) * f64::from(self.port_h) / src_h;
        (Real::from(x).round().to_i32(), Real::from(y).round().to_i32())
    }
}
