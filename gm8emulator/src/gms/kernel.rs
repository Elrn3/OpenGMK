//! Functions GameMaker: Studio 1.4 added to GM8's or changed, and the state they need (IWannaOpen).
//!
//! Everything else the games call is OpenGMK's own GM8 function of the same name (see vm.rs).

use super::{
    audio::Audio,
    formats::{self, Json},
    shaders,
    vm::{error, Array, Var},
};
use gmsdata::GmsData;
use std::rc::Rc;
use crate::{
    game::Game,
    math::Real,
    report,
    types::Colour,
    gml::{self, ev, mappings, Context, Value},
};

#[derive(Clone, Copy)]
pub struct Function(pub fn(&mut Game, &mut Context, Vec<Var>) -> gml::Result<Var>);

/// GameMaker: Studio state that OpenGMK doesn't have
#[derive(Default)]
pub struct State {
    /// Set by display_set_gui_size. Otherwise the GUI layer is as big as the window.
    pub gui_size: Option<(f64, f64)>,
    /// application_surface_draw_enable(false): the game draws the application surface itself
    pub app_surface_hidden: bool,
    /// The application surface, which the room is drawn on
    pub app_surface: Option<i32>,
    /// The surfaces drawn on before the current one (-1 for the application surface or the window), which
    /// surface_reset_target goes back to
    pub targets: Vec<i32>,
    pub phase: Phase,
    /// The renderer's copies of the game's shaders, by shader index, made the first time each is used (None if it
    /// can't be compiled)
    pub shaders: std::collections::HashMap<usize, Option<usize>>,
    /// Buffers (see buffer.rs), by index
    pub buffers: Vec<Option<super::buffer::Buffer>>,
    /// What keyboard_key_press (true) and keyboard_key_release (false) did this frame, in that order. The real runner
    /// presses and lets go of keys through Windows (keybd_event), so they come in the next frame, as keys on the
    /// keyboard do (see input.rs). Windows can be slow to send them on, by a frame or so, when a frame takes long or
    /// writes files: then they come a frame later in the real runner, but always in the next one here
    /// (gmsref/reference.txt).
    pub key_messages: Vec<(bool, u8)>,
    /// Whether each sprite's mask is precise. The others collide with their bounding box alone (see game.rs).
    pub precise_sprites: Vec<bool>,
    /// The open ini file (see ini.rs)
    pub ini: Option<super::ini::Ini>,
    /// Maps and lists read from what this player wrote before its formats matched the real runner's (see ds.rs)
    pub legacy_maps: std::collections::HashSet<i32>,
    pub legacy_lists: std::collections::HashSet<i32>,
    /// Values in maps and lists marked as a ds_list or a ds_map, or as undefined (see ds.rs): by map, its marked keys;
    /// by list, a mark for each of its values. Maps and lists with nothing marked aren't here.
    pub map_marks: std::collections::HashMap<i32, Vec<(crate::gml::Value, super::ds::Mark)>>,
    pub list_marks: std::collections::HashMap<i32, Vec<super::ds::Mark>>,
    pub web: super::web::State,
    /// The slots of the queues that have had a value (see ds.rs)
    pub queue_slots: std::collections::HashMap<i32, super::ds::QueueSlots>,
}

/// What's being drawn
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Phase {
    #[default]
    Other,
    /// The room, on the application surface
    Room,
    /// The GUI layer (Draw GUI events), on the window
    Gui,
}

/// The GameMaker: Studio function with this name, if it's one that OpenGMK doesn't have the right one for
pub fn find(name: &str) -> Option<Function> {
    if let Some(function) =
        super::buffer::find(name).or_else(|| super::random::find(name)).or_else(|| super::maths::find(name))
            .or_else(|| super::strings::find(name))
            .or_else(|| super::collision::find(name))
            .or_else(|| super::colours::find(name))
            .or_else(|| super::actions::find(name))
            .or_else(|| super::ds::find(name))
            .or_else(|| super::ini::find(name))
            .or_else(|| super::web::find(name))
    {
        return Some(function)
    }
    Some(Function(match name {
        // Variables by name: GameMaker: Studio keeps its own variables apart from OpenGMK's
        "variable_global_exists" => variable_global_exists,
        "variable_global_get" => variable_global_get,
        "variable_global_set" => variable_global_set,
        "variable_instance_exists" => variable_instance_exists,
        "variable_instance_get" => variable_instance_get,
        "variable_instance_set" => variable_instance_set,
        "ds_exists" => ds_exists,
        "script_execute" => script_execute,
        "is_undefined" => is_undefined,
        "is_real" => is_real,
        "is_string" => is_string,
        "is_array" => is_array,
        "array_length_1d" => array_length_1d,
        "array_length_2d" => array_length_2d,
        "array_height_2d" => array_height_2d,
        "string" => string,
        "asset_get_index" => asset_get_index,
        "application_surface_draw_enable" => application_surface_draw_enable,
        "display_set_gui_size" => display_set_gui_size,
        "display_get_gui_width" => display_get_gui_width,
        "display_get_gui_height" => display_get_gui_height,
        "json_encode" => json_encode,
        "json_decode" => json_decode,
        "base64_encode" => base64_encode,
        "base64_decode" => base64_decode,
        "md5_string_unicode" => md5_string_unicode,
        "md5_string_utf8" => md5_string_utf8,
        "ds_map_secure_save" => ds_map_secure_save,
        "ds_map_secure_load" => ds_map_secure_load,
        "action_set_relative" => action_set_relative,

        // Added during GameMaker: Studio 1.4's life
        "instance_destroy" => instance_destroy,
        "array_create" => array_create,
        "array_copy" => array_copy,
        "array_set" => array_set,
        "array_set_2D" => array_set_2d,
        "array_get" => array_get,
        "array_get_2D" => array_get_2d,
        "angle_difference" => angle_difference,
        "get_timer" => get_timer,
        "point_in_rectangle" => point_in_rectangle,
        "point_in_circle" => point_in_circle,
        "rectangle_in_rectangle" => rectangle_in_rectangle,
        "int64" => int64,
        "dsin" => dsin,
        "dcos" => dcos,
        "dtan" => dtan,
        "darcsin" => darcsin,
        "darccos" => darccos,
        "darctan" => darctan,
        "darctan2" => darctan2,
        "tile_get_count" => tile_get_count,
        "tile_get_id" => tile_get_id,
        "tile_get_ids" => tile_get_ids,
        "tile_get_ids_at_depth" => tile_get_ids_at_depth,
        "draw_set_color_write_enable" | "draw_set_colour_write_enable" => draw_set_colour_write_enable,

        // The mouse is device 0 (there are no others: touches work as the mouse)
        "device_mouse_check_button" => device_mouse_check_button,
        "device_mouse_check_button_pressed" => device_mouse_check_button_pressed,
        "device_mouse_check_button_released" => device_mouse_check_button_released,
        "device_mouse_x" => device_mouse_x,
        "window_view_mouse_get_x" => window_view_mouse_get_x,
        "window_view_mouse_get_y" => window_view_mouse_get_y,
        "display_mouse_get_x" => display_mouse_get_x,
        "display_mouse_get_y" => display_mouse_get_y,
        "device_mouse_y" => device_mouse_y,

        // Files are in the game's folder, as in GM8, but writing one makes the folders it's in
        "file_text_open_write" => file_text_open_write,
        "file_text_open_append" => file_text_open_append,
        "file_bin_open" => file_bin_open,
        "file_copy" => file_copy,

        // path_scale is the instance's variable here
        "path_rescale" => path_rescale,

        // Drawing: surfaces and the application surface, and shaders (see gms/shaders.rs)
        "draw_enable_alphablend" => draw_enable_alphablend,
        "draw_roundrect_ext" => draw_roundrect_ext,
        "draw_roundrect_color_ext" | "draw_roundrect_colour_ext" => draw_roundrect_colour_ext,
        "surface_set_target" => surface_set_target,
        "surface_reset_target" => surface_reset_target,
        "surface_getpixel_ext" => surface_getpixel_ext,
        "draw_getpixel_ext" => draw_getpixel_ext,
        "shader_set" => shader_set,
        "shader_reset" => shader_reset,
        "shader_get_uniform" | "shader_get_sampler_index" => shader_get_uniform,
        "shader_set_uniform_f" | "shader_set_uniform_i" => shader_set_uniform,
        "shader_set_uniform_f_array" | "shader_set_uniform_i_array" => shader_set_uniform_array,
        "shader_is_compiled" => shader_is_compiled,
        "shaders_are_supported" => one,
        "texture_set_stage" => texture_set_stage,
        "shader_set_uniform_matrix" | "shader_set_uniform_matrix_array" | "shader_enable_corner_id" => nothing,

        // No gamepads
        "gamepad_is_supported" | "gamepad_is_connected" | "gamepad_get_device_count" | "gamepad_button_check"
        | "gamepad_button_check_pressed" | "gamepad_button_check_released" | "gamepad_axis_value"
        | "gamepad_button_value" => zero,
        "gamepad_get_description" => empty_string,

        // Audio (see audio.rs)
        "audio_play_sound" => audio_play_sound,
        "audio_play_sound_at" => audio_play_sound_at,
        "audio_stop_sound" => audio_stop_sound,
        "audio_pause_sound" => audio_pause_sound,
        "audio_resume_sound" => audio_resume_sound,
        "audio_stop_all" => audio_stop_all,
        "audio_pause_all" => audio_pause_all,
        "audio_resume_all" => audio_resume_all,
        "audio_is_playing" => audio_is_playing,
        "audio_is_paused" => audio_is_paused,
        "audio_sound_gain" => audio_sound_gain,
        "audio_sound_get_gain" => audio_sound_get_gain,
        "audio_master_gain" => audio_master_gain,
        "audio_sound_pitch" => audio_sound_pitch,
        "audio_sound_get_pitch" => audio_sound_get_pitch,
        "audio_sound_set_track_position" => audio_sound_set_track_position,
        "audio_sound_get_track_position" => audio_sound_get_track_position,
        "audio_sound_length" => audio_sound_length,
        "audio_create_stream" => audio_create_stream,
        "audio_destroy_stream" => audio_destroy_stream,
        "audio_get_type" => audio_get_type,
        "audio_exists" => audio_exists,
        "audio_channel_num" | "audio_falloff_set_model" | "audio_listener_position" | "audio_listener_orientation" => {
            nothing
        },
        // An extension's function that opens files and folders with Windows: it couldn't
        "execute_shell_simple_raw" => zero,

        // Audio groups: every sound is there from the start
        "audio_group_load" | "audio_group_is_loaded" => one,
        "audio_group_unload" => nothing,
        "audio_group_set_gain" => audio_group_set_gain,

        _ => return None,
    }))
}

/// Calls OpenGMK's function with this name
pub fn opengmk(game: &mut Game, context: &mut Context, name: &str, args: &[Var]) -> gml::Result<Var> {
    let function = mappings::FUNCTIONS.get(name).ok_or_else(|| gml::Error::UnknownFunction(name.into()))?;
    let values: Vec<Value> = args.iter().map(Var::to_value).collect();
    function.invoke(game, context, &values).map(|v| Var::from_value(&v))
}

/// GM8's path_scale
fn path_rescale(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    opengmk(game, context, "path_scale", &args)
}

fn nothing(_: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(0.0))
}

fn zero(_: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(0.0))
}

fn one(_: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(1.0))
}

fn empty_string(_: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::from(""))
}

fn script_execute(game: &mut Game, context: &mut Context, mut args: Vec<Var>) -> gml::Result<Var> {
    if args.is_empty() {
        return Err(error("script_execute needs a script".into()))
    }
    let script = args.remove(0).int()?;
    let program = game.gms_program()?;
    let code = usize::try_from(script)
        .ok()
        .and_then(|i| program.data.scripts.get(i))
        .and_then(Option::as_ref)
        .filter(|s| s.code >= 0)
        .map(|s| s.code as usize)
        .ok_or_else(|| error(format!("script {} doesn't exist", script)))?;
    game.gms_call(code, context, args)
}

fn is_undefined(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::from(matches!(args.first(), Some(Var::Undefined))))
}

fn is_real(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::from(matches!(args.first(), Some(Var::Real(_)))))
}

fn is_string(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::from(matches!(args.first(), Some(Var::Str(_)))))
}

fn is_array(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::from(matches!(args.first(), Some(Var::Array(_)))))
}

fn array_length_1d(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(match args.first() {
        Some(Var::Array(array)) => Var::Real(array.len(0) as f64),
        _ => Var::Real(0.0),
    })
}

fn array_length_2d(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(match (args.first(), args.get(1)) {
        (Some(Var::Array(array)), Some(row)) => Var::Real(array.len(row.int()?.max(0) as usize) as f64),
        _ => Var::Real(0.0),
    })
}

fn array_height_2d(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(match args.first() {
        Some(Var::Array(array)) => Var::Real(array.height() as f64),
        _ => Var::Real(0.0),
    })
}

fn string(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    match args.first() {
        Some(Var::Undefined) => Ok(Var::from("undefined")),
        Some(Var::Array(_)) => Ok(Var::from("array")),
        _ => opengmk(game, context, "string", &args),
    }
}

fn asset_get_index(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let name = match args.first() {
        Some(Var::Str(name)) => name.clone(),
        _ => return Ok(Var::Real(-1.0)),
    };
    let assets = &game.assets;
    macro_rules! search {
        ($($list: expr),*) => {
            $(
                if let Some(i) = $list.iter().position(|a| a.as_ref().map_or(false, |a| a.name.as_ref() == name.as_ref())) {
                    return Ok(Var::Real(i as f64))
                }
            )*
        };
    }
    search!(
        assets.objects,
        assets.sprites,
        assets.sounds,
        assets.backgrounds,
        assets.paths,
        assets.fonts,
        assets.timelines,
        assets.scripts,
        assets.rooms
    );
    Ok(Var::Real(-1.0))
}

/// The application surface, which the room is drawn on
pub fn application_surface(game: &mut Game) -> i32 {
    if let Some(surface) = game.gms.as_ref().and_then(|r| r.state.app_surface) {
        if game.surfaces.get(surface).is_some() {
            return surface
        }
    }
    let (width, height) = (game.unscaled_width.max(1), game.unscaled_height.max(1));
    let surface = game
        .surface_create(&[Value::from(width), Value::from(height)])
        .map(|v| i32::from(v))
        .unwrap_or(-1);
    if let Some(runner) = game.gms.as_mut() {
        runner.state.app_surface = Some(surface);
    }
    surface
}

/// Makes the application surface as big as the window again, if the window's size changed (in another room, say)
fn fit_application_surface(game: &mut Game) {
    let surface = application_surface(game);
    let (width, height) = (game.unscaled_width.max(1), game.unscaled_height.max(1));
    if game.surfaces.get(surface).map_or(false, |s| (s.width, s.height) != (width, height)) {
        let _ = game.surface_free(&[Value::from(surface)]);
        if let Some(runner) = game.gms.as_mut() {
            runner.state.app_surface = None;
        }
        application_surface(game);
    }
}

fn application_surface_draw_enable(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let enable = args.first().map_or(true, Var::truthy);
    if let Some(runner) = game.gms.as_mut() {
        runner.state.app_surface_hidden = !enable;
    }
    Ok(Var::Real(0.0))
}

fn display_set_gui_size(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let width = args.first().map_or(Ok(-1.0), Var::real)?;
    let height = args.get(1).map_or(Ok(-1.0), Var::real)?;
    if let Some(runner) = game.gms.as_mut() {
        // -1 goes back to the window's size
        runner.state.gui_size = if width > 0.0 && height > 0.0 { Some((width, height)) } else { None };
    }
    Ok(Var::Real(0.0))
}

/// The size of the GUI layer (the Draw GUI event's coordinates)
pub fn gui_size(game: &Game) -> (f64, f64) {
    game.gms
        .as_ref()
        .and_then(|r| r.state.gui_size)
        .unwrap_or((f64::from(game.unscaled_width), f64::from(game.unscaled_height)))
}

fn display_get_gui_width(game: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(gui_size(game).0))
}

fn display_get_gui_height(game: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(gui_size(game).1))
}
/// The Draw event's subtypes that GameMaker: Studio added: Draw GUI (with its Begin and End), Draw Begin and Draw End
/// (around each view's Draw events), and Pre Draw and Post Draw (before and after all the views)
const DRAW_GUI: u32 = 64;
pub const DRAW_BEGIN: u32 = 72;
pub const DRAW_END: u32 = 73;
const DRAW_GUI_BEGIN: u32 = 74;
const DRAW_GUI_END: u32 = 75;
pub const DRAW_PRE: u32 = 76;
pub const DRAW_POST: u32 = 77;

impl Game {
    /// Runs one of the Draw event's other subtypes for the visible instances that have it, deepest first
    pub fn gms_draw_event(&mut self, subtype: u32) -> gml::Result<()> {
        let holders = match self.event_holders[ev::DRAW].get(&subtype) {
            Some(holders) => holders.clone(),
            None => return Ok(()),
        };
        // only the instances there when it begins, in the order GameMaker: Studio keeps (see instancelist.rs)
        let mut iter = self.room.instance_list.iter_by_drawing_snapshot();
        while let Some(handle) = iter.next(&self.room.instance_list) {
            let instance = self.room.instance_list.get(handle);
            if instance.visible.get() && holders.borrow().contains(&instance.object_index.get()) {
                self.renderer.set_depth(instance.depth.get().into_inner() as f32);
                self.run_instance_event(ev::DRAW, subtype, handle, handle, None)?;
            }
        }
        Ok(())
    }

    /// Runs the Draw GUI events (Begin, then the event itself, then End), over everything the views drew. The GUI
    /// layer covers the whole window, in its own coordinates (see display_set_gui_size).
    pub fn gms_draw_gui(&mut self) -> gml::Result<()> {
        if [DRAW_GUI_BEGIN, DRAW_GUI, DRAW_GUI_END].iter().all(|s| !self.event_holders[ev::DRAW].contains_key(s)) {
            return Ok(())
        }
        self.gms_set_phase(Phase::Gui);
        self.renderer.clear_zbuf();
        let mut result = Ok(());
        for subtype in [DRAW_GUI_BEGIN, DRAW_GUI, DRAW_GUI_END] {
            result = self.gms_draw_event(subtype);
            if result.is_err() {
                break
            }
        }
        self.gms_set_phase(Phase::Other);
        result
    }

    /// Before the room is drawn: GameMaker: Studio draws it on the application surface
    pub fn gms_begin_room(&mut self) {
        fit_application_surface(self);
        self.gms_set_phase(Phase::Room);
    }

    /// After the room is drawn: puts the application surface on the window, unless the game draws it itself
    pub fn gms_end_room(&mut self) {
        self.gms_set_phase(Phase::Other);
        let surface = self.gms.as_ref().filter(|r| !r.state.app_surface_hidden).and_then(|r| r.state.app_surface);
        self.renderer.clear_view(Colour::new(0.0, 0.0, 0.0), 1.0);
        if let Some(surface) = surface.and_then(|s| self.surfaces.get(s)) {
            let atlas_ref = surface.atlas_ref;
            // As it is: what's see-through on the surface isn't mixed with what's behind
            let blending = self.renderer.get_alpha_blending();
            self.renderer.set_alpha_blending(false);
            self.renderer.draw_sprite(atlas_ref, 0.0, 0.0, 1.0, 1.0, 0.0, 0xFFFFFF, 1.0);
            self.renderer.set_alpha_blending(blending);
        }
    }

    /// Starts drawing a phase: the target and coordinates go back to that phase's own
    fn gms_set_phase(&mut self, phase: Phase) {
        if let Some(runner) = self.gms.as_mut() {
            runner.state.phase = phase;
            runner.state.targets.clear();
        }
        self.gms_restore_base_target();
    }

    /// Goes back to drawing where the current phase draws: on the application surface as the view being drawn sees
    /// the room, on the window in GUI coordinates, or else on the window as it is
    fn gms_restore_base_target(&mut self) {
        let phase = self.gms.as_ref().map_or(Phase::Other, |r| r.state.phase);
        let (window_width, window_height) = (self.unscaled_width as i32, self.unscaled_height as i32);
        self.surface_target = None;
        let app_surface_id = self.gms.as_ref().and_then(|r| r.state.app_surface);
        let app_surface = app_surface_id.and_then(|s| self.surfaces.get(s));
        match (phase, app_surface) {
            (Phase::Room, Some(surface)) => {
                // Marked as the target too, so that reading it (surface_getpixel, say) draws what's waiting first
                self.surface_target = app_surface_id;
                self.renderer.set_target(surface.atlas_ref);
                if self.room.views_enabled {
                    let view = &self.room.views[self.view_current];
                    let [source_x, source_y, source_w, source_h] = view.source();
                    self.renderer.set_view(
                        source_x,
                        source_y,
                        source_w,
                        source_h,
                        view.angle.into(),
                        view.port_x,
                        view.port_y,
                        view.port_w as _,
                        view.port_h as _,
                    );
                } else {
                    let (width, height) = (self.room.width, self.room.height);
                    self.renderer.set_view(0, 0, width, height, 0.0, 0, 0, width, height);
                }
            },
            (Phase::Gui, _) => {
                self.renderer.reset_target();
                let (width, height) = gui_size(self);
                self.renderer.set_view(
                    0,
                    0,
                    width.round() as i32,
                    height.round() as i32,
                    0.0,
                    0,
                    0,
                    window_width,
                    window_height,
                );
            },
            _ => {
                self.renderer.reset_target();
                self.renderer.set_view(0, 0, window_width, window_height, 0.0, 0, 0, window_width, window_height);
            },
        }
    }
}

/// Draws on a surface, in the surface's own coordinates; surface_reset_target goes back to what was drawn on before
fn surface_set_target(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id_arg(&args, 0)?;
    let Some(surface) = game.surfaces.get(id) else { return Ok(Var::from(false)) };
    let (atlas_ref, width, height) = (surface.atlas_ref, surface.width as i32, surface.height as i32);
    if let Some(runner) = game.gms.as_mut() {
        // With nothing set before, it's where the current phase draws (-1), even when that's the application
        // surface; otherwise it's the surface set before
        let previous = if runner.state.targets.is_empty() { -1 } else { game.surface_target.unwrap_or(-1) };
        runner.state.targets.push(previous);
    }
    game.renderer.set_target(atlas_ref);
    game.surface_target = Some(id);
    game.renderer.set_view(0, 0, width, height, 0.0, 0, 0, width, height);
    Ok(Var::from(true))
}

fn surface_reset_target(game: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    let previous = game.gms.as_mut().and_then(|r| r.state.targets.pop()).unwrap_or(-1);
    match game.surfaces.get(previous) {
        Some(surface) if previous >= 0 => {
            let (atlas_ref, width, height) = (surface.atlas_ref, surface.width as i32, surface.height as i32);
            game.renderer.set_target(atlas_ref);
            game.surface_target = Some(previous);
            game.renderer.set_view(0, 0, width, height, 0.0, 0, 0, width, height);
        },
        _ => game.gms_restore_base_target(),
    }
    Ok(Var::from(true))
}

/// A pixel of a surface with its alpha, 0xAABBGGRR
fn surface_getpixel_ext(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let whole = |i| real_arg(&args, i, 0.0).map(|v| Real::from(v).round().to_i32());
    let (id, x, y) = (whole(0)?, whole(1)?.max(0), whole(2)?.max(0));
    if game.surface_target == Some(id) {
        game.renderer.flush_queue();
    }
    Ok(Var::Real(match game.surfaces.get(id) {
        Some(surface) if (x as u32) < surface.width && (y as u32) < surface.height => {
            pixel_value(&game.renderer.dump_sprite_part(surface.atlas_ref, x, y, 1, 1))
        },
        _ => 0.0,
    }))
}

/// A pixel of what is being drawn on with its alpha, 0xAABBGGRR
fn draw_getpixel_ext(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let whole = |i| real_arg(&args, i, 0.0).map(|v| Real::from(v).round().to_i32());
    let (x, y) = (whole(0)?, whole(1)?);
    game.renderer.flush_queue();
    Ok(Var::Real(pixel_value(&game.renderer.get_pixels(x, y, 1, 1))))
}

fn pixel_value(rgba: &[u8]) -> f64 {
    rgba.get(..4).and_then(|p| p.try_into().ok()).map_or(0.0, |p| f64::from(u32::from_le_bytes(p)))
}

/// (x1, y1, x2, y2, corner width, corner height, outline)
fn draw_roundrect_ext(game: &mut Game, context: &mut Context, mut args: Vec<Var>) -> gml::Result<Var> {
    let colour = Var::Real(f64::from(u32::from(game.draw_colour)));
    let outline = args.len().min(6);
    args.splice(outline..outline, [colour.clone(), colour]);
    draw_roundrect_colour_ext(game, context, args)
}

/// (x1, y1, x2, y2, corner width, corner height, colour in the middle, colour at the edge, outline)
fn draw_roundrect_colour_ext(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let real = |i| real_arg(&args, i, 0.0);
    let (corners, size) = ((real(0)?, real(1)?, real(2)?, real(3)?), (real(4)?, real(5)?));
    let (c1, c2) = (real(6)? as i64 as i32, real(7)? as i64 as i32);
    let outline = args.get(8).map_or(false, Var::truthy);
    let alpha = game.draw_alpha.into();
    game.renderer.draw_roundrect_ext(corners, size, c1, c2, alpha, outline);
    Ok(Var::Real(0.0))
}

/// Where each frame of a sprite starts and how wide it is without the edges that were trimmed off, which is what
/// font_add_sprite goes by for proportional fonts. Sprites made while the game runs aren't trimmed.
pub(crate) fn glyph_edges(game: &Game, sprite: i32) -> Option<Vec<(i32, i32)>> {
    let data = &game.gms.as_ref()?.program.data;
    let frames = &data.sprites.get(usize::try_from(sprite).ok()?)?.as_ref()?.frames;
    Some(
        frames
            .iter()
            .map(|frame| {
                frame
                    .and_then(|i| data.texture_items.get(i))
                    .map_or((0, 0), |item| (i32::from(item.target_x), i32::from(item.target_w)))
            })
            .collect(),
    )
}

fn draw_enable_alphablend(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    game.renderer.set_alpha_blending(args.first().map_or(true, Var::truthy));
    Ok(Var::Real(0.0))
}

/// The bytes of a string argument; numbers are turned into strings as `string` does
pub(super) fn text(game: &mut Game, context: &mut Context, arg: Option<&Var>) -> gml::Result<gml::String> {
    match arg {
        Some(Var::Str(s)) => Ok(s.clone()),
        Some(other) => match string(game, context, vec![other.clone()])? {
            Var::Str(s) => Ok(s),
            _ => Ok("".into()),
        },
        None => Err(error("a string is needed".into())),
    }
}

fn base64_encode(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let text = text(game, context, args.first())?;
    Ok(Var::Str(formats::base64_encode(text.as_ref()).into()))
}

fn base64_decode(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let text = text(game, context, args.first())?;
    Ok(Var::Str(formats::base64_decode(text.as_ref()).into()))
}

/// The MD5 of the string as UTF-16 (two bytes a character, low byte first)
fn md5_string_unicode(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let text = text(game, context, args.first())?;
    let utf16: Vec<u8> = String::from_utf8_lossy(text.as_ref()).encode_utf16().flat_map(u16::to_le_bytes).collect();
    Ok(Var::from(formats::hex(&formats::md5(&utf16)).as_str()))
}

fn md5_string_utf8(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let text = text(game, context, args.first())?;
    Ok(Var::from(formats::hex(&formats::md5(text.as_ref())).as_str()))
}

/// Writes a ds_map as a JSON object, as the real runner does (see ds.rs)
fn json_encode(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = args.first().map_or(Ok(-1), Var::int)? as i32;
    let legacy = super::ds::legacy_map(game, id);
    let map = game.maps.get(id).ok_or_else(|| error(format!("ds_map {} doesn't exist", id)))?;
    if legacy {
        return Ok(Var::Str(super::ds::legacy_json(map).into()))
    }
    let mut out = Vec::new();
    super::ds::json_map(game, id, &mut out, &mut Vec::new());
    Ok(Var::Str(out.into()))
}

/// Reads JSON into a new ds_map (-1 if it isn't JSON). Objects inside become ds_maps and arrays ds_lists; anything
/// but an object is put in the map as "default".
fn json_decode(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let text = text(game, context, args.first())?;
    match formats::json_parse(text.as_ref()) {
        Ok(Json::Object(pairs)) => {
            let map = json_to_map(game, context, pairs)?;
            // JSON this player's json_encode used to write is written that way again (see ds.rs)
            let id = map.real()? as i32;
            let legacy = game.maps.get(id).map_or(false, |m| {
                !m.keys.is_empty() && super::ds::legacy_json(m).as_slice() == AsRef::<[u8]>::as_ref(&text)
            });
            super::ds::set_legacy_map(game, id, legacy);
            Ok(map)
        },
        Ok(other) => json_to_map(game, context, vec![(b"default".to_vec(), other)]),
        Err(_) => Ok(Var::Real(-1.0)),
    }
}

/// The maps and lists made for what's inside the JSON are marked as such (see ds.rs)
fn json_to_map(game: &mut Game, context: &mut Context, pairs: Vec<(Vec<u8>, Json)>) -> gml::Result<Var> {
    let map = opengmk(game, context, "ds_map_create", &[])?;
    let id = map.real()? as i32;
    super::ds::set_legacy_map(game, id, false);
    for (key, value) in pairs {
        // A key that's null isn't put in the map (gmsref/reference.txt)
        if let Json::Null = value {
            continue
        }
        let (value, mark) = json_to_var(game, context, value)?;
        let (key, value) = (Value::Str(key.into()), value.to_value());
        let added = game.maps.get_mut(id).map_or(false, |map| super::ds::map_set(map, key.clone(), value, false));
        if added {
            super::ds::set_map_mark(game, id, &key, mark);
        }
    }
    Ok(map)
}

/// A JSON value as GameMaker: Studio holds it. A null in an array is 0 (gmsref/reference.txt), and one in an object
/// isn't kept (see `json_to_map`).
fn json_to_var(game: &mut Game, context: &mut Context, value: Json) -> gml::Result<(Var, super::ds::Mark)> {
    use super::ds::Mark;
    Ok(match value {
        Json::Null => (Var::Real(0.0), Mark::None),
        Json::Bool(b) => (Var::from(b), Mark::None),
        Json::Number(n) => (Var::Real(n), Mark::None),
        Json::Str(s) => (Var::Str(s.into()), Mark::None),
        Json::Object(pairs) => (json_to_map(game, context, pairs)?, Mark::Map),
        Json::Array(items) => {
            let list = opengmk(game, context, "ds_list_create", &[])?;
            let id = list.real()? as i32;
            for (i, item) in items.into_iter().enumerate() {
                let (item, mark) = json_to_var(game, context, item)?;
                opengmk(game, context, "ds_list_add", &[list.clone(), item])?;
                super::ds::set_list_mark(game, id, i, mark);
            }
            (list, Mark::List)
        },
    })
}

/// Makes the folders a file is to be written in
fn make_folders(path: Option<&Var>) {
    if let Some(Var::Str(path)) = path {
        let path = String::from_utf8_lossy(path.as_ref()).into_owned();
        let path = gml::file::to_path(&path).into_owned();
        if let Some(parent) = std::path::Path::new(&path).parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
    }
}

fn file_text_open_write(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    make_folders(args.first());
    opengmk(game, context, "file_text_open_write", &args)
}

fn file_text_open_append(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    make_folders(args.first());
    opengmk(game, context, "file_text_open_append", &args)
}

fn file_bin_open(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    // Mode 0 only reads
    if args.get(1).map_or(false, |mode| mode.real().map_or(false, |m| m != 0.0)) {
        make_folders(args.first());
    }
    opengmk(game, context, "file_bin_open", &args)
}

fn file_copy(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    make_folders(args.get(1));
    opengmk(game, context, "file_copy", &args)
}

/// Saves a ds_map to a file: the map's JSON as base64. GameMaker: Studio puts something in front of the JSON that's tied
/// to the computer, so it doesn't read files from other computers, or this player's.
fn ds_map_secure_save(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let json = json_encode(game, context, args.iter().take(1).cloned().collect())?;
    let text = match json {
        Var::Str(s) => formats::base64_encode(s.as_ref()),
        _ => Vec::new(),
    };
    let name = text_path(args.get(1))?;
    make_folders(args.get(1));
    std::fs::write(&name, text).map_err(|e| error(format!("ds_map_secure_save: {}", e)))?;
    Ok(Var::Real(0.0))
}

/// Loads a ds_map saved by ds_map_secure_save here or in GameMaker: Studio on any computer, or -1
fn ds_map_secure_load(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let name = text_path(args.first())?;
    match std::fs::read(&name) {
        Ok(text) => json_decode(game, context, vec![Var::Str(secure_json(&formats::base64_decode(&text)).to_vec().into())]),
        Err(_) => Ok(Var::Real(-1.0)),
    }
}

/// The JSON in a file from ds_map_secure_save. The real runner's files have 60 bytes in front of it (the part that's tied
/// to the computer; not checked, so that a game can be gone on with here) and a zero byte after it.
fn secure_json(data: &[u8]) -> &[u8] {
    const START: usize = 60;
    let json = if data.get(START) == Some(&b'{') && !data.starts_with(b"{ ") { &data[START..] } else { data };
    json.strip_suffix(&[0]).unwrap_or(json)
}

/// The file a path argument names
fn text_path(arg: Option<&Var>) -> gml::Result<String> {
    match arg {
        Some(Var::Str(path)) => Ok(gml::file::to_path(&String::from_utf8_lossy(path.as_ref())).into_owned()),
        _ => Err(error("a file name is needed".into())),
    }
}

/// Drag-and-drop actions after this one are relative (or not)
fn action_set_relative(_: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    context.relative = args.first().map_or(false, Var::truthy);
    Ok(Var::Real(0.0))
}

/// The audio and the game's data, for the audio functions
fn audio(game: &mut Game) -> gml::Result<(&mut Audio, &GmsData)> {
    let runner = &mut **game.gms.as_mut().ok_or_else(|| error("this isn't a GameMaker: Studio game".into()))?;
    Ok((&mut runner.audio, &runner.program.data))
}

/// An ID or index argument, or -1 if it's missing
fn id_arg(args: &[Var], i: usize) -> gml::Result<i32> {
    args.get(i).map_or(Ok(-1), Var::instance)
}

fn real_arg(args: &[Var], i: usize, default: f64) -> gml::Result<f64> {
    args.get(i).map_or(Ok(default), Var::real)
}

fn audio_play_sound(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    // (sound, priority, loops)
    let (sound, looping) = (id_arg(&args, 0)?, args.get(2).map_or(false, Var::truthy));
    let (audio, data) = audio(game)?;
    Ok(Var::Real(f64::from(audio.play(data, sound, looping))))
}

/// Played like audio_play_sound: sounds aren't placed in the room
fn audio_play_sound_at(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    // (sound, x, y, z, falloff_ref, falloff_max, falloff_factor, loops, priority)
    let (sound, looping) = (id_arg(&args, 0)?, args.get(7).map_or(false, Var::truthy));
    let (audio, data) = audio(game)?;
    Ok(Var::Real(f64::from(audio.play(data, sound, looping))))
}

fn audio_stop_sound(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id_arg(&args, 0)?;
    audio(game)?.0.stop(id);
    Ok(Var::Real(0.0))
}

fn audio_pause_sound(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id_arg(&args, 0)?;
    audio(game)?.0.set_paused(id, true);
    Ok(Var::Real(0.0))
}

fn audio_resume_sound(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id_arg(&args, 0)?;
    audio(game)?.0.set_paused(id, false);
    Ok(Var::Real(0.0))
}

fn audio_stop_all(game: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    audio(game)?.0.stop_all();
    Ok(Var::Real(0.0))
}

fn audio_pause_all(game: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    audio(game)?.0.set_all_paused(true);
    Ok(Var::Real(0.0))
}

fn audio_resume_all(game: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    audio(game)?.0.set_all_paused(false);
    Ok(Var::Real(0.0))
}

fn audio_is_playing(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id_arg(&args, 0)?;
    // (Whether it's still playing depends on more than the game: see report.rs)
    Ok(Var::from(report::live_bool("audio_is_playing", id.into(), audio(game)?.0.is_playing(id))))
}

fn audio_is_paused(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id_arg(&args, 0)?;
    Ok(Var::from(audio(game)?.0.is_paused(id)))
}

fn audio_sound_gain(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    // (sound or playing sound, gain, milliseconds)
    let (id, gain, ms) = (id_arg(&args, 0)?, real_arg(&args, 1, 1.0)?, real_arg(&args, 2, 0.0)?);
    let (audio, data) = audio(game)?;
    audio.set_gain(data, id, gain as f32, ms);
    Ok(Var::Real(0.0))
}

fn audio_sound_get_gain(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id_arg(&args, 0)?;
    let (audio, data) = audio(game)?;
    Ok(Var::Real(f64::from(audio.gain(data, id))))
}

fn audio_master_gain(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let gain = real_arg(&args, 0, 1.0)?;
    audio(game)?.0.set_master_gain(gain as f32);
    Ok(Var::Real(0.0))
}

fn audio_sound_pitch(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (id, pitch) = (id_arg(&args, 0)?, real_arg(&args, 1, 1.0)?);
    let (audio, data) = audio(game)?;
    audio.set_pitch(data, id, pitch as f32);
    Ok(Var::Real(0.0))
}

fn audio_sound_get_pitch(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id_arg(&args, 0)?;
    let (audio, data) = audio(game)?;
    Ok(Var::Real(f64::from(audio.pitch(data, id))))
}

fn audio_sound_set_track_position(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (id, seconds) = (id_arg(&args, 0)?, real_arg(&args, 1, 0.0)?);
    let (audio, data) = audio(game)?;
    audio.set_position(data, id, seconds);
    Ok(Var::Real(0.0))
}

fn audio_sound_get_track_position(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id_arg(&args, 0)?;
    let (audio, data) = audio(game)?;
    Ok(Var::Real(report::live("audio_sound_get_track_position", id.into(), audio.position(data, id))))
}

fn audio_sound_length(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id_arg(&args, 0)?;
    let (audio, data) = audio(game)?;
    Ok(Var::Real(audio.length(data, id)))
}

/// A music file (OGG Vorbis) to play as a sound; the file is relative to the game's folder
fn audio_create_stream(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let file = text_path(args.first())?;
    Ok(Var::Real(f64::from(audio(game)?.0.create_stream(&file))))
}

fn audio_destroy_stream(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id_arg(&args, 0)?;
    Ok(Var::Real(if audio(game)?.0.destroy_stream(id) { 1.0 } else { -1.0 }))
}

/// 1 for a stream, 0 for another sound, -1 for neither
fn audio_get_type(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id_arg(&args, 0)?;
    let (audio, data) = audio(game)?;
    Ok(Var::Real(f64::from(audio.kind(data, id))))
}

fn audio_exists(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id_arg(&args, 0)?;
    let (audio, data) = audio(game)?;
    Ok(Var::from(audio.exists(data, id)))
}

impl Game {
    /// What changes by itself every frame: audio fades
    pub fn gms_frame(&mut self) {
        let ms = 1000.0 / f64::from(self.room.speed.max(1));
        if let Some(runner) = self.gms.as_mut() {
            runner.audio.frame(ms);
        }
    }
}

/// The renderer's copy of one of the game's shaders, translated and compiled the first time it's needed; None if
/// there's no such shader or it doesn't compile
fn compiled_shader(game: &mut Game, index: i32) -> Option<usize> {
    let index = usize::try_from(index).ok()?;
    let runner = game.gms.as_ref()?;
    if let Some(&compiled) = runner.state.shaders.get(&index) {
        return compiled
    }
    let shader = runner.program.data.shaders.get(index)?.clone()?;
    let translated = shaders::translate(&shader.vertex, &shader.fragment);
    let compiled = match game.renderer.create_shader(&translated.vertex, &translated.fragment) {
        Ok(compiled) => Some(compiled),
        Err(e) => {
            eprintln!("[gms] shader {} can't be used, so things are drawn without it: {}", shader.name, e);
            None
        },
    };
    game.gms.as_mut()?.state.shaders.insert(index, compiled);
    compiled
}

fn shader_set(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let shader = compiled_shader(game, id_arg(&args, 0)?);
    game.renderer.set_shader(shader);
    Ok(Var::Real(0.0))
}

fn shader_reset(game: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    game.renderer.set_shader(None);
    Ok(Var::Real(0.0))
}

fn shader_is_compiled(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::from(compiled_shader(game, id_arg(&args, 0)?).is_some()))
}

/// shader_get_uniform and shader_get_sampler_index: the uniform's location in the shader, which the setters take
fn shader_get_uniform(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let shader = compiled_shader(game, id_arg(&args, 0)?);
    let name = text(game, context, args.get(1))?;
    let name = String::from_utf8_lossy(name.as_ref()).into_owned();
    Ok(Var::Real(shader.map_or(-1, |s| game.renderer.shader_uniform(s, &name)).into()))
}

/// shader_set_uniform_f and shader_set_uniform_i: sets a uniform of the current shader to the values given
fn shader_set_uniform(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let location = id_arg(&args, 0)?;
    let values = args.iter().skip(1).map(|v| v.real().map(|v| v as f32)).collect::<gml::Result<Vec<f32>>>()?;
    game.renderer.set_shader_uniform(location, &values);
    Ok(Var::Real(0.0))
}

/// shader_set_uniform_f_array and shader_set_uniform_i_array: the values come in an array
fn shader_set_uniform_array(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let location = id_arg(&args, 0)?;
    let values = match args.get(1) {
        Some(Var::Array(array)) => {
            (0..array.len(0) as i64).map(|i| array.get(i)?.real().map(|v| v as f32)).collect::<gml::Result<Vec<f32>>>()?
        },
        _ => return Err(error("shader_set_uniform_f_array needs an array".into())),
    };
    game.renderer.set_shader_uniform(location, &values);
    Ok(Var::Real(0.0))
}

/// Gives one of the current shader's samplers a texture, from surface_get_texture (OpenGMK's texture numbers)
fn texture_set_stage(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let location = id_arg(&args, 0)?;
    let texture = id_arg(&args, 1)?;
    let texture = if texture >= 0 { game.renderer.get_texture_from_id(texture) } else { None };
    game.renderer.set_shader_texture(location, texture);
    Ok(Var::Real(0.0))
}

// Functions added during GameMaker: Studio 1.4's life

/// (size, value): an array of `size` copies of `value` (0 if not given)
fn array_create(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let size = args.first().map_or(Ok(0), Var::int)?;
    if !(0..=1 << 24).contains(&size) {
        return Err(error(format!("array_create can't make an array of {} values", size)))
    }
    let value = args.get(1).cloned().unwrap_or_default();
    Ok(Var::Array(Rc::new(Array::from_row(vec![value; size as usize]))))
}

/// (dest, dest_index, src, src_index, length): copies values of one array into another, making it longer if
/// needed. It writes into the destination array itself, which every variable sharing it sees, as GameMaker: Studio
/// does (Escape The Manor makes an array with array_create, fills it this way and then uses it).
fn array_copy(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (Some(Var::Array(dest)), Some(Var::Array(src))) = (args.first(), args.get(2)) else {
        return Err(error("array_copy needs two arrays".into()))
    };
    let index = |i: usize| args.get(i).map_or(Ok(0), Var::int).map(|n| n.max(0) as usize);
    let (dest_index, src_index, count) = (index(1)?, index(3)?, index(4)?);
    // Only the values the source has
    let values = src.part(0, src_index, count);
    if !values.is_empty() {
        dest.put_shared(0, dest_index, values);
    }
    Ok(Var::Real(0.0))
}

/// (array, column, value): what `array[@ column] = value` is compiled to. It writes into the array itself, as array_copy
/// does.
fn array_set(game: &mut Game, context: &mut Context, mut args: Vec<Var>) -> gml::Result<Var> {
    args.insert(1.min(args.len()), Var::Real(0.0));
    array_set_2d(game, context, args)
}

/// (array, row, column, value): the same for `array[@ row, column] = value`
fn array_set_2d(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let Some(Var::Array(array)) = args.first() else { return Err(error("array_set needs an array".into())) };
    let (row, column) = array_place(&args)?;
    array.put_shared(row, column, vec![args.get(3).cloned().unwrap_or_default()]);
    Ok(Var::Real(0.0))
}

/// (array, column)
fn array_get(game: &mut Game, context: &mut Context, mut args: Vec<Var>) -> gml::Result<Var> {
    args.insert(1.min(args.len()), Var::Real(0.0));
    array_get_2d(game, context, args)
}

/// (array, row, column)
fn array_get_2d(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let Some(Var::Array(array)) = args.first() else { return Err(error("array_get needs an array".into())) };
    let (row, column) = array_place(&args)?;
    let value = array.part(row, column, 1).pop();
    value.ok_or_else(|| error(format!("array index [{}, {}] is out of range", row, column)))
}

/// The row and the column that arguments 1 and 2 name
fn array_place(args: &[Var]) -> gml::Result<(usize, usize)> {
    let index = |i: usize| args.get(i).map_or(Ok(0), Var::int);
    let (row, column) = (index(1)?, index(2)?);
    // As far as arrays go in GameMaker: Studio
    if !(0..32_000).contains(&row) || !(0..32_000).contains(&column) {
        return Err(error(format!("array index [{}, {}] is out of range", row, column)))
    }
    Ok((row as usize, column as usize))
}

/// The arguments as numbers, 0 for any that are missing
fn reals<const N: usize>(args: &[Var]) -> gml::Result<[f64; N]> {
    let mut values = [0.0; N];
    for (i, value) in values.iter_mut().enumerate() {
        *value = real_arg(args, i, 0.0)?;
    }
    Ok(values)
}

/// Microseconds since the game started. When the clock is spoofed (as it is in the app and in replays), it moves only
/// between frames, by a frame's length each time.
fn get_timer(game: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(match &game.clock {
        crate::game::GameClock::SpoofedNanos(t) => (*t / 1000) as f64,
        crate::game::GameClock::StartupEpoch(start) => start.elapsed().as_micros() as f64,
    }))
}

/// (dest, src): how far src is turned from dest, from -180 to 180 degrees, worked out in 32-bit floats
fn angle_difference(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let [dest, src] = reals(&args)?;
    let turned = (dest as f32 - src as f32) % 360.0;
    Ok(Var::Real(f64::from((turned + 540.0) % 360.0 - 180.0)))
}

/// (px, py, x1, y1, x2, y2), edges included
fn point_in_rectangle(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let [px, py, x1, y1, x2, y2] = reals(&args)?;
    Ok(Var::from(px >= x1 && px <= x2 && py >= y1 && py <= y2))
}

/// (px, py, cx, cy, radius), the edge included
fn point_in_circle(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let [px, py, cx, cy, r] = reals(&args)?;
    Ok(Var::from((px - cx) * (px - cx) + (py - cy) * (py - cy) <= r * r))
}

/// (sx1, sy1, sx2, sy2, dx1, dy1, dx2, dy2): 1 if the first rectangle is all inside the second, 2 if they overlap
/// otherwise, 0 if they don't (edges included)
fn rectangle_in_rectangle(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let [sx1, sy1, sx2, sy2, dx1, dy1, dx2, dy2] = reals(&args)?;
    let inside = |x: f64, y: f64| x >= dx1 && x <= dx2 && y >= dy1 && y <= dy2;
    let corners = [inside(sx1, sy1), inside(sx2, sy1), inside(sx1, sy2), inside(sx2, sy2)].iter().filter(|&&c| c).count();
    Ok(Var::Real(if corners == 4 {
        1.0
    } else if corners > 0 || (sx1 <= dx2 && sx2 >= dx1 && sy1 <= dy2 && sy2 >= dy1) {
        2.0
    } else {
        0.0
    }))
}

/// A whole number from a number or a string of one (Morning Dew turns a string's digits into numbers with it)
fn int64(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    match args.first() {
        Some(Var::Real(r)) => Ok(Var::Real(r.trunc())),
        Some(Var::Str(_)) => Ok(Var::Real(opengmk(game, context, "real", &args[..1])?.real()?.trunc())),
        Some(other) => Err(error(format!("int64 can't make a number of {}", other.type_name()))),
        None => Err(error("int64 needs a value".into())),
    }
}

fn dsin(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(real_arg(&args, 0, 0.0)?.to_radians().sin()))
}

fn dcos(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(real_arg(&args, 0, 0.0)?.to_radians().cos()))
}

fn dtan(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(real_arg(&args, 0, 0.0)?.to_radians().tan()))
}

fn darcsin(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(real_arg(&args, 0, 0.0)?.asin().to_degrees()))
}

fn darccos(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(real_arg(&args, 0, 0.0)?.acos().to_degrees()))
}

fn darctan(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(real_arg(&args, 0, 0.0)?.atan().to_degrees()))
}

/// (y, x)
fn darctan2(_: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let [y, x] = reals(&args)?;
    Ok(Var::Real(y.atan2(x).to_degrees()))
}

/// The IDs of the room's tiles (at one depth, if given), in the order they're drawn in
fn tile_ids(game: &Game, depth: Option<f64>) -> Vec<Var> {
    let list = &game.room.tile_list;
    let mut ids = Vec::new();
    let mut iter = list.iter_by_drawing();
    while let Some(handle) = iter.next(list) {
        let tile = list.get(handle);
        if depth.map_or(true, |d| tile.depth.get() == Real::from(d)) {
            ids.push(Var::Real(f64::from(tile.id.get())));
        }
    }
    ids
}

fn tile_get_count(game: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(tile_ids(game, None).len() as f64))
}

/// The ID of the room's tile number `index`, or -1
fn tile_get_id(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let index = args.first().map_or(Ok(-1), Var::int)?;
    let ids = tile_ids(game, None);
    Ok(usize::try_from(index).ok().and_then(|i| ids.get(i).cloned()).unwrap_or(Var::Real(-1.0)))
}

fn tile_get_ids(game: &mut Game, _: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Array(Rc::new(Array::from_row(tile_ids(game, None)))))
}

fn tile_get_ids_at_depth(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let depth = real_arg(&args, 0, 0.0)?;
    Ok(Var::Array(Rc::new(Array::from_row(tile_ids(game, Some(depth))))))
}

/// (red, green, blue, alpha): which of them drawing writes. Morning Dew draws into one colour of a surface at a time.
fn draw_set_colour_write_enable(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let on = |i: usize| args.get(i).map_or(true, Var::truthy);
    game.renderer.set_colour_mask([on(0), on(1), on(2), on(3)]);
    Ok(Var::Real(0.0))
}

/// For device 0 (the mouse), OpenGMK's function for the mouse with the arguments after the device; else `other`
fn mouse_device(game: &mut Game, context: &mut Context, args: &[Var], name: &str, other: Var) -> gml::Result<Var> {
    if id_arg(args, 0)? != 0 {
        return Ok(other)
    }
    opengmk(game, context, name, &args[1..])
}

fn device_mouse_check_button(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    mouse_device(game, context, &args, "mouse_check_button", Var::from(false))
}

fn device_mouse_check_button_pressed(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    mouse_device(game, context, &args, "mouse_check_button_pressed", Var::from(false))
}

fn device_mouse_check_button_released(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    mouse_device(game, context, &args, "mouse_check_button_released", Var::from(false))
}

/// Where the mouse is in the room
fn device_mouse_x(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let device = id_arg(&args, 0)?;
    Ok(Var::Real(if device == 0 { f64::from(game.get_mouse_in_room().0) } else { 0.0 }))
}

fn device_mouse_y(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let device = id_arg(&args, 0)?;
    Ok(Var::Real(if device == 0 { f64::from(game.get_mouse_in_room().1) } else { 0.0 }))
}

/// (group, gain, milliseconds)
fn audio_group_set_gain(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let (group, gain, ms) = (id_arg(&args, 0)?, real_arg(&args, 1, 1.0)?, real_arg(&args, 2, 0.0)?);
    audio(game)?.0.set_group_gain(group, gain as f32, ms);
    Ok(Var::Real(0.0))
}

/// instance_destroy() destroys the instance running the code. Later versions of GameMaker: Studio 1.4 also take an
/// instance or an object: instance_destroy(id) destroys it (or every instance of the object) as
/// `with (id) instance_destroy()` would. Escape The Manor destroys a save point's orbs this way.
fn instance_destroy(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let Some(target) = args.first() else { return opengmk(game, context, "instance_destroy", &[]) };
    let target = target.int()? as i32;
    let (this, other) = (context.this, context.other);
    for handle in game.gms_with_list(target, context) {
        if !game.room.instance_list.get(handle).is_active() {
            continue
        }
        context.this = handle;
        context.other = this;
        let result = opengmk(game, context, "instance_destroy", &[]);
        context.this = this;
        context.other = other;
        result?;
    }
    Ok(Var::Real(0.0))
}

/// (view): where the mouse is in the room, as seen through a view (or the room's own coordinates without views)
fn window_view_mouse_get_x(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(f64::from(view_mouse(game, id_arg(&args, 0)?).0)))
}

fn window_view_mouse_get_y(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    Ok(Var::Real(f64::from(view_mouse(game, id_arg(&args, 0)?).1)))
}

fn view_mouse(game: &Game, view: i32) -> (i32, i32) {
    let (x, y) = (game.input.mouse_x(), game.input.mouse_y());
    let view = usize::try_from(view).ok().and_then(|v| game.room.views.get(v));
    match view {
        Some(view) if game.room.views_enabled => view.transform_point(x, y),
        _ => (x, y),
    }
}

/// Where the mouse is on the screen: the game's window has the whole screen to itself on a phone, so this is where it
/// is in the window, moved by where the window is (as window_get_x and window_get_y have it)
fn display_mouse_get_x(game: &mut Game, context: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    let window = opengmk(game, context, "window_get_x", &[])?.real()?;
    Ok(Var::Real(window + f64::from(game.input.mouse_x())))
}

fn display_mouse_get_y(game: &mut Game, context: &mut Context, _: Vec<Var>) -> gml::Result<Var> {
    let window = opengmk(game, context, "window_get_y", &[])?.real()?;
    Ok(Var::Real(window + f64::from(game.input.mouse_y())))
}

/// Writes a file in the game's folder, making the folders it's in
pub(super) fn write_file(name: &str, data: &[u8]) {
    let name = Var::from(name);
    make_folders(Some(&name));
    if let Var::Str(path) = &name {
        let path = gml::file::to_path(&String::from_utf8_lossy(path.as_ref())).into_owned();
        let _ = std::fs::write(path, data);
    }
}

fn name_arg(game: &mut Game, context: &mut Context, args: &[Var], i: usize) -> gml::Result<String> {
    Ok(String::from_utf8_lossy(text(game, context, args.get(i))?.as_ref()).into_owned())
}

fn variable_global_exists(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let name = name_arg(game, context, &args, 0)?;
    Ok(game.gms_named_var(context, gml::GLOBAL, &name)?.is_some().into())
}

fn variable_global_get(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let name = name_arg(game, context, &args, 0)?;
    Ok(game.gms_named_var(context, gml::GLOBAL, &name)?.unwrap_or(Var::Undefined))
}

fn variable_global_set(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let name = name_arg(game, context, &args, 0)?;
    game.gms_set_named_var(context, gml::GLOBAL, &name, args.get(1).cloned().unwrap_or_default())?;
    Ok(Var::Real(0.0))
}

fn variable_instance_exists(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let target = id_arg(&args, 0)?;
    let name = name_arg(game, context, &args, 1)?;
    Ok(game.gms_named_var(context, target, &name)?.is_some().into())
}

fn variable_instance_get(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let target = id_arg(&args, 0)?;
    let name = name_arg(game, context, &args, 1)?;
    Ok(game.gms_named_var(context, target, &name)?.unwrap_or(Var::Undefined))
}

fn variable_instance_set(game: &mut Game, context: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let target = id_arg(&args, 0)?;
    let name = name_arg(game, context, &args, 1)?;
    game.gms_set_named_var(context, target, &name, args.get(2).cloned().unwrap_or_default())?;
    Ok(Var::Real(0.0))
}

/// Whether a data structure exists: (id, ds_type_map / list / stack / queue / grid / priority)
fn ds_exists(game: &mut Game, _: &mut Context, args: Vec<Var>) -> gml::Result<Var> {
    let id = id_arg(&args, 0)?;
    let exists = match args.get(1).map_or(Ok(0), Var::int)? {
        1 => game.maps.get(id).is_some(),
        2 => game.lists.get(id).is_some(),
        3 => game.stacks.get(id).is_some(),
        4 => game.queues.get(id).is_some(),
        5 => game.grids.get(id).is_some(),
        6 => game.priority_queues.get(id).is_some(),
        _ => false,
    };
    Ok(exists.into())
}

#[cfg(test)]
mod tests {
    use super::secure_json;

    #[test]
    fn finds_the_json_of_secure_files() {
        let json = br#"{ "b": "text", "a": 1.500000 }"#;
        // As this player writes it, and as GameMaker: Studio does
        assert_eq!(secure_json(json), json);
        let mut file: Vec<u8> = (0..60u8).map(|i| i.wrapping_mul(37).wrapping_add(1)).collect();
        file.extend_from_slice(json);
        file.push(0);
        assert_eq!(secure_json(&file), json);
        assert_eq!(secure_json(b""), b"");
    }
}
