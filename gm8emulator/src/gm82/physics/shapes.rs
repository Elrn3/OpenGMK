//! The shapes of ExtremePhysics' bodies: where they touch each other, what a ray hits, and how heavy they are

use serde::{Deserialize, Serialize};
use std::{
    f64::consts::{FRAC_2_PI, PI},
    ops::{Add, AddAssign, Mul, Neg, Sub, SubAssign},
};

/// A place or a direction. y goes down, as on the screen.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct V {
    pub x: f64,
    pub y: f64,
}

pub const fn v(x: f64, y: f64) -> V {
    V { x, y }
}

impl Add for V {
    type Output = V;

    fn add(self, other: V) -> V {
        v(self.x + other.x, self.y + other.y)
    }
}

impl Sub for V {
    type Output = V;

    fn sub(self, other: V) -> V {
        v(self.x - other.x, self.y - other.y)
    }
}

impl Mul<f64> for V {
    type Output = V;

    fn mul(self, factor: f64) -> V {
        v(self.x * factor, self.y * factor)
    }
}

impl Neg for V {
    type Output = V;

    fn neg(self) -> V {
        v(-self.x, -self.y)
    }
}

impl AddAssign for V {
    fn add_assign(&mut self, other: V) {
        *self = *self + other;
    }
}

impl SubAssign for V {
    fn sub_assign(&mut self, other: V) {
        *self = *self - other;
    }
}

impl V {
    pub fn dot(self, other: V) -> f64 {
        self.x * other.x + self.y * other.y
    }

    pub fn length(self) -> f64 {
        self.dot(self).sqrt()
    }

    /// Where a point that's here, as seen from the middle, goes when everything turns. Angles grow as GameMaker's
    /// do: counterclockwise on the screen.
    pub fn turned(self) -> V {
        v(self.y, -self.x)
    }

    /// Above 0 if `other` is clockwise from this on the screen: twice the area of the triangle they make
    pub fn cross(self, other: V) -> f64 {
        self.x * other.y - self.y * other.x
    }

    pub fn lengthened(self, length: f64) -> V {
        let now = self.length();
        if now > 0.0 { self * (length / now) } else { V::default() }
    }
}

/// The sine and cosine of an angle. The system's own functions differ in the last digit from one device to another,
/// and that adds up: a ball would roll elsewhere when a bug report from a phone is replayed on a PC.
fn sin_cos(angle: f64) -> (f64, f64) {
    const SIN: [f64; 8] =
        [1.0 / 6.0, 1.0 / 20.0, 1.0 / 42.0, 1.0 / 72.0, 1.0 / 110.0, 1.0 / 156.0, 1.0 / 210.0, 1.0 / 272.0];
    const COS: [f64; 8] =
        [1.0 / 2.0, 1.0 / 12.0, 1.0 / 30.0, 1.0 / 56.0, 1.0 / 90.0, 1.0 / 132.0, 1.0 / 182.0, 1.0 / 240.0];
    // How many quarter turns are nearest, and the rest (a quarter turn is in two parts, or the rest would be inexact)
    let quarters = (angle * FRAC_2_PI).round();
    let rest = (angle - quarters * 1.570_796_326_734_125_6) - quarters * 6.077_100_506_506_192e-11;
    let square = rest * rest;
    let series = |factors: &[f64]| factors.iter().rev().fold(1.0, |sum, factor| 1.0 - square * factor * sum);
    let (sin, cos) = (rest * series(&SIN), series(&COS));
    match quarters.rem_euclid(4.0) as i32 {
        1 => (cos, -sin),
        2 => (-sin, -cos),
        3 => (-cos, sin),
        _ => (sin, cos),
    }
}

/// Where something is and how far it's turned
#[derive(Clone, Copy, Debug)]
pub struct Place {
    at: V,
    cos: f64,
    sin: f64,
}

impl Place {
    pub fn new(at: V, angle: f64) -> Self {
        let (sin, cos) = sin_cos(angle);
        Self { at, cos, sin }
    }

    /// From its own directions to the world's
    pub fn direction(&self, d: V) -> V {
        v(d.x * self.cos + d.y * self.sin, d.y * self.cos - d.x * self.sin)
    }

    pub fn point(&self, p: V) -> V {
        self.at + self.direction(p)
    }

    /// And back
    pub fn own_direction(&self, d: V) -> V {
        v(d.x * self.cos - d.y * self.sin, d.y * self.cos + d.x * self.sin)
    }

    pub fn own_point(&self, p: V) -> V {
        self.own_direction(p - self.at)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Form {
    Circle {
        middle: V,
        radius: f64,
    },
    /// Something convex: its corners, clockwise on the screen, and where the side from each to the next one looks
    Sides {
        corners: Vec<V>,
        normals: Vec<V>,
    },
}

/// How two shapes touch
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Touch {
    /// The direction from the first shape to the second
    pub normal: V,
    /// Whose side they touch at: 0 for the first shape's, 1 for the second's. Two round things or corners have none:
    /// their direction is the one from one point to the other.
    pub side: Option<usize>,
    /// Circles are points with something around them
    pub radii: [f64; 2],
    pub points: [Meeting; 2],
    pub count: usize,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct Meeting {
    /// A point of each shape
    pub ends: [V; 2],
    /// How far they are apart, below 0 if they overlap
    pub separation: f64,
    /// Which corner it is, to know it again later
    pub corner: u32,
}

impl Touch {
    /// With the shapes the other way around
    fn swapped(mut self) -> Self {
        self.normal = -self.normal;
        self.side = self.side.map(|side| 1 - side);
        self.radii.reverse();
        self.points.iter_mut().for_each(|point| point.ends.reverse());
        self
    }

    fn at_one_point(normal: V, side: Option<usize>, radii: [f64; 2], ends: [V; 2], separation: f64) -> Self {
        let point = Meeting { ends, separation, corner: 0 };
        Self { normal, side, radii, points: [point, Meeting::default()], count: 1 }
    }
}

impl Form {
    pub fn rectangle(w: f64, h: f64) -> Self {
        let (x, y) = (w / 2.0, h / 2.0);
        Self::Sides {
            corners: vec![v(-x, -y), v(x, -y), v(x, y), v(-x, y)],
            normals: vec![v(0.0, -1.0), v(1.0, 0.0), v(0.0, 1.0), v(-1.0, 0.0)],
        }
    }

    /// A line is a rectangle without height
    pub fn line(a: V, b: V) -> Self {
        let along = if a == b { v(1.0, 0.0) } else { (b - a).lengthened(1.0) };
        Self::Sides { corners: vec![a, b, b, a], normals: vec![along.turned(), along, -along.turned(), -along] }
    }

    /// None if it isn't convex, or if its corners aren't clockwise
    pub fn polygon(corners: &[V]) -> Option<Self> {
        let n = corners.len();
        let side = |i: usize| corners[(i + 1) % n] - corners[i % n];
        // Three corners in a line are all right, even if they are not quite
        let bends = |a: V, b: V| a.cross(b) >= -1e-9 * a.length() * b.length();
        let good = n >= 3
            && (0..n).all(|i| side(i) != V::default() && bends(side(i), side(i + 1)))
            && corners[1..].windows(2).map(|w| (w[0] - corners[0]).cross(w[1] - corners[0])).sum::<f64>() > 0.0;
        good.then(|| Self::Sides {
            corners: corners.to_vec(),
            normals: (0..n).map(|i| side(i).turned().lengthened(1.0)).collect(),
        })
    }

    pub fn placed(&self, place: &Place) -> Self {
        match self {
            Self::Circle { middle, radius } => Self::Circle { middle: place.point(*middle), radius: *radius },
            Self::Sides { corners, normals } => Self::Sides {
                corners: corners.iter().map(|&p| place.point(p)).collect(),
                normals: normals.iter().map(|&n| place.direction(n)).collect(),
            },
        }
    }

    /// The same into a form that was made from this one before
    pub fn place_into(&self, place: &Place, out: &mut Self) {
        match (self, out) {
            (Self::Circle { middle, .. }, Self::Circle { middle: out, .. }) => *out = place.point(*middle),
            (Self::Sides { corners, normals }, Self::Sides { corners: out_corners, normals: out_normals }) => {
                corners.iter().zip(out_corners).for_each(|(&p, out)| *out = place.point(p));
                normals.iter().zip(out_normals).for_each(|(&n, out)| *out = place.direction(n));
            },
            (_, out) => *out = self.placed(place),
        }
    }

    /// Its lowest and its highest coordinates
    pub fn bounds(&self) -> [V; 2] {
        match self {
            Self::Circle { middle, radius } => [*middle - v(*radius, *radius), *middle + v(*radius, *radius)],
            Self::Sides { corners, .. } => corners.iter().fold([corners[0]; 2], |[low, high], p| {
                [v(low.x.min(p.x), low.y.min(p.y)), v(high.x.max(p.x), high.y.max(p.y))]
            }),
        }
    }

    /// Its area, the middle of that, and how hard the area is to turn around it
    pub fn area(&self) -> (f64, V, f64) {
        match self {
            Self::Circle { middle, radius } => {
                let area = PI * radius * radius;
                (area, *middle, area * radius * radius / 2.0)
            },
            Self::Sides { corners, .. } => area(corners),
        }
    }

    /// How many times `way` it is from there to the shape
    pub fn ray(&self, from: V, way: V) -> Option<f64> {
        match self {
            Self::Circle { middle, radius } => {
                let to = from - *middle;
                let (a, b, c) = (way.dot(way), to.dot(way), to.dot(to) - radius * radius);
                let root = b * b - a * c;
                // Not from inside
                if c < 0.0 || root < 0.0 || a == 0.0 {
                    return None
                }
                Some((-b - root.sqrt()) / a).filter(|&t| t >= 0.0)
            },
            Self::Sides { corners, normals } => {
                let (mut enter, mut leave) = (f64::NEG_INFINITY, f64::INFINITY);
                for (&p, &n) in corners.iter().zip(normals) {
                    let (speed, distance) = (n.dot(way), n.dot(p - from));
                    if speed == 0.0 {
                        if distance < 0.0 {
                            return None
                        }
                    } else if speed < 0.0 {
                        enter = enter.max(distance / speed);
                    } else {
                        leave = leave.min(distance / speed);
                    }
                }
                Some(enter).filter(|&t| t >= 0.0 && t <= leave && t.is_finite())
            },
        }
    }
}

/// The area of a polygon, the middle of that, and how hard the area is to turn around it
pub fn area(corners: &[V]) -> (f64, V, f64) {
    let Some(&start) = corners.first() else { return Default::default() };
    let (mut area, mut middle, mut turning) = (0.0, V::default(), 0.0);
    for w in corners[1..].windows(2) {
        let (a, b) = (w[0] - start, w[1] - start);
        let part = a.cross(b) / 2.0;
        area += part;
        middle += (a + b) * (part / 3.0);
        turning += part * (a.dot(a) + a.dot(b) + b.dot(b)) / 6.0;
    }
    if area == 0.0 {
        return (0.0, start, 0.0)
    }
    middle = middle * (1.0 / area);
    (area, start + middle, turning - area * middle.dot(middle))
}

/// Which side of `a` everything of `b` is the furthest outside of, and how far
fn best_side(corners: &[V], normals: &[V], b: &[V]) -> (usize, f64) {
    let mut best = (0, f64::NEG_INFINITY);
    for (i, (&p, &n)) in corners.iter().zip(normals).enumerate() {
        let outside = b.iter().map(|&q| n.dot(q - p)).fold(f64::INFINITY, f64::min);
        if outside > best.1 {
            best = (i, outside);
        }
    }
    best
}

/// How two shapes touch, if they aren't further apart than `limit`. Where they touch with a side it can be at two
/// points, except for one that's further away than `keep`.
pub fn touch(a: &Form, b: &Form, limit: f64, keep: f64) -> Option<Touch> {
    use Form::*;
    match (a, b) {
        (Circle { middle: a, radius: r1 }, Circle { middle: b, radius: r2 }) => {
            let distance = (*b - *a).length();
            let normal = if distance > 0.0 { (*b - *a) * (1.0 / distance) } else { v(0.0, -1.0) };
            let separation = distance - r1 - r2;
            (separation <= limit).then(|| Touch::at_one_point(normal, None, [*r1, *r2], [*a, *b], separation))
        },
        (Sides { corners, normals }, Circle { middle, radius }) => {
            touch_circle(corners, normals, *middle, *radius, limit)
        },
        (Circle { middle, radius }, Sides { corners, normals }) => {
            touch_circle(corners, normals, *middle, *radius, limit).map(Touch::swapped)
        },
        (Sides { corners: a, normals: n1 }, Sides { corners: b, normals: n2 }) => {
            touch_sides((a, n1), (b, n2), limit, keep)
        },
    }
}

fn touch_circle(corners: &[V], normals: &[V], middle: V, radius: f64, limit: f64) -> Option<Touch> {
    let (side, outside) = best_side(corners, normals, &[middle]);
    if outside - radius > limit {
        return None
    }
    if outside > 0.0 {
        // Beyond the end of the side it's the corner that's the nearest
        let (p, q) = (corners[side], corners[(side + 1) % corners.len()]);
        let along = (middle - p).dot(q - p);
        if along <= 0.0 || along >= (q - p).dot(q - p) {
            let corner = if along <= 0.0 { p } else { q };
            let distance = (middle - corner).length();
            let normal = (middle - corner) * (1.0 / distance);
            let separation = distance - radius;
            return (separation <= limit)
                .then(|| Touch::at_one_point(normal, None, [0.0, radius], [corner, middle], separation))
        }
    }
    let normal = normals[side];
    let foot = middle - normal * outside;
    Some(Touch::at_one_point(normal, Some(0), [0.0, radius], [foot, middle], outside - radius))
}

fn touch_sides(a: (&[V], &[V]), b: (&[V], &[V]), limit: f64, keep: f64) -> Option<Touch> {
    let (side_a, outside_a) = best_side(a.0, a.1, b.0);
    if outside_a > limit {
        return None
    }
    let (side_b, outside_b) = best_side(b.0, b.1, a.0);
    if outside_b > limit {
        return None
    }
    // If it's nearly the same for both, always the first one's: it shouldn't change from one to the other all the time
    let swapped = outside_b > outside_a + 0.001;
    let ((corners, normals), other, side) = if swapped { (b, a, side_b) } else { (a, b, side_a) };
    let normal = normals[side];
    let (p, q) = (corners[side], corners[(side + 1) % corners.len()]);

    // The other's side that looks at this one
    let facing = other.1.iter().map(|n| n.dot(normal)).enumerate().fold((0, f64::INFINITY), |best, now| {
        if now.1 < best.1 { now } else { best }
    });
    let mut ends = [other.0[facing.0], other.0[(facing.0 + 1) % other.0.len()]];
    // What of it is in front of this one
    let along = -normal.turned();
    let (low, high) = (along.dot(p), along.dot(q));
    let reach = ends.map(|end| along.dot(end));
    let mut names = [0, 1];
    if reach[0].max(reach[1]) < low || reach[0].min(reach[1]) > high {
        // Only a corner that's next to it
        let deepest = other.0.iter().map(|&end| normal.dot(end - p)).enumerate().fold((0, f64::INFINITY), |best, now| {
            if now.1 < best.1 { now } else { best }
        });
        ends = [other.0[deepest.0]; 2];
        names = [4, 4];
    } else {
        let whole = ends;
        for i in 0..2 {
            let cut = reach[i].max(low).min(high);
            if cut != reach[i] {
                ends[i] = whole[i] + (whole[1 - i] - whole[i]) * ((cut - reach[i]) / (reach[1 - i] - reach[i]));
                names[i] += 2;
            }
        }
    }

    let mut touch = Touch { normal, side: Some(0), ..Default::default() };
    for (end, name) in ends.into_iter().zip(names) {
        let separation = normal.dot(end - p);
        if separation <= keep && !(touch.count == 1 && end == ends[0]) {
            let corner = (swapped as u32) << 31 | (side as u32) << 16 | (facing.0 as u32) << 3 | name;
            touch.points[touch.count] = Meeting { ends: [end - normal * separation, end], separation, corner };
            touch.count += 1;
        }
    }
    (touch.count > 0).then(|| if swapped { touch.swapped() } else { touch })
}

/// The part of a polygon that's in a rectangle
pub fn cut_out(corners: &[V], low: V, high: V) -> Vec<V> {
    let mut left = corners.to_vec();
    for (normal, edge) in
        [(v(1.0, 0.0), high.x), (v(-1.0, 0.0), -low.x), (v(0.0, 1.0), high.y), (v(0.0, -1.0), -low.y)]
    {
        let whole = std::mem::take(&mut left);
        for (i, &p) in whole.iter().enumerate() {
            let q = whole[(i + 1) % whole.len()];
            let (a, b) = (normal.dot(p) - edge, normal.dot(q) - edge);
            if a <= 0.0 {
                left.push(p);
            }
            if (a < 0.0 && b > 0.0) || (a > 0.0 && b < 0.0) {
                left.push(p + (q - p) * (a / (a - b)));
            }
        }
    }
    left
}

/// Divides a polygon that isn't convex into some that are. None if its corners aren't clockwise or its sides cross.
pub fn divide(corners: &[V]) -> Option<Vec<Vec<V>>> {
    let mut left = corners.to_vec();
    let mut parts: Vec<Vec<V>> = Vec::new();
    while left.len() >= 3 {
        let n = left.len();
        let triangle = |i: usize| [left[(i + n - 1) % n], left[i], left[(i + 1) % n]];
        // A corner that can be cut off, with nothing else of the polygon in it
        let ear = (0..n).find(|&i| {
            let [a, b, c] = triangle(i);
            let inside = |p: V| {
                (b - a).cross(p - a) >= 0.0 && (c - b).cross(p - b) >= 0.0 && (a - c).cross(p - c) >= 0.0
            };
            (b - a).cross(c - b) > 0.0 && !left.iter().any(|&p| p != a && p != b && p != c && inside(p))
        });
        let flat = |i: usize| {
            let [a, b, c] = triangle(i);
            (b - a).cross(c - b) == 0.0
        };
        match ear {
            Some(i) => {
                parts.push(triangle(i).to_vec());
                left.remove(i);
            },
            None => {
                let i = (0..n).find(|&i| flat(i))?;
                left.remove(i);
            },
        }
    }
    // Fewer parts are better: two that share a side are put together if the result is convex
    let mut i = 0;
    while i < parts.len() {
        let joined = (i + 1..parts.len()).find_map(|j| Some((j, join(&parts[i], &parts[j])?)));
        match joined {
            Some((j, both)) => {
                parts[i] = both;
                parts.remove(j);
            },
            None => i += 1,
        }
    }
    (!parts.is_empty()).then_some(parts)
}

fn join(a: &[V], b: &[V]) -> Option<Vec<V>> {
    let (n, m) = (a.len(), b.len());
    let (i, j) = (0..n)
        .flat_map(|i| (0..m).map(move |j| (i, j)))
        .find(|&(i, j)| a[i] == b[(j + 1) % m] && a[(i + 1) % n] == b[j])?;
    // All of the first from the end of the shared side on, then the rest of the second
    let both: Vec<V> = (1..=n).map(|k| a[(i + k) % n]).chain((2..m).map(|k| b[(j + k) % m])).collect();
    Form::polygon(&both).map(|_| both)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    fn at(form: Form, x: f64, y: f64, angle: f64) -> Form {
        form.placed(&Place::new(v(x, y), angle.to_radians()))
    }

    #[test]
    fn sines() {
        for i in -20_000..20_000 {
            let angle = f64::from(i) * 0.001_7;
            let ((sin, cos), system) = (sin_cos(angle), angle.sin_cos());
            assert!((sin - system.0).abs() < 3e-16 && (cos - system.1).abs() < 3e-16, "{}", angle);
        }
        assert_eq!((sin_cos(0.0), sin_cos(PI / 2.0).0, sin_cos(-PI).1), ((0.0, 1.0), 1.0, -1.0));
        assert!(sin_cos(f64::NAN).0.is_nan());
    }

    #[test]
    fn turning() {
        // GameMaker's angles: 90 degrees from the right is up
        let place = Place::new(v(10.0, 20.0), 90f64.to_radians());
        let up = place.point(v(5.0, 0.0));
        assert!(near(up.x, 10.0) && near(up.y, 15.0));
        let back = place.own_point(up);
        assert!(near(back.x, 5.0) && near(back.y, 0.0));
        assert_eq!(v(1.0, 0.0).turned(), v(0.0, -1.0));
    }

    #[test]
    fn polygons() {
        let triangle = [v(0.0, 0.0), v(8.0, 0.0), v(0.0, 8.0)];
        let Some(Form::Sides { normals, .. }) = Form::polygon(&triangle) else { panic!() };
        assert_eq!((normals[0], normals[2]), (v(0.0, -1.0), v(-1.0, 0.0)));
        let backwards: Vec<V> = triangle.iter().rev().copied().collect();
        assert!(Form::polygon(&backwards).is_none());
        assert!(Form::polygon(&[v(0.0, 0.0), v(8.0, 0.0), v(2.0, 2.0), v(0.0, 8.0)]).is_none());
        let (area, middle, turning) = Form::rectangle(6.0, 4.0).placed(&Place::new(v(1.0, 2.0), 0.3)).area();
        assert!(near(area, 24.0) && near(middle.x, 1.0) && near(middle.y, 2.0) && near(turning, 24.0 * 52.0 / 12.0));
        // A half of a rectangle that lies in water
        let part = cut_out(&[v(0.0, 0.0), v(4.0, 0.0), v(4.0, 4.0), v(0.0, 4.0)], v(-9.0, 2.0), v(9.0, 9.0));
        let (area, middle, _) = super::area(&part);
        assert!(near(area, 8.0) && near(middle.x, 2.0) && near(middle.y, 3.0));
    }

    #[test]
    fn touching() {
        let block = at(Form::rectangle(32.0, 32.0), 16.0, 116.0, 0.0);
        let ball = |x, y| Form::Circle { middle: v(x, y), radius: 16.0 };
        // On top of a side, with the direction from the first to the second
        let above = touch(&block, &ball(16.0, 84.5), 0.0, 0.0).unwrap();
        assert_eq!((above.normal, above.count, above.points[0].separation), (v(0.0, -1.0), 1, -0.5));
        let below = touch(&ball(16.0, 84.5), &block, 0.0, 0.0).unwrap();
        assert_eq!((below.normal, below.side, below.points[0].ends[1]), (v(0.0, 1.0), Some(1), v(16.0, 100.0)));
        assert!(touch(&block, &ball(16.0, 83.5), 0.0, 0.0).is_none());
        assert!(touch(&block, &ball(16.0, 83.5), 0.6, 0.6).is_some());
        // At a corner: 12 to the right and 9 up is a distance of 15
        let corner = touch(&block, &ball(44.0, 91.0), 0.0, 0.0).unwrap();
        assert!(corner.side.is_none() && near(corner.normal.x, 0.8) && near(corner.points[0].separation, -1.0));
        // Two boxes lie on each other with two points
        let other = at(Form::rectangle(20.0, 10.0), 28.0, 95.5, 0.0);
        let both = touch(&block, &other, 0.0, 0.0).unwrap();
        assert_eq!((both.count, both.normal), (2, v(0.0, -1.0)));
        let mut xs = [both.points[0].ends[1].x, both.points[1].ends[1].x];
        xs.sort_by(f64::total_cmp);
        assert_eq!(xs, [18.0, 32.0]);
        assert_eq!(both.points[0].separation, -0.5);
        // One that stands on its corner has one
        let tilted = at(Form::rectangle(20.0, 20.0), 16.0, 100.0 - 200f64.sqrt() + 0.5, 45.0);
        let one = touch(&tilted, &block, 0.0, 0.1).unwrap();
        assert!(one.count == 1 && near(one.points[0].separation, -0.5) && near(one.normal.y, 1.0));
        // Lines are boxes without height
        let line = Form::line(v(0.0, 90.0), v(32.0, 110.0));
        assert!(touch(&line, &block, 0.0, 0.0).is_some());
        assert!(touch(&Form::line(v(0.0, 90.0), v(32.0, 99.0)), &block, 0.0, 0.0).is_none());
        assert!(touch(&line, &Form::line(v(32.0, 90.0), v(0.0, 110.0)), 0.0, 0.0).is_some());
        assert!(touch(&line, &Form::line(v(0.0, 80.0), v(32.0, 100.0)), 0.0, 0.0).is_none());
    }

    #[test]
    fn rays() {
        let block = at(Form::rectangle(32.0, 32.0), 100.0, 16.0, 0.0);
        assert_eq!(block.ray(v(0.0, 16.0), v(2.0, 0.0)), Some(42.0));
        assert_eq!(block.ray(v(0.0, 16.0), v(-2.0, 0.0)), None);
        assert_eq!(block.ray(v(0.0, 40.0), v(2.0, 0.0)), None);
        let ball = Form::Circle { middle: v(100.0, 0.0), radius: 10.0 };
        assert_eq!(ball.ray(v(0.0, 0.0), v(1.0, 0.0)), Some(90.0));
        assert_eq!(ball.ray(v(0.0, 11.0), v(1.0, 0.0)), None);
        assert_eq!(Form::line(v(50.0, -10.0), v(50.0, 10.0)).ray(v(0.0, 0.0), v(1.0, 0.0)), Some(50.0));
    }

    #[test]
    fn dividing() {
        // An L
        let corners =
            [v(0.0, 0.0), v(10.0, 0.0), v(10.0, 20.0), v(30.0, 20.0), v(30.0, 30.0), v(0.0, 30.0)];
        let parts = divide(&corners).unwrap();
        assert!(parts.len() <= 3 && parts.iter().all(|part| Form::polygon(part).is_some()));
        assert!(near(parts.iter().map(|part| super::area(part).0).sum(), 10.0 * 20.0 + 30.0 * 10.0));
        let backwards: Vec<V> = corners.iter().rev().copied().collect();
        assert!(divide(&backwards).is_none());
        assert_eq!(divide(&corners[..3]).unwrap().len(), 1);
    }
}
