//! gm82core.dll, GameMaker 8.2's core extension: maths, strings, the timer, and things about the window and the system.
//!
//! Adapted from gm82core (github.com/GM82Project/gm82core), copyright (c) 2019-2025 renex, under its zlib-style
//! licence; its timer is from High Resolution Timer 2, copyright (c) 2006 Kyle Smith, power_next, string_hex and
//! real_hex are by Lovey01, and the noise is Ken Perlin's "Improved Noise" (2002). The notices are in IWannaOpen's
//! docs/licences.md. This isn't the original: it was translated to Rust, and where the DLL changes the original
//! runner's memory or asks Windows, this does the same with this runner's own state.
//!
//! The DLL is C, so its functions are kept as C has them: `min` and `max` are macros, and `abs` is the one for whole
//! numbers, which cuts the fraction off.

use super::{find, int, max, min, path, real, reals, text};
use crate::{
    game::{Game, GameClock, SceneChange},
    gml::{self, datetime, Function, Value},
    report,
};
use std::{f64::consts::PI as M_PI, time::SystemTime};

pub struct State {
    /// Whether `__gm82core_checkstart` was called before: the extension can't start twice
    started: bool,
    /// The text `string_token_start` got, where the next token starts in it, and what separates them
    tokens: Vec<u8>,
    token_at: Option<usize>,
    separator: Vec<u8>,
    /// When the timer started, by the game's clock, and the last times `hrt_now` and `hrt_delta` gave
    timer_start: Option<u64>,
    time: u64,
    delta_from: u64,
    /// Whether the game "runs" a program (see `execute`)
    program_running: bool,
    /// Whether runtime errors are shown (error_set_enabled)
    pub show_errors: bool,
    /// Whether a change of room forgets which keys were pressed just before it (io_set_roomend_clear)
    pub clear_keys_between_rooms: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            started: false,
            tokens: Vec::new(),
            token_at: None,
            separator: Vec::new(),
            timer_start: None,
            time: 0,
            delta_from: 0,
            program_running: false,
            show_errors: true,
            clear_keys_between_rooms: true,
        }
    }
}

/// When the extension's version is from, as year, month and day in one number. A game's is taken to be from when the
/// newest of its functions was added (0 for one without any of these).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32);

impl Default for Version {
    /// The newest one, for a DLL a game loads itself
    fn default() -> Self {
        Self(u32::MAX)
    }
}

/// When functions were added, for the times where something changed
const ADDED: &[(&str, u32)] = &[
    ("range_collision", 2026_04_01),
    ("unclerp", 2025_12_22),
    ("angle_mean", 2025_08_22),
    ("pack_bools", 2025_08_05),
    ("lines_intersect", 2025_06_12),
    ("approach_angle_biased", 2025_06_06),
    ("lerp_angle", 2025_02_17),
    ("clerp2", 2024_12_19),
    ("smoothstep", 2024_09_07),
    ("angle_abs", 2023_09_18),
    ("box_distance", 2023_09_15),
    ("saturate", 2023_07_20),
    ("dot_product_normalised", 2023_06_21),
    ("date_get_current_timezone", 2023_02_25),
    ("file_get_timestamp", 2023_02_16),
    ("get_windows_version", 2022_11_17),
    ("roundto_unbiased", 2022_11_16),
    ("point_line_distance", 2022_10_04),
    ("io_set_roomend_clear", 2022_08_12),
    ("pivot_pos_x", 2022_05_17),
    ("darctan2", 2022_05_07),
    ("get_ram_usage", 2022_05_04),
    ("lerp2", 2022_04_22),
    ("unlerp", 2022_03_31),
    ("color_reverse", 2022_02_13),
    ("string_token_start", 2021_08_17),
];

impl Version {
    pub fn of(functions: &[Vec<u8>]) -> Self {
        let has = |name: &str| functions.iter().any(|function| function.as_slice() == name.as_bytes());
        Self(ADDED.iter().find(|(name, _)| has(name)).map_or(0, |&(_, added)| added))
    }

    fn before(self, date: u32) -> bool {
        self.0 < date
    }
}

pub fn lookup(sym: &str, version: Version) -> Option<Function> {
    // Functions that were different in older versions
    let older = match sym {
        // The angle went in as degrees and came out as radians
        "darccos" if version.before(2022_05_07) => Some(reals!(|ang| (ang / 180.0 * M_PI).acos())),
        "darcsin" if version.before(2022_05_07) => Some(reals!(|ang| (ang / 180.0 * M_PI).asin())),
        "darctan" if version.before(2022_05_07) => Some(reals!(|ang| (ang / 180.0 * M_PI).atan())),
        "lengthdir_zy" if version.before(2022_02_07) => {
            Some(reals!(|len, dir, dirz| -len * dsin(dirz) * dcos(dir)))
        },
        "point_in_triangle" if version.before(2022_05_17) => {
            Some(reals!(|x0, y0, x1, y1, x2, y2, x3, y3| triangle_is_clockwise(x0, y0, x1, y1, x3, y3) == 0.0
                && triangle_is_clockwise(x1, y1, x2, y2, x3, y3) == 0.0
                && triangle_is_clockwise(x2, y2, x0, y0, x3, y3) == 0.0))
        },
        "approach_angle" | "inch_angle" if version.before(2022_05_17) => Some(reals!(|ang1, ang2, step| {
            let d = (ang2 - ang1 + 540.0) % 360.0 - 180.0;
            if d > 0.0 { (ang1 + min(d, step)) % 360.0 } else { 360.0 - (360.0 - (ang1 + max(-step, d))) % 360.0 }
        })),
        "angle_difference" if version.before(2022_08_12) => {
            Some(reals!(|ang1, ang2| (ang2 - ang1 + 540.0) % 360.0 - 180.0))
        },
        // It was off by half a turn
        "point_direction_pitch" if version.before(2023_06_21) => Some(reals!(|x1, y1, z1, x2, y2, z2| {
            let (x, y) = (pointdis(x1, y1, x2, y2), z2);
            modwrap((z1 - y).atan2(0.0 - x) * 180.0 / M_PI, 0.0, 360.0)
        })),
        // It didn't sort the corners
        "rectangle_in_rectangle" if version.before(2025_02_17) => Some(reals!(
            |ax1, ay1, ax2, ay2, bx1, by1, bx2, by2| rectangles(ax1, ay1, ax2, ay2, bx1, by1, bx2, by2)
        )),
        // It went wrong where toB is less than toA
        "clerp2" if version.before(2025_02_17) => Some(reals!(|from_a, from_b, to_a, to_b, value| {
            max(to_a, min(to_b, ((value - from_a) / (from_b - from_a)) * (to_b - to_a) + to_a))
        })),
        // It gave the window's handle, and the GML compared it with the game's own
        "get_foreground_window" if version.before(2022_11_16) => Some(Function::Volatile(|game, _| {
            game.window_handle(&[])
        })),
        _ => None,
    };
    older.or_else(|| calculation(sym)).or_else(|| engine(sym))
}

/// The functions that only calculate
fn calculation(sym: &str) -> Option<Function> {
    Some(match sym {
        "modwrap" => reals!(|val, minv, maxv| modwrap(val, minv, maxv)),
        "lerp2" => {
            reals!(|from_a, from_b, to_a, to_b, value| ((value - from_a) / (from_b - from_a)) * (to_b - to_a) + to_a)
        },
        "clerp2" => reals!(|from_a, from_b, to_a, to_b, value| {
            min(1.0, max(0.0, (value - from_a) / (from_b - from_a))) * (to_b - to_a) + to_a
        }),
        "unlerp" => reals!(|a, b, val| (val - a) / (b - a)),
        "unclerp" => reals!(|a, b, val| max(0.0, min(1.0, (val - a) / (b - a)))),
        "esign" => reals!(|x, def| if x == 0.0 {
            def
        } else if x > 0.0 {
            1.0
        } else {
            -1.0
        }),
        "saturate" => reals!(|val| saturate(val)),
        "smoothstep" => reals!(|minv, maxv, value| {
            let t = saturate((value - minv) / (maxv - minv));
            t * t * (3.0 - 2.0 * t)
        }),
        "approach" | "inch" => reals!(|val, go, step| approach(val, go, step)),
        "lerproach" => {
            reals!(|val, go, lerpamt, appamt| approach((val * (1.0 - lerpamt)) + (go * lerpamt), go, appamt))
        },
        "round_unbiased" => reals!(|val| (val + 0.5).floor()),
        "roundto" => reals!(|val, to| (val / to).round() * to),
        "roundto_unbiased" => reals!(|val, to| (val / to + 0.5).floor() * to),
        "floorto" => reals!(|val, to| (val / to).floor() * to),
        "ceilto" => reals!(|val, to| (val / to).ceil() * to),
        "cosine" => reals!(|a, b, amount| {
            let mu = (1.0 - (amount * M_PI).cos()) / 2.0;
            a * (1.0 - mu) + b * mu
        }),

        "angle_difference" => reals!(|ang1, ang2| angle_difference(ang1, ang2)),
        "angle_mean" => reals!(|ang1, ang2| ang1 + 0.5 * angle_difference(ang1, ang2)),
        "approach_angle" | "inch_angle" => reals!(|ang1, ang2, step| approach_angle(ang1, ang2, step)),
        "approach_angle_biased" => reals!(|ang1, ang2, step, bias| {
            let d = (ang2 - ang1 + 540.0) % 360.0 - 180.0;
            if abs(abs(d) - 180.0) < abs(bias) {
                modwrap(ang1 + min(abs(d), step) * signnum(bias), 0.0, 360.0)
            } else {
                approach_angle(ang1, ang2, step)
            }
        }),
        "lerp_angle" => reals!(|from, to, amount| from + angle_difference(from, to) * amount),
        "angle_abs" => reals!(|angle| abs(modwrap(angle + 540.0, 0.0, 360.0) - 180.0)),
        "angle_difference_3d" => {
            reals!(|x1, y1, z1, x2, y2, z2| normalized_3d(x1, y1, z1, x2, y2, z2).acos() * 180.0 / M_PI)
        },
        "darccos" => reals!(|ang| ang.acos() * 180.0 / M_PI),
        "darcsin" => reals!(|x| x.asin() * 180.0 / M_PI),
        "darctan" => reals!(|x| x.atan() * 180.0 / M_PI),
        "darctan2" => reals!(|y, x| y.atan2(x) * 180.0 / M_PI),
        "dcos" => reals!(|ang| dcos(ang)),
        "dsin" => reals!(|ang| dsin(ang)),
        "dtan" => reals!(|ang| (ang / 180.0 * M_PI).tan()),
        "secant" => reals!(|ang| 1.0 / ang.cos()),
        "dsecant" => reals!(|ang| dsecant(ang)),
        "box_distance" => reals!(|length, angle| dsecant(45.0 - abs(45.0 - angle % 90.0)) * length),

        "range_collision" => reals!(|a1, a2, b1, b2| max(a1, a2) > min(b1, b2) && max(b1, b2) > min(a1, a2)),
        "in_range" => reals!(|val, vmin, vmax| val >= vmin && val <= vmax),
        "triangle_is_clockwise" => {
            reals!(|x0, y0, x1, y1, x2, y2| triangle_is_clockwise(x0, y0, x1, y1, x2, y2))
        },
        "lengthdir_zx" => reals!(|len, dir, dirz| len * dcos(dirz) * dcos(dir)),
        "lengthdir_zy" => reals!(|len, dir, dirz| -len * dcos(dirz) * dsin(dir)),
        "lengthdir_zz" => reals!(|len, _dir, dirz| -len * dsin(dirz)),
        "point_direction_pitch" => {
            reals!(|x1, y1, z1, x2, y2, z2| pointdir(0.0, z1, pointdis(x1, y1, x2, y2), z2))
        },
        "pivot_pos_x" => reals!(|px, py, dir| px * dcos(dir) + py * dcos(dir - 90.0)),
        "pivot_pos_y" => reals!(|px, py, dir| -px * dsin(dir) + -py * dsin(dir - 90.0)),
        "point_in_circle" => reals!(|px, py, x1, y1, r| pointdis(px, py, x1, y1) < r),
        "circle_in_circle" => reals!(|ax, ay, ar, bx, by, br| pointdis(ax, ay, bx, by) < ar + br),
        "rectangle_in_circle" => reals!(|x1, y1, x2, y2, cx, cy, cr| {
            let nearest = |c: f64, from: f64, to: f64| {
                if c < from {
                    from
                } else if c > to {
                    to
                } else {
                    c
                }
            };
            pointdis(nearest(cx, x1, x2), nearest(cy, y1, y2), cx, cy) < cr
        }),
        "point_in_rectangle" => reals!(|px, py, x1, y1, x2, y2| px >= x1 && px < x2 && py >= y1 && py < y2),
        "rectangle_in_rectangle" => reals!(|ax1, ay1, ax2, ay2, bx1, by1, bx2, by2| {
            let sorted = |a: f64, b: f64| if a > b { (b, a) } else { (a, b) };
            let ((ax1, ax2), (ay1, ay2)) = (sorted(ax1, ax2), sorted(ay1, ay2));
            let ((bx1, bx2), (by1, by2)) = (sorted(bx1, bx2), sorted(by1, by2));
            rectangles(ax1, ay1, ax2, ay2, bx1, by1, bx2, by2)
        }),
        "point_in_triangle" => reals!(|x0, y0, x1, y1, x2, y2, x3, y3| {
            let a = signnum((x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0));
            let b = signnum((x2 - x0) * (y3 - y0) - (x3 - x0) * (y2 - y0));
            let c = signnum((x3 - x0) * (y1 - y0) - (x1 - x0) * (y3 - y0));
            a == b && b == c
        }),
        "point_line_lerp" => reals!(|px, py, x1, y1, x2, y2, segment| line_lerp(px, py, x1, y1, x2, y2, segment)),
        "point_line_distance" => reals!(|px, py, x1, y1, x2, y2, segment| {
            let t = line_lerp(px, py, x1, y1, x2, y2, segment);
            pointdis(x1 + t * (x2 - x1), y1 + t * (y2 - y1), px, py)
        }),
        "lines_intersect" => reals!(|x1, y1, x2, y2, x3, y3, x4, y4, segment| {
            let (ux, uy, vx, vy, wx, wy) = (x2 - x1, y2 - y1, x4 - x3, y4 - y3, x1 - x3, y1 - y3);
            let ud = vy * ux - vx * uy;
            let mut ua = 0.0;
            if ud != 0.0 {
                ua = (vx * wy - vy * wx) / ud;
                if segment >= 0.5 {
                    let ub = (ux * wy - uy * wx) / ud;
                    if ua < 0.0 || ua > 1.0 || ub < 0.0 || ub > 1.0 {
                        ua = 0.0;
                    }
                }
            }
            ua
        }),
        "dot_product_3d_normalized" | "dot_product_3d_normalised" => {
            reals!(|x1, y1, z1, x2, y2, z2| normalized_3d(x1, y1, z1, x2, y2, z2))
        },
        "dot_product_normalized" | "dot_product_normalised" => reals!(|x1, y1, x2, y2| {
            let (a, b) = (pointdis(0.0, 0.0, x1, y1), pointdis(0.0, 0.0, x2, y2));
            if a * b == 0.0 { 1.0 } else { (x1 / a) * (x2 / b) + (y1 / a) * (y2 / b) }
        }),

        "pack_bools" => reals!(|b7, b6, b5, b4, b3, b2, b1, b0| {
            [b7, b6, b5, b4, b3, b2, b1, b0].iter().fold(0, |byte, &bit| byte << 1 | (bit >= 0.5) as i32)
        }),
        // The bit itself, not 1
        "unpack_bool" => reals!(|pbool, which| {
            let which = int(which) as u8;
            if which < 32 { (int(pbool) as u8 as i32) & (1i32 << which) } else { 0 }
        }),
        "power_next" => reals!(|x| {
            let v = x.to_bits();
            f64::from_bits(v.wrapping_add(0x000f_ffff_ffff_ffff) & 0x7ff0_0000_0000_0000 & !((v as i64 >> 63) as u64))
        }),
        "perlin_noise" => reals!(|x, y, z| perlin_noise(x, y, z)),
        "color_reverse" | "rgb_to_bgr" => reals!(|color| {
            let col = int(color.round());
            ((col & 0xff) << 16) + (col & 0xff00) + ((col & 0xff0000) >> 16)
        }),
        "color_inverse" => reals!(|color| 0xffffffi32.wrapping_sub(int(color.round()))),

        "string_hex" => Function::Pure(|args| {
            Ok(format!("{:X}", whole(real(args, 0))).into())
        }),
        "real_hex" => Function::Pure(|args| {
            let digit = |b: &u8| (*b as char).to_digit(16).unwrap_or(0) as u64;
            Ok(text(args, 0).iter().fold(0u64, |value, b| value << 4 | digit(b)).into())
        }),

        "__gm82core_dllcheck" => reals!(|| 820.0),
        // The window: it's always in front and neither made large nor small, and what the game would do to it is up to
        // the front end
        "get_foreground_window" => reals!(|| 1.0),
        "window_set_close_enabled" => reals!(|_enabled| 1.0),
        "get_window_col" => reals!(|| 0xffffff),
        // Windows 10, as its own version functions and the older one here say
        "get_windows_version" => reals!(|| 10.0),
        "win_ver" => reals!(|| 8.0),
        "get_battery_level"
        | "get_battery_status"
        | "get_capslock"
        | "get_scrolllock"
        | "window_restore"
        | "window_set_dpiaware"
        | "__gm82core_getmaximized"
        | "__gm82core_getminimized"
        | "__gm82core_setmaximized"
        | "__gm82core_setminimized"
        | "__gm82core_cleardepth" => reals!(|| 0.0),
        "__gm82core_set_foreground"
        | "set_dll_loaddir"
        | "window_minimize"
        | "window_set_fixed"
        | "window_exists"
        | "process_exists"
        | "__gm82core_addfonttemp"
        | "__gm82core_remfonttemp" => reals!(|_a| 0.0),
        "__gm82core_setfullscreen" => reals!(|_hz| 1.0),
        "get_cpu_usage" => reals!(|| 10.0),
        "get_ram_usage" => reals!(|| 200.0 * 1048576.0),
        _ => return None,
    })
}

/// The functions that ask or change something
fn engine(sym: &str) -> Option<Function> {
    let function: fn(&mut Game, &[Value]) -> gml::Result<Value> = match sym {
        "__gm82core_checkstart" => |game, _| Ok((!std::mem::replace(&mut game.gm82.core.started, true)).into()),

        // The timer, in microseconds
        "__hrt_init" | "hrt_init" => |game, _| {
            game.gm82.core.delta_from = now(game);
            Ok(1.0.into())
        },
        "hrt_now" => |game, _| Ok(now(game).into()),
        "hrt_delta" => |game, _| {
            let now = now(game);
            let from = std::mem::replace(&mut game.gm82.core.delta_from, now);
            Ok(now.saturating_sub(from).into())
        },
        "sleep_ext" => |game, args| {
            let ms = real(args, 0);
            game.sleep(&[Value::from(if ms > 0.0 { int(ms) } else { 0 })])
        },

        // Strings
        "string_token_start" => |game, args| {
            let state = &mut game.gm82.core;
            let separator = text(args, 1);
            state.separator = separator[..separator.len().min(255)].to_vec();
            state.tokens = text(args, 0).to_vec();
            state.token_at = Some(0);
            // How many there are: one at the very end of the text isn't counted
            let (tokens, separator) = (&state.tokens, &state.separator);
            let (mut count, mut at) = (1i32, 0);
            while let Some(found) = find(&tokens[at..], separator).filter(|f| at + f + separator.len() < tokens.len()) {
                count += 1;
                at += found + separator.len();
            }
            Ok(count.into())
        },
        "string_token_next" => |game, _| Ok(next_token(game).unwrap_or_default().into()),
        "string_token_real" => |game, _| Ok(next_token(game).map_or(0.0, |token| strtod(&token)).into()),

        // The window's picture. Later versions have this in the Direct3D extensions (see dx.rs).
        "resize_backbuffer" => |game, args| {
            let size = |i: usize| u32::try_from(int(real(args, i))).unwrap_or(0);
            game.resize_back_buffer(size(0), size(1));
            Ok(0.0.into())
        },

        // Files
        "file_size" => |game, args| {
            let file = std::fs::metadata(path(game, args, 0));
            Ok(file.map_or(-1.0, |file| if file.is_dir() { 0.0 } else { file.len() as f64 }).into())
        },
        "file_create" => |game, args| {
            Ok(std::fs::OpenOptions::new().append(true).create(true).open(path(game, args, 0)).is_ok().into())
        },
        "file_get_timestamp" => |game, args| {
            let path = path(game, args, 0);
            let date = std::fs::metadata(&path).and_then(|file| file.modified()).map_or(-1.0, date);
            let id = path.bytes().fold(5381i64, |sum, b| sum.wrapping_mul(33).wrapping_add(b.into()));
            Ok(report::live("file_get_timestamp", id, date).into())
        },
        // Windows makes short names of long ones here (8 letters, a dot and 3 letters), but both work
        "__gm82core_shortfn" => |_, args| Ok(text(args, 0).into()),
        "set_working_directory" => |game, args| {
            if let Err(e) = std::env::set_current_dir(path(game, args, 0)) {
                eprintln!("set_working_directory: {}", e);
            }
            Ok(0.0.into())
        },
        "include_file_count" => |game, _| Ok(game.included_files.len().into()),
        "include_file_exists" => |game, args| Ok(included(game, text(args, 0)).is_some().into()),
        "include_file_name" => |game, args| {
            let index = usize::try_from(int(real(args, 0))).unwrap_or(usize::MAX);
            let name = game.included_files.get(index).map(|file| file.name.clone()).unwrap_or_default();
            Ok(name.into())
        },
        "include_file_size" => |game, args| {
            Ok(included(game, text(args, 0)).and_then(|file| file.data.as_ref()).map_or(0, |data| data.len()).into())
        },
        "include_file_get_string" => |game, args| {
            let data = included(game, text(args, 0)).and_then(|file| file.data.as_deref()).unwrap_or_default();
            Ok(data[..data.iter().position(|&b| b == 0).unwrap_or(data.len())].into())
        },
        // The file's data goes to an address, which is a buffer's that the extension has made large enough
        "__gm82core_include_file_get_buffer" => |game, args| {
            let data = included(game, text(args, 0)).and_then(|file| file.data.as_deref()).map(<[u8]>::to_vec);
            let Some(data) = data else { return Ok(0.0.into()) };
            let memory = game.gm82.buffers.at_mut(real(args, 1), data.len());
            Ok(memory.map(|memory| memory.copy_from_slice(&data)).is_some().into())
        },

        // The registry, which is a stand-in here (see game/registry.rs)
        "__registry_read_dword" => |_, args| {
            let (key, name) = (text(args, 0), text(args, 1));
            let exists = crate::game::registry::exists(Some(0), key, name);
            Ok(if exists { int(crate::game::registry::read_real(Some(0), key, name)) } else { -4 }.into())
        },
        "__registry_read_sz" => |_, args| {
            let (key, name) = (text(args, 0), text(args, 1));
            if crate::game::registry::exists(Some(0), key, name) {
                Ok(crate::game::registry::read_string(Some(0), key, name).into())
            } else {
                Ok("<undefined>".into())
            }
        },
        "__registry_write_dword" => |_, args| {
            let value = int(real(args, 2));
            crate::game::registry::write_real(Some(0), text(args, 0), text(args, 1), value.into());
            Ok(value.into())
        },

        // The system
        "io_get_language" | "get_system_language" | "get_system_region" => {
            |_, _| Ok(language().into())
        },
        "date_get_current_timezone" => |_, _| {
            let hours = datetime::local_offset().whole_minutes() / 60;
            Ok(report::live("time zone", 0, hours.into()).into())
        },
        // Other programs can't be run: it's as if they started and ended at once, with nothing to say
        "__gm82core_execute_program_silent" => |game, _| {
            let running = std::mem::replace(&mut game.gm82.core.program_running, true);
            Ok(if running { 75.0 } else { 0.0 }.into())
        },
        "__gm82core_execute_program_silent_exitcode" => |game, _| {
            let running = std::mem::replace(&mut game.gm82.core.program_running, false);
            Ok(if running { 1.0 } else { 75.0 }.into())
        },
        "__gm82core_execute_program_silent_async" => |_, _| Ok(0.0.into()),

        // The runner itself
        "error_is_enabled" => |game, _| Ok(game.gm82.core.show_errors.into()),
        "error_set_enabled" => |game, args| {
            game.gm82.core.show_errors = real(args, 0) > 0.5;
            Ok(0.0.into())
        },
        "io_set_roomend_clear" => |game, args| {
            game.gm82.core.clear_keys_between_rooms = real(args, 0) >= 0.5;
            Ok(0.0.into())
        },
        "game_get_state" => |game, _| {
            Ok(match game.scene_change {
                None => -1,
                Some(SceneChange::Room(room)) => room,
                Some(SceneChange::End) => -100,
                Some(SceneChange::Restart) => -200,
                Some(SceneChange::Load(_)) => -300,
            }
            .into())
        },
        "room_goto_cancel" => |game, _| {
            game.scene_change = None;
            Ok(0.0.into())
        },
        // They call functions inside the original runner by their address
        "internal_call_real0" | "internal_call_real1r" | "internal_call_real2rr" | "internal_call_real3rrr" => {
            |_, _| Ok(0.0.into())
        },
        "internal_call_string0" | "internal_call_string1s" | "internal_call_string1r" => |_, _| Ok("".into()),
        _ => return None,
    };
    Some(Function::Engine(function))
}

/// The timer: microseconds since a while before the game started (Windows counts from when it started), which never go
/// back. In the app and in replays of bug reports the clock stands still within a frame (see report.rs), so there it
/// goes on by one with each look at it: a game that waits for a time to come would wait forever otherwise.
pub(super) fn now(game: &mut Game) -> u64 {
    let clock = match &game.clock {
        GameClock::SpoofedNanos(t) => (*t / 1000) as u64,
        GameClock::StartupEpoch(start) => start.elapsed().as_micros() as u64,
    };
    let state = &mut game.gm82.core;
    let since_start = clock.saturating_sub(*state.timer_start.get_or_insert(clock));
    state.time = (since_start + 60_000_000).max(state.time + 1);
    state.time
}

/// The next part of the text string_token_start got, or None after the last one
fn next_token(game: &mut Game) -> Option<Vec<u8>> {
    let state = &mut game.gm82.core;
    let start = state.token_at?;
    if state.separator.is_empty() {
        // C finds an empty separator right where it looks
        return Some(Vec::new())
    }
    let found = find(&state.tokens[start..], &state.separator).map(|found| start + found);
    state.token_at = found.map(|found| found + state.separator.len());
    Some(state.tokens[start..found.unwrap_or(state.tokens.len())].to_vec())
}

fn included<'a>(game: &'a Game, name: &[u8]) -> Option<&'a crate::game::includedfile::IncludedFile> {
    let name = game.decode_str(name);
    game.included_files.iter().find(|file| file.name.as_str() == &*name)
}

/// A file's time as GameMaker's dates: days since the end of 1899, in local time
fn date(time: SystemTime) -> f64 {
    let unix = match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(after) => after.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    };
    // Windows counts tenths of a microsecond since 1601
    let windows = unix / 100 + 116_444_736_000_000_000 + i128::from(datetime::local_offset().whole_seconds()) * 10_000_000;
    windows as f64 / 864_000_000_000.0 - 109205.0
}

/// `system_language`, or the one a bug report was made in
pub fn language() -> u32 {
    report::live("language", 0, system_language().into()) as u32
}

/// The language of the system as Windows numbers them (1041 is Japanese, 1033 English). A front end on another system
/// sets it with `set_language`.
fn system_language() -> u32 {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetUserDefaultUILanguage() -> u16;
        }
        unsafe { GetUserDefaultUILanguage() }.into()
    }
    #[cfg(not(windows))]
    LANGUAGE.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(not(windows))]
static LANGUAGE: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1033);

/// Tells what language the system is in, by its tag ("ja", "en-US", "zh-Hant-TW")
pub fn set_language(tag: &str) {
    let mut parts = tag.split(|c: char| !c.is_ascii_alphabetic());
    let _number = match parts.next().unwrap_or("") {
        "ja" => 1041,
        "de" => 1031,
        "es" => 3082,
        "fr" => 1036,
        "it" => 1040,
        "ko" => 1042,
        "nl" => 1043,
        "pl" => 1045,
        "pt" => 1046,
        "ru" => 1049,
        "zh" if parts.any(|part| matches!(part, "Hant" | "TW" | "HK" | "MO")) => 1028,
        "zh" => 2052,
        _ => 1033,
    };
    #[cfg(not(windows))]
    LANGUAGE.store(_number, std::sync::atomic::Ordering::Relaxed);
}

/// C's `(unsigned long long)x`
fn whole(x: f64) -> u64 {
    if x < 0.0 { x as i64 as u64 } else { x as u64 }
}

/// C's strtod: the number at the start of a text, or 0
fn strtod(text: &[u8]) -> f64 {
    let text = &text[text.iter().take_while(|b| b.is_ascii_whitespace()).count()..];
    let digits = |from: usize| text[from.min(text.len())..].iter().take_while(|b| b.is_ascii_digit()).count();
    let mut end = usize::from(matches!(text.first(), Some(b'+' | b'-')));
    let whole = digits(end);
    end += whole;
    let mut fraction = 0;
    if text.get(end) == Some(&b'.') {
        fraction = digits(end + 1);
        if whole + fraction > 0 {
            end += 1 + fraction;
        }
    }
    if whole + fraction == 0 {
        return 0.0
    }
    if let Some(b'e' | b'E') = text.get(end) {
        let sign = usize::from(matches!(text.get(end + 1), Some(b'+' | b'-')));
        let exponent = digits(end + 1 + sign);
        if exponent > 0 {
            end += 1 + sign + exponent;
        }
    }
    std::str::from_utf8(&text[..end]).ok().and_then(|number| number.parse().ok()).unwrap_or(0.0)
}

/// C's abs, which is for whole numbers
fn abs(x: f64) -> f64 {
    int(x).wrapping_abs().into()
}

fn signnum(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        x
    }
}

fn modwrap(val: f64, minv: f64, maxv: f64) -> f64 {
    let f = val - minv;
    let w = maxv - minv;
    f - (f / w).floor() * w + minv
}

fn saturate(val: f64) -> f64 {
    max(0.0, min(val, 1.0))
}

fn approach(val: f64, go: f64, step: f64) -> f64 {
    if val < go { min(go, val + step) } else { max(go, val - step) }
}

fn angle_difference(ang1: f64, ang2: f64) -> f64 {
    modwrap(ang2 - ang1 + 540.0, 0.0, 360.0) - 180.0
}

fn approach_angle(ang1: f64, ang2: f64, step: f64) -> f64 {
    let d = (ang2 - ang1 + 540.0) % 360.0 - 180.0;
    if d > 0.0 {
        (ang1 + min(d, step)) % 360.0
    } else {
        (360.0 - (360.0 - (ang1 + max(-step, d))) % 360.0) % 360.0
    }
}

fn dcos(ang: f64) -> f64 {
    (ang / 180.0 * M_PI).cos()
}

fn dsin(ang: f64) -> f64 {
    (ang / 180.0 * M_PI).sin()
}

fn dsecant(ang: f64) -> f64 {
    1.0 / dcos(ang)
}

fn pointdir(x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    modwrap((-(y2 - y1)).atan2(x2 - x1) * 180.0 / M_PI, 0.0, 360.0)
}

fn pointdis(x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    (x2 - x1).hypot(y2 - y1)
}

fn normalized_3d(x1: f64, y1: f64, z1: f64, x2: f64, y2: f64, z2: f64) -> f64 {
    let a = (x1 * x1 + y1 * y1 + z1 * z1).sqrt();
    let b = (x2 * x2 + y2 * y2 + z2 * z2).sqrt();
    if a * b == 0.0 { 1.0 } else { (x1 / a) * (x2 / b) + (y1 / a) * (y2 / b) + (z1 / a) * (z2 / b) }
}

fn triangle_is_clockwise(x0: f64, y0: f64, x1: f64, y1: f64, x2: f64, y2: f64) -> f64 {
    let clockwise = if x0 == x1 && y0 == y1 {
        false
    } else if x0 == x1 {
        (x2 < x1) ^ (y0 > y1)
    } else {
        let m = (y0 - y1) / (x0 - x1);
        (y2 > (m * x2 + y0 - m * x0)) ^ (x0 > x1)
    };
    if clockwise { 1.0 } else { 0.0 }
}

/// 1 if the first is inside the second, 2 if they overlap, 0 if they don't
#[allow(clippy::too_many_arguments)]
fn rectangles(ax1: f64, ay1: f64, ax2: f64, ay2: f64, bx1: f64, by1: f64, bx2: f64, by2: f64) -> i32 {
    if ax1 >= bx1 && ax2 <= bx2 && ay1 >= by1 && ay2 <= by2 {
        1
    } else if ax1 > bx2 || ax2 < bx1 || ay1 > by2 || ay2 < by1 {
        0
    } else {
        2
    }
}

/// How far along a line the nearest place to a point is (from GMLscripts.com, as the extension says)
fn line_lerp(px: f64, py: f64, x1: f64, y1: f64, x2: f64, y2: f64, segment: f64) -> f64 {
    let (dx, dy) = (x2 - x1, y2 - y1);
    if dx == 0.0 && dy == 0.0 {
        return 0.0
    }
    let t = (dx * (px - x1) + dy * (py - y1)) / (dx * dx + dy * dy);
    if segment > 0.5 { min(max(t, 0.0), 1.0) } else { t }
}

/// Ken Perlin's "Improved Noise" (2002) from 0 to 1, as the extension has it
fn perlin_noise(x: f64, y: f64, z: f64) -> f64 {
    let p = |i: usize| PERMUTATION[i & 255] as usize;
    let fade = |t: f64| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let lerp = |t: f64, a: f64, b: f64| a + t * (b - a);
    let grad = |hash: usize, x: f64, y: f64, z: f64| {
        let h = hash & 15;
        let u = if h < 8 { x } else { y };
        let v = if h < 4 {
            y
        } else if h == 12 || h == 14 {
            x
        } else {
            z
        };
        (if h & 1 == 0 { u } else { -u }) + (if h & 2 == 0 { v } else { -v })
    };
    let cube = |t: f64| (int(t.floor()) & 255) as usize;
    let (cx, cy, cz) = (cube(x), cube(y), cube(z));
    let (x, y, z) = (x - x.floor(), y - y.floor(), z - z.floor());
    let (u, v, w) = (fade(x), fade(y), fade(z));
    // The table is there twice over, so that an index can go past its first 256 numbers
    let (a, b) = (p(cx) + cy, p(cx + 1) + cy);
    let (aa, ab) = (p(a) + cz, p(a + 1) + cz);
    let (ba, bb) = (p(b) + cz, p(b + 1) + cz);
    0.5 + 0.5
        * lerp(
            w,
            lerp(
                v,
                lerp(u, grad(p(aa), x, y, z), grad(p(ba), x - 1.0, y, z)),
                lerp(u, grad(p(ab), x, y - 1.0, z), grad(p(bb), x - 1.0, y - 1.0, z)),
            ),
            lerp(
                v,
                lerp(u, grad(p(aa + 1), x, y, z - 1.0), grad(p(ba + 1), x - 1.0, y, z - 1.0)),
                lerp(u, grad(p(ab + 1), x, y - 1.0, z - 1.0), grad(p(bb + 1), x - 1.0, y - 1.0, z - 1.0)),
            ),
        )
}

#[rustfmt::skip]
static PERMUTATION: [u8; 256] = [
    151, 160, 137, 91, 90, 15, 131, 13, 201, 95, 96, 53, 194, 233, 7, 225, 140, 36, 103, 30, 69, 142, 8, 99, 37, 240,
    21, 10, 23, 190, 6, 148, 247, 120, 234, 75, 0, 26, 197, 62, 94, 252, 219, 203, 117, 35, 11, 32, 57, 177, 33, 88,
    237, 149, 56, 87, 174, 20, 125, 136, 171, 168, 68, 175, 74, 165, 71, 134, 139, 48, 27, 166, 77, 146, 158, 231, 83,
    111, 229, 122, 60, 211, 133, 230, 220, 105, 92, 41, 55, 46, 245, 40, 244, 102, 143, 54, 65, 25, 63, 161, 1, 216,
    80, 73, 209, 76, 132, 187, 208, 89, 18, 169, 200, 196, 135, 130, 116, 188, 159, 86, 164, 100, 109, 198, 173, 186,
    3, 64, 52, 217, 226, 250, 124, 123, 5, 202, 38, 147, 118, 126, 255, 82, 85, 212, 207, 206, 59, 227, 47, 16, 58, 17,
    182, 189, 28, 42, 223, 183, 170, 213, 119, 248, 152, 2, 44, 154, 163, 70, 221, 153, 101, 155, 167, 43, 172, 9, 129,
    22, 39, 253, 19, 98, 108, 110, 79, 113, 224, 232, 178, 185, 112, 104, 218, 246, 97, 228, 251, 34, 242, 193, 238,
    210, 144, 12, 191, 179, 162, 241, 81, 51, 145, 235, 249, 14, 239, 107, 49, 192, 214, 31, 181, 199, 106, 157, 184,
    84, 204, 176, 115, 121, 50, 45, 127, 4, 150, 254, 138, 236, 205, 93, 222, 114, 67, 29, 24, 72, 243, 141, 128, 195,
    78, 66, 215, 61, 156, 180,
];

#[cfg(test)]
mod tests {
    use super::*;

    fn call(sym: &str, version: Version, args: &[f64]) -> f64 {
        let args: Vec<Value> = args.iter().map(|&x| x.into()).collect();
        match lookup(sym, version) {
            Some(Function::Pure(f)) => real(&[f(&args).unwrap()], 0),
            _ => panic!("{} isn't a calculation", sym),
        }
    }

    fn new(sym: &str, args: &[f64]) -> f64 {
        call(sym, Version::default(), args)
    }

    #[test]
    fn versions_are_told_by_their_functions() {
        let names = |list: &[&str]| list.iter().map(|name| name.as_bytes().to_vec()).collect::<Vec<_>>();
        assert!(Version::of(&names(&["dcos", "inch"])) == Version(0));
        assert!(Version::of(&names(&["dcos", "darctan2", "lerp2"])) == Version(2022_05_07));
        assert!(Version::of(&names(&["unclerp", "clerp2", "dcos"])) == Version(2025_12_22));
    }

    #[test]
    fn angles() {
        assert_eq!(new("angle_difference", &[350.0, 10.0]), 20.0);
        assert_eq!(new("angle_difference", &[10.0, 350.0]), -20.0);
        assert_eq!(new("approach_angle", &[350.0, 10.0, 5.0]), 355.0);
        assert_eq!(new("approach_angle", &[10.0, 350.0, 30.0]), 350.0);
        assert_eq!(new("angle_abs", &[190.7]), 169.0);
        assert!((new("darccos", &[0.0]) - 90.0).abs() < 1e-12);
        assert!((call("darccos", Version(2021_08_17), &[90.0]) - (M_PI / 2.0).acos()).is_nan());
        assert!((new("lengthdir_zy", &[2.0, 90.0, 0.0]) + 2.0).abs() < 1e-12);
    }

    #[test]
    fn numbers() {
        assert_eq!(new("approach", &[1.0, 5.0, 3.0]), 4.0);
        assert_eq!(new("approach", &[5.0, 1.0, 9.0]), 1.0);
        assert_eq!(new("modwrap", &[-1.0, 0.0, 10.0]), 9.0);
        assert_eq!(new("roundto", &[7.0, 5.0]), 5.0);
        assert_eq!(new("power_next", &[5.0]), 8.0);
        assert_eq!(new("power_next", &[8.0]), 8.0);
        assert_eq!(new("power_next", &[-3.0]), 0.0);
        assert_eq!(new("color_reverse", &[0x123456 as f64]), 0x563412 as f64);
        assert_eq!(new("pack_bools", &[1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0]), 131.0);
        assert_eq!(new("unpack_bool", &[131.0, 7.0]), 128.0);
        assert_eq!(new("clerp2", &[0.0, 10.0, 5.0, 1.0, 20.0]), 1.0);
        assert_eq!(new("perlin_noise", &[3.0, 4.0, 5.0]), 0.5);
        assert_eq!(strtod(b"  -12.5e1x"), -125.0);
        assert_eq!(strtod(b"abc"), 0.0);
        assert_eq!(strtod(b".5"), 0.5);
    }
}
