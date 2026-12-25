//! IWannaOpen: zooming into the game's picture on phones and tablets (local addition, not upstream). The picture is
//! fitted to the screen first, as always; the player can then make it bigger than that and pick the part of it to
//! see, from the app's menu. A zoom of 1 is the whole picture, and the zoomed picture always covers at least all of
//! where the whole one would be, so nothing but the game is ever shown there.
//!
//! The renderer and the mouse both place the picture with `apply`. The app changes the zoom from its own thread;
//! while the game is paused, the renderer draws the last frame again in its new place (see `take_redraw`).

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex, MutexGuard,
};

/// The most the picture can be zoomed
pub const MAX: f32 = 4.0;

#[derive(Clone, Copy)]
struct State {
    /// How many times bigger than fitted to the screen, from 1 to `MAX`
    scale: f32,
    /// The point of the picture, from 0 to 1 across and down, that's in the middle of where it would be fitted
    cx: f32,
    cy: f32,
    /// Where the picture was last fitted to the window, unzoomed: left, top, width, height
    base: (i32, i32, i32, i32),
}

static STATE: Mutex<State> = Mutex::new(State { scale: 1.0, cx: 0.5, cy: 0.5, base: (0, 0, 0, 0) });
static REDRAW: AtomicBool = AtomicBool::new(false);

fn lock() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where the picture goes in the window, given where it would go fitted to it (left, top, width and height)
pub fn apply(base: (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    let mut s = lock();
    s.base = base;
    let (x, y, w, h) = place(&mut s);
    (x.round() as i32, y.round() as i32, w.round() as i32, h.round() as i32)
}

/// Works out where the zoomed picture is, keeping it over all of the fitted one (which may move the middle point)
fn place(s: &mut State) -> (f32, f32, f32, f32) {
    let (bx, by, bw, bh) = (s.base.0 as f32, s.base.1 as f32, s.base.2 as f32, s.base.3 as f32);
    if bw <= 0.0 || bh <= 0.0 {
        // Not drawn yet: the zoom is kept for when it is
        return (bx, by, bw, bh)
    }
    if s.scale <= 1.0 {
        s.scale = 1.0;
        return (bx, by, bw, bh)
    }
    let (w, h) = (bw * s.scale, bh * s.scale);
    let x = (bx + bw / 2.0 - s.cx * w).clamp(bx + bw - w, bx);
    let y = (by + bh / 2.0 - s.cy * h).clamp(by + bh - h, by);
    s.cx = (bx + bw / 2.0 - x) / w;
    s.cy = (by + bh / 2.0 - y) / h;
    (x, y, w, h)
}

/// A pinch or drag: scales the picture by `factor` around the point (`fx`, `fy`) of the window, then moves it by
/// (`dx`, `dy`) pixels
pub fn change(factor: f32, fx: f32, fy: f32, dx: f32, dy: f32) {
    let mut s = lock();
    let (bx, by, bw, bh) = (s.base.0 as f32, s.base.1 as f32, s.base.2 as f32, s.base.3 as f32);
    if bw <= 0.0 || bh <= 0.0 || !factor.is_finite() || !(dx + dy).is_finite() {
        return
    }
    let (x, y, w, h) = place(&mut s);
    let scale = (s.scale * factor).clamp(1.0, MAX);
    let k = scale / s.scale;
    let (x, y, w, h) = (fx + (x - fx) * k + dx, fy + (y - fy) * k + dy, w * k, h * k);
    s.scale = scale;
    s.cx = (bx + bw / 2.0 - x) / w;
    s.cy = (by + bh / 2.0 - y) / h;
    place(&mut s);
    drop(s);
    redraw();
}

/// Zooms in just enough for the picture to fill the window (cut off at the top and bottom, on a wide screen)
pub fn fill() {
    let mut s = lock();
    let (bx, by, bw, bh) = (s.base.0 as f32, s.base.1 as f32, s.base.2 as f32, s.base.3 as f32);
    if bw <= 0.0 || bh <= 0.0 {
        return
    }
    // The fitted picture is in the middle of the window, so the window is as wide as it plus twice its left
    s.scale = ((bw + 2.0 * bx) / bw).max((bh + 2.0 * by) / bh).clamp(1.0, MAX);
    place(&mut s);
    drop(s);
    redraw();
}

/// The zoom, to keep: how many times bigger, and the point of the picture in the middle (see `State`)
pub fn get() -> (f32, f32, f32) {
    let s = lock();
    (s.scale, s.cx, s.cy)
}

/// Sets a zoom that `get` gave
pub fn set(scale: f32, cx: f32, cy: f32) {
    let mut s = lock();
    let ok = |v: f32| if v.is_finite() { Some(v) } else { None };
    s.scale = ok(scale).unwrap_or(1.0).clamp(1.0, MAX);
    s.cx = ok(cx).unwrap_or(0.5).clamp(0.0, 1.0);
    s.cy = ok(cy).unwrap_or(0.5).clamp(0.0, 1.0);
    place(&mut s);
    drop(s);
    redraw();
}

fn redraw() {
    REDRAW.store(true, Ordering::Release);
    #[cfg(target_os = "android")]
    ramen::platform::android::wake();
}

/// Whether the zoom changed since this was last asked, for the renderer to draw the paused game's last frame again
pub fn take_redraw() -> bool {
    REDRAW.swap(false, Ordering::AcqRel)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoomed_picture_covers_the_fitted_one() {
        // A 2400x1080 screen with an 800x608 game fitted to its height
        let base = (490, 0, 1421, 1080);
        set(1.0, 0.5, 0.5);
        assert_eq!(apply(base), base);
        // Filling the width: 2400 / 1421 times bigger, centred
        fill();
        let (x, y, w, h) = apply(base);
        assert!((w - 2400).abs() <= 1 && x.abs() <= 1, "{:?}", (x, y, w, h));
        assert!((y + h / 2 - 540).abs() <= 1);
        // Dragging down as far as it goes shows the top, and no further
        change(1.0, 0.0, 0.0, 0.0, 5000.0);
        assert_eq!(apply(base).1, 0);
        // Pinching in past 1 stops at the whole picture
        change(0.1, 1200.0, 540.0, 0.0, 0.0);
        assert_eq!(apply(base), base);
        // Pinching out around a point keeps that point of the picture under the fingers
        change(2.0, 1000.0, 300.0, 0.0, 0.0);
        let (x, y, w, h) = apply(base);
        let (gx, gy) = ((1000.0 - x as f32) / w as f32, (300.0 - y as f32) / h as f32);
        assert!((gx - (1000.0 - 490.0) / 1421.0).abs() < 0.002 && (gy - 300.0 / 1080.0).abs() < 0.002);
        // A zoom set before anything is drawn is kept for then
        STATE.lock().unwrap().base = (0, 0, 0, 0);
        set(2.0, 0.25, 0.75);
        assert_eq!(get(), (2.0, 0.25, 0.75));
        set(1.0, 0.5, 0.5);
    }
}
