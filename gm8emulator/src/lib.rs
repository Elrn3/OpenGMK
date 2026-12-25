//! The emulator as a library, so that other front ends (such as the Android app) can embed it.
//! The desktop executable is `main.rs`.

pub mod action;
pub mod asset;
pub mod devtest;
pub mod game;
pub mod gm82;
pub mod gms;
pub mod gml;
pub mod handleman;
pub mod imgui_key_utils;
pub mod imgui_utils;
pub mod input;
pub mod instance;
pub mod instancelist;
pub mod launch;
pub mod math;
pub mod numbermap;
pub mod pc;
pub mod render;
pub mod report;
pub mod tile;
pub mod types;
pub mod util;
pub mod zoom;
