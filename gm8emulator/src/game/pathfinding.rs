use crate::{
    asset::path::{Path, Point},
    instance::Instance,
    math::Real,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct PotentialStepSettings {
    pub max_rotation: Real,
    pub rotate_step: Real,
    pub check_distance: Real,
    pub rotate_on_spot: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MpGrid {
    mpgrid: Vec<Vec<i32>>,
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) hcells: usize,
    pub(crate) vcells: usize,
    pub(crate) cellwidth: i32,
    pub(crate) cellheight: i32,
}

#[derive(Debug)]
pub enum Error {
    NonexistentStructure(i32),
}

impl From<Error> for String {
    fn from(e: Error) -> Self {
        match e {
            Error::NonexistentStructure(id) => format!("mp_grid with index {} does not exist", id),
        }
    }
}

impl Default for PotentialStepSettings {
    fn default() -> Self {
        PotentialStepSettings {
            max_rotation: 30.0.into(),
            rotate_step: 10.0.into(),
            check_distance: 3.0.into(),
            rotate_on_spot: true,
        }
    }
}

impl MpGrid {
    pub fn new(left: i32, top: i32, hcells: usize, vcells: usize, cellwidth: i32, cellheight: i32) -> Self {
        let mpgrid = vec![vec![0; vcells]; hcells];
        Self { mpgrid, left, top, hcells, vcells, cellwidth, cellheight }
    }

    // This will panic on OOB, so make sure you check bounds before calling
    pub fn get(&self, x: usize, y: usize) -> i32 {
        self.mpgrid[x][y]
    }

    // IWannaOpen: cells outside of the grid are left alone (this used to panic)
    pub fn set(&mut self, x: usize, y: usize, val: i32) {
        if let Some(cell) = self.mpgrid.get_mut(x).and_then(|column| column.get_mut(y)) {
            *cell = val;
        }
    }

    /// The cell a position is in, or the nearest one if it's outside
    pub fn cell_near(&self, x: i32, y: i32) -> (usize, usize) {
        let near = |position: i32, start: i32, size: i32, count: usize| {
            (position.saturating_sub(start).checked_div(size).unwrap_or(0).max(0) as usize).min(count.max(1) - 1)
        };
        (near(x, self.left, self.cellwidth, self.hcells), near(y, self.top, self.cellheight, self.vcells))
    }

    /// Where a cell's top left corner is
    pub fn corner(&self, x: usize, y: usize) -> (i32, i32) {
        (self.left + x as i32 * self.cellwidth, self.top + y as i32 * self.cellheight)
    }

    fn free(&self, x: usize, y: usize) -> bool {
        self.mpgrid.get(x).and_then(|column| column.get(y)).map_or(false, |&cell| cell >= 0)
    }

    /// IWannaOpen: the points of a shortest path between two positions: these two, and between them the middles of the
    /// cells it goes through. Diagonal steps don't cut corners. None if there's no path. Follows gm8runner's (MIT);
    /// between several paths of the same length, GM8 might choose another.
    pub fn find_path(&self, start: (i32, i32), goal: (i32, i32), diagonal: bool) -> Option<Vec<(f64, f64)>> {
        let cell = |(x, y): (i32, i32)| {
            let (x, y) = (x.checked_sub(self.left)?, y.checked_sub(self.top)?);
            let (x, y) = (x.checked_div_euclid(self.cellwidth)?, y.checked_div_euclid(self.cellheight)?);
            let (x, y) = (usize::try_from(x).ok()?, usize::try_from(y).ok()?);
            (x < self.hcells && y < self.vcells).then_some((x, y))
        };
        let (from, to) = (cell(start)?, cell(goal)?);
        if !self.free(to.0, to.1) {
            return None
        }
        let number = |(x, y): (usize, usize)| y * self.hcells + x;
        let mut distances = vec![f64::INFINITY; self.hcells * self.vcells];
        let mut before = vec![usize::MAX; distances.len()];
        distances[number(from)] = 0.0;
        // The bits of positive numbers are in the same order as the numbers
        let mut open = std::collections::BinaryHeap::from([std::cmp::Reverse((0f64.to_bits(), number(from)))]);
        while let Some(std::cmp::Reverse((distance, at))) = open.pop() {
            let distance = f64::from_bits(distance);
            if distance > distances[at] {
                continue
            }
            if at == number(to) {
                break
            }
            let (x, y) = (at % self.hcells, at / self.hcells);
            let steps = [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (1, -1), (-1, 1), (-1, -1)];
            for (dx, dy) in steps.into_iter().take(if diagonal { 8 } else { 4 }) {
                let (nx, ny) = (x.wrapping_add_signed(dx), y.wrapping_add_signed(dy));
                let slanted = dx != 0 && dy != 0;
                if !self.free(nx, ny) || (slanted && !(self.free(nx, y) && self.free(x, ny))) {
                    continue
                }
                let next = number((nx, ny));
                let length = distance + if slanted { 1.41421356237 } else { 1.0 };
                if length < distances[next] {
                    distances[next] = length;
                    before[next] = at;
                    open.push(std::cmp::Reverse((length.to_bits(), next)));
                }
            }
        }
        if distances[number(to)].is_infinite() {
            return None
        }
        let mut points = vec![(goal.0.into(), goal.1.into())];
        let mut at = before[number(to)];
        while at != usize::MAX && at != number(from) {
            let (x, y) = self.corner(at % self.hcells, at / self.hcells);
            points.push((f64::from(x) + f64::from(self.cellwidth) / 2.0, f64::from(y) + f64::from(self.cellheight) / 2.0));
            at = before[at];
        }
        points.push((start.0.into(), start.1.into()));
        points.reverse();
        Some(points)
    }
}

#[cfg(test)]
mod tests {
    use super::MpGrid;

    #[test]
    fn grid_paths() {
        // 4x3 cells of 32x32, with a wall between the second and third column that leaves the bottom row open
        let mut grid = MpGrid::new(-32, 0, 4, 3, 32, 32);
        grid.set(1, 0, -1);
        grid.set(1, 1, -1);
        grid.set(9, 9, -1);
        let path = grid.find_path((-30, 5), (90, 7), false).unwrap();
        let middles = [(-16.0, 48.0), (-16.0, 80.0), (16.0, 80.0), (48.0, 80.0), (48.0, 48.0), (48.0, 16.0)];
        assert_eq!((path[0], path[path.len() - 1]), ((-30.0, 5.0), (90.0, 7.0)));
        assert_eq!(path.len(), middles.len() + 2);
        assert_eq!(path[1..5], middles[..4]);
        // Diagonal steps never pass a blocked cell's corner
        assert_eq!(grid.find_path((-30, 5), (50, 7), true).unwrap()[1..6], middles[..5]);
        assert!(grid.find_path((-30, 5), (20, 7), false).is_none());
        assert!(grid.find_path((-40, 5), (90, 7), false).is_none());
        grid.set(1, 2, -1);
        assert!(grid.find_path((-30, 5), (90, 7), true).is_none());
    }
}

/// Performs a step straight towards the given destination, stopping when a wall is reached.
/// Returns true if the goal was reached, and false otherwise.
pub fn linear_step(x: Real, y: Real, step_size: Real, instance: &Instance, coll: impl Fn() -> bool) -> bool {
    let old_x = instance.x.get();
    let old_y = instance.y.get();
    if old_x == x && old_y == y {
        return true
    }
    let xdist = x - old_x;
    let ydist = y - old_y;
    let distance = xdist.into_inner().hypot(ydist.into());
    let (new_x, new_y) = if distance <= step_size.into() {
        (x, y)
    } else {
        (old_x + step_size * xdist / distance.into(), old_y + step_size * ydist / distance.into())
    };
    instance.x.set(new_x);
    instance.y.set(new_y);
    instance.bbox_is_stale.set(true);
    if coll() {
        instance.x.set(old_x);
        instance.y.set(old_y);
        instance.bbox_is_stale.set(true);
    } else {
        instance.set_direction(-ydist.arctan2(xdist).to_degrees());
    }
    distance <= step_size.into()
}

/// Performs a step towards the given destination. When a wall is reached, it will try to go around it.
/// Returns true if the goal was reached, and false otherwise.
pub fn potential_step(
    x: Real,
    y: Real,
    step_size: Real,
    settings: &PotentialStepSettings,
    instance: &Instance,
    coll: impl Fn() -> bool,
) -> bool {
    let old_x = instance.x.get();
    let old_y = instance.y.get();
    if old_x == x && old_y == y {
        return true
    }
    // try to move into the given position, if it's colliding move back, return true if successful
    let try_move = |x, y| {
        instance.x.set(x);
        instance.y.set(y);
        instance.bbox_is_stale.set(true);
        if coll() {
            instance.x.set(old_x);
            instance.y.set(old_y);
            instance.bbox_is_stale.set(true);
            false
        } else {
            true
        }
    };
    let distance = (old_x - x).into_inner().hypot((old_y - y).into());
    let direction = (old_y - y).arctan2(x - old_x).to_degrees().rem_euclid(360.into());
    if distance > step_size.into_inner() {
        let mut res = false;
        // start looking right at the destination, then check to the right and left in steps
        for angle_diff in std::iter::successors(Some(Real::from(0)), |&angle_diff| {
            if angle_diff <= 0.into() {
                Some(-angle_diff + settings.rotate_step).filter(|&x| x < 180.into())
            } else {
                Some(-angle_diff)
            }
        }) {
            let direction = (direction - angle_diff).rem_euclid(360.into());
            // ignore if this would cause a bigger rotation than the maximum
            let dir_change = (direction - instance.direction.get()).rem_euclid(360.into());
            if dir_change <= settings.max_rotation || dir_change >= Real::from(360) - settings.max_rotation {
                let dir_rad = direction.to_radians();
                let x_step = step_size * dir_rad.cos();
                let y_step = -step_size * dir_rad.sin();
                // check a bit further ahead before checking the position we will be moving into
                if try_move(old_x + x_step * settings.check_distance, old_y + y_step * settings.check_distance) {
                    if try_move(old_x + x_step, old_y + y_step) {
                        instance.direction.set(direction);
                        res = true;
                        break
                    } else {
                        // the position will be ahead, so put it back where it was
                        instance.x.set(old_x);
                        instance.y.set(old_y);
                        // no need to set bbox_stale as this was set in try_move already
                    }
                }
            }
        }
        if !res && settings.rotate_on_spot {
            instance.direction.set(instance.direction.get() + settings.max_rotation);
        }
        res
    } else {
        let res = try_move(x, y);
        if res {
            instance.direction.set(direction);
        }
        res
    }
}

#[derive(PartialEq, Eq)]
pub enum PathGenResult {
    Done,
    Failed,
    NotDone,
}

pub fn make_path(inst: &Instance, path: &mut Path, mut func: impl FnMut(&Instance) -> PathGenResult) -> bool {
    let (old_x, old_y, old_direction) = (inst.x.get(), inst.y.get(), inst.direction.get());
    path.curve = false;
    path.closed = false;
    path.points.clear();
    let mut result = PathGenResult::NotDone;
    while result == PathGenResult::NotDone {
        result = func(inst);
        path.points.push(Point { x: inst.x.get(), y: inst.y.get(), speed: 100.into() });
    }
    path.update();
    inst.x.set(old_x);
    inst.y.set(old_y);
    inst.set_direction(old_direction);
    inst.bbox_is_stale.set(true);
    result == PathGenResult::Done
}
