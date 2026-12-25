pub mod audio;
pub mod background;
pub mod dialogs;
pub mod draw;
pub mod events;
pub mod external;
pub mod gm_save;
pub mod includedfile;
pub mod model;
pub mod movement;
pub mod particle;
pub mod pathfinding;
pub mod platform;
pub mod programs;
pub mod recording;
pub mod registry;
pub mod replay;
pub mod runtime_errors;
pub mod savestate;
pub mod surface;
pub mod transition;
pub mod used_keys;
pub mod user_folders;
pub mod view;

pub use background::Background;
pub use replay::Replay;
pub use savestate::SaveState;
pub use view::View;

use crate::{
    action::Tree,
    asset::{
        self,
        font::{Character, Font},
        path::{self, Path},
        room::{self, Room},
        sprite::{Collider, Frame, Sprite},
        trigger::{self, Trigger},
        Object, Script, Sound, Timeline,
    },
    game::gm_save::GMSave,
    game::replay::FrameRng,
    gml::{self, ds, ev, file, rand::Random, runtime::Instruction, Compiler, Context},
    handleman::{HandleArray, HandleList, HandleManager},
    input::{self, Input},
    instance::{DummyFieldHolder, Instance, InstanceState},
    instancelist::{InstanceList, TileList},
    math::Real,
    numbermap::{NumberMap, NumberSet},
    render::{atlas::AtlasBuilder, Renderer, RendererOptions, Scaling},
    report,
    tile,
    types::{Colour, ID},
    util,
};
use encoding_rs::Encoding;
use gm8exe::asset::{
    extension::{CallingConvention, FileKind, FunctionValueKind},
    PascalString,
};
use includedfile::IncludedFile;
use indexmap::IndexMap;
use ramen::{
    event::Event,
    window::{Controls, Window},
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    fs::File,
    io::Write,
    path::PathBuf,
    process::{Child, Command, Stdio},
    rc::Rc,
    sync::atomic::{AtomicI32, Ordering},
    time::{Duration, Instant},
};

/// gm8player: where the game was last drawn in the window (left, top, width, height; all 0 until it is known), for the
/// touch controls to tell a finger on the game from one beside it (see `on_display`)
static DISPLAY_RECT: [AtomicI32; 4] = [AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0), AtomicI32::new(0)];

/// Whether a point in the window is on the game's picture (Android only; see `Game::display_rect`)
pub fn on_display(x: i32, y: i32) -> bool {
    let [left, top, w, h] = [0, 1, 2, 3].map(|i| DISPLAY_RECT[i].load(Ordering::Relaxed));
    w > 0 && h > 0 && x >= left && y >= top && x < left + w && y < top + h
}

/// Tells `on_display` where the game's picture is
pub(crate) fn set_display_rect((left, top, w, h): (i32, i32, i32, i32)) {
    for (slot, value) in DISPLAY_RECT.iter().zip([left, top, w, h]) {
        slot.store(value, Ordering::Relaxed);
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub enum GameClock {
    StartupEpoch(#[serde(with = "game_epoch_serde")] Instant),
    SpoofedNanos(u128), // use this instead of real time if this is set
}

impl GameClock {
    pub fn measure(&self) -> gml::datetime::DateTime {
        if let Self::SpoofedNanos(t) = self {
            gml::datetime::DateTime::from_nanos(*t)
        } else {
            gml::datetime::DateTime::now()
        }
    }

    pub fn as_nanos(&self) -> u128 {
        if let Self::SpoofedNanos(t) = self {
            *t
        } else {
            gml::datetime::now_as_nanos()
        }
    }
}

// https://github.com/serde-rs/serde/issues/1375#issuecomment-532418773
mod game_epoch_serde {
    use super::{Deserialize, Duration, Instant, Serialize};

    pub fn serialize<S>(instant: &Instant, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let duration = instant.elapsed();
        duration.serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Instant, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let duration = Duration::deserialize(deserializer)?;
        let now = Instant::now();
        let instant = now.checked_add(duration).ok_or(serde::de::Error::custom("bad game epoch"))?;
        Ok(instant)
    }
}

/// Structure which contains all the components of a game.
pub struct Game {
    pub compiler: Compiler,
    pub text_files: HandleArray<file::TextHandle, 32>,
    pub binary_files: HandleArray<file::BinaryHandle, 32>,
    pub rand: Random,
    pub input: Input,
    pub assets: Assets,
    pub event_holders: [IndexMap<u32, Rc<RefCell<Vec<ID>>>>; 12],
    pub custom_draw_objects: HashSet<ID>,

    pub renderer: Renderer,
    pub background_colour: Colour,

    pub library_init_strings: Vec<Box<[u8]>>,
    pub extension_functions: Vec<Option<ExtensionFunction>>,
    pub extension_initializers: Vec<usize>,
    pub extension_finalizers: Vec<usize>,

    pub externals: external::ExternalManager,
    pub surface_fix: bool,

    pub last_instance_id: ID,
    pub last_tile_id: ID,
    pub particles: particle::Manager,

    pub room: RoomState,
    pub stored_rooms: Vec<RoomState>, // persistent rooms which have been backed up
    pub room_order: Box<[i32]>,
    pub view_current: usize,
    pub scene_change: Option<SceneChange>, // Queued scene change which has been requested by GML, if any
    pub user_transitions: HashMap<i32, transition::UserTransition>,

    pub constants: Vec<gml::Value>,
    pub globals: DummyFieldHolder,
    pub globalvars: NumberSet<usize>,
    pub game_start: bool,

    pub stacks: HandleList<ds::Stack>,
    pub queues: HandleList<ds::Queue>,
    pub lists: HandleList<ds::List>,
    pub maps: HandleList<ds::Map>,
    pub priority_queues: HandleList<ds::Priority>,
    pub grids: HandleList<ds::Grid>,
    pub mpgrids: HandleList<pathfinding::MpGrid>,
    pub ds_precision: Real,

    pub default_font: Font,
    pub draw_font_id: ID,
    pub draw_colour: Colour,
    pub draw_alpha: Real,
    pub draw_halign: draw::Halign,
    pub draw_valign: draw::Valign,
    pub surfaces: HandleList<surface::Surface>,
    pub surface_target: Option<i32>,
    pub models: HandleList<model::Model>,
    pub model_matrix_stack: Vec<[f32; 16]>,
    pub auto_draw: bool,
    pub uninit_fields_are_zero: bool,
    pub uninit_args_are_zero: bool,
    /// Those of the script that's running
    pub arguments: gml::context::Arguments,
    pub swap_creation_events: bool,
    /// Whether runtime errors can be ignored, as in GM8, instead of always ending the game (see runtime_errors.rs).
    /// Front ends that just play games set this.
    pub ignore_errors: bool,
    /// The game's "Abort on all error messages" setting
    pub abort_on_errors: bool,

    pub potential_step_settings: pathfinding::PotentialStepSettings,

    pub fps: u32,                 // initially 0
    pub frame_counter: u32,       // for FPS - gets set to 0 about once per second
    pub transition_kind: i32,     // default 0
    pub transition_steps: i32,    // default 80
    pub cursor_sprite: i32,       // default -1
    pub cursor_sprite_frame: u32, // default 0
    pub score: i32,               // default 0
    pub score_capt: gml::String,  // default "Score: "
    pub score_capt_d: bool,       // display in caption?
    pub has_set_show_score: bool, // if false, score displays if > 0
    pub lives: i32,               // default -1
    pub lives_capt: gml::String,  // default "Lives: "
    pub lives_capt_d: bool,       // display in caption?
    pub health: Real,             // default 100.0
    pub health_capt: gml::String, // default "Health: "
    pub health_capt_d: bool,      // display in caption?

    pub error_occurred: bool,
    pub error_last: gml::String,

    pub game_id: i32,
    pub program_directory: gml::String,
    pub temp_directory: gml::String,
    pub included_files: Vec<IncludedFile>,
    pub gm_version: Version,
    pub open_ini: Option<(ini::Ini, gml::String)>, // keep the filename for writing
    pub open_file: Option<file::TextHandle>,       // for legacy file functions from GM <= 5.1
    pub file_finder: Option<std::vec::IntoIter<String>>,
    pub clock: GameClock,
    pub parameters: Vec<String>,
    pub encoding: &'static Encoding,

    pub esc_close_game: bool,
    /// gm8player: the text of the game information, and whether F1 shows it
    pub information: String,
    pub f1_help_menu: bool,

    pub play_type: PlayType,
    pub stored_events: VecDeque<replay::Event>,

    /// gm8player: what runs a GameMaker: Studio game's code (see gms/vm.rs)
    pub gms: Option<Box<crate::gms::vm::Runner>>,
    /// gm8player: what GameMaker 8.2's extensions keep (see gm82.rs)
    pub gm82: crate::gm82::State,
    /// gm8player: whether the game was made with GameMaker 8.2. `gm_version` is 8.1 then.
    pub is_gm82: bool,
    pub frame_limiter: bool, // whether to limit FPS of gameplay by room_speed
    pub frame_limit_at: usize, // on which frame to start limiting FPS
    pub ffmpeg_recorder: Option<Child>,

    pub audio: audio::AudioManager,

    // winit windowing
    pub window: Window,
    pub window_border: bool,
    pub window_caption: String,
    pub window_cursor_gml: i32,
    pub window_icons: bool,
    pub window_inner_size: (u32, u32),
    pub window_offset_spoof: (i32, i32),
    pub window_is_logical_dpi: bool,
    pub window_sizeable: bool,
    pub window_visible: bool,
    pub close_requested: bool,
    /// GM8's "Treat the close button as the <Esc> key" setting (see request_close)
    pub treat_close_as_esc: bool,
    /// When closing the window last pressed Esc for the game (see request_close)
    pub close_pressed_esc: Option<Instant>,
    /// Key presses (true) and releases from keyboard_key_press and keyboard_key_release, for the next input poll
    pub simulated_keys: Vec<(bool, u8)>,
    // Scaling type
    pub scaling: Scaling,
    // Width the window is supposed to have, assuming it hasn't been resized by the user
    pub unscaled_width: u32,
    // Height the window is supposed to have, assuming it hasn't been resized by the user
    pub unscaled_height: u32,
}

/// Enum indicating which GameMaker version a game was built with
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Version {
    GameMaker8_0,
    GameMaker8_1,
}

/// Enum indicating how this game is being played - normal, recording or replaying
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum PlayType {
    Normal,
    Record,
    Replay,
}

/// Various different types of scene change which can be requested by GML
#[derive(Clone)]
pub enum SceneChange {
    Room(ID),      // Go to the specified room
    Restart,       // Restart the game and go to the first room
    End,           // End the game
    Load(PathBuf), // Load savegame
}

/// A function defined in an extension, which could either be a DLL external or some compiled GML
pub enum ExtensionFunction {
    Dll(String, ID),
    Gml(Rc<[Instruction]>),
}

/// A room state originally loaded from a room asset.
/// This will be backed up if the room_persistent flag is true.
#[derive(Clone, Serialize, Deserialize)]
pub struct RoomState {
    pub instance_list: InstanceList,
    pub tile_list: TileList,
    pub id: i32,
    pub width: i32,
    pub height: i32,
    pub speed: u32,
    pub colour: Colour,
    pub show_colour: bool,
    pub views_enabled: bool,
    pub views: Vec<View>,
    pub backgrounds: Vec<background::Background>,
    pub caption: gml::String,
    pub persistent: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Assets {
    pub backgrounds: Vec<Option<Box<asset::Background>>>,
    pub fonts: Vec<Option<Box<Font>>>,
    pub objects: Vec<Option<Box<Object>>>,
    pub paths: Vec<Option<Box<Path>>>,
    pub rooms: Vec<Option<Box<Room>>>,
    pub scripts: Vec<Option<Box<Script>>>,
    pub sounds: Vec<Option<Box<Sound>>>,
    pub sprites: Vec<Option<Box<Sprite>>>,
    pub timelines: Vec<Option<Box<Timeline>>>,
    pub triggers: Vec<Option<Box<Trigger>>>,
}

impl From<PascalString> for gml::String {
    fn from(s: PascalString) -> Self {
        s.0.as_ref().into()
    }
}

macro_rules! handle_scene_change {
    ($self:ident) => {{
        match $self.scene_change {
            Some(SceneChange::Room(id)) => $self.load_room(id)?,
            Some(SceneChange::Restart) => $self.restart()?,
            Some(SceneChange::End) => return Ok($self.run_game_end_events()?),
            Some(SceneChange::Load(ref mut path)) => {
                let path = std::mem::take(path);
                $self.load_gm_save(path)?
            },
            None => (),
        }
    }};
}

impl Game {
    pub fn launch(
        mut assets: gm8exe::GameAssets,
        file_path: PathBuf,
        game_arguments: Vec<String>,
        temp_dir: Option<PathBuf>,
        encoding: &'static Encoding,
        frame_limiter: bool,
        frame_limit_at: usize,
        capture_recording: bool,
        play_type: PlayType,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        crate::devtest::init_trace();
        // gm8player: GM8 keeps instance values as they are (see instance.rs), until a GameMaker: Studio game says otherwise
        crate::instance::GMS_FLOATS.store(false, std::sync::atomic::Ordering::Relaxed);
        crate::devtest::dump_gml(&assets);
        crate::devtest::drop_events(&mut assets);
        // Parse file path
        let mut file_path2 = file_path.clone();
        file_path2.pop();
        // Game Maker doesn't change working directory on load but doing it anyway makes life easier
        std::env::set_current_dir(&file_path2)?;
        let mut param_string: &str = &file_path.to_string_lossy();
        let mut program_directory: &str = &file_path2.to_string_lossy();

        if cfg!(target_os = "windows") {
            param_string = param_string.trim_start_matches("\\\\?\\");
            program_directory = program_directory.trim_start_matches("\\\\?\\");
        }
        // TODO: store these as gml::String probably?
        eprintln!(
            "launching game\n  > param_string: \"{}\"\n  > program_directory: \"{}\"",
            param_string, program_directory
        );

        // Improve framepacing on Windows
        #[cfg(target_os = "windows")]
        {
            #[link(name = "Winmm")]
            extern "system" {
                fn timeBeginPeriod(uPeriod: u32) -> u32;
            }
            unsafe {
                timeBeginPeriod(1);
            }
        }

        // Destructure assets
        let gm8exe::GameAssets {
            game_id,
            backgrounds,
            constants,
            extensions,
            fonts,
            included_files,
            last_instance_id,
            last_tile_id,
            library_init_strings,
            objects,
            paths,
            room_order,
            rooms,
            scripts,
            settings,
            help_dialog,
            sounds,
            sprites,
            timelines,
            triggers,
            version,
            is_gm82,
            ..
        } = assets;

        let gm_version = match version {
            gm8exe::GameVersion::GameMaker8_0 => Version::GameMaker8_0,
            gm8exe::GameVersion::GameMaker8_1 => Version::GameMaker8_1,
        };

        // If there are no rooms, you can't build a GM8 game. Fatal error.
        // We need a lot of the initialization info from the first room,
        // the window size, and title, etc. is based on it.
        let room1_id = *room_order.first().ok_or("Room order is empty")?;
        let room1 = match rooms.get(room1_id as usize) {
            Some(Some(r)) => r,
            _ => return Err("First room does not exist".into()),
        };
        let room1_width = room1.width;
        let room1_height = room1.height;
        // gm8player: a room without a speed runs at 30, or in GameMaker 8.2 at 1
        let room_speed = |speed: u32| match speed as i32 {
            i32::MIN..=0 => if is_gm82 { 1 } else { 30 },
            _ => speed,
        };
        let room1_speed = room_speed(room1.speed);
        let room1_colour = room1.bg_colour.as_decimal().into();
        let room1_show_colour = room1.clear_screen;
        let room1_caption = String::from_utf8_lossy(room1.caption.0.as_ref()).into_owned();

        let _ = room1;

        let mut rand = Random::new();

        // manual decode to avoid errors
        let decode_str_maybe = |bytes: Vec<u8>| match gm_version {
            Version::GameMaker8_0 => {
                encoding.decode_without_bom_handling_and_without_replacement(&bytes).map(|x| x.into_owned())
            },
            Version::GameMaker8_1 => String::from_utf8(bytes).ok(),
        };

        let mut temp_directory = match temp_dir {
            Some(path) => path,
            None => {
                // read path from tempdir.txt or if that's not possible get std::env::temp_dir()
                let mut dir = if let Some(path) =
                    std::fs::read("tempdir.txt").ok().and_then(decode_str_maybe).map(|path| PathBuf::from(path))
                {
                    path
                } else {
                    std::env::temp_dir()
                };
                // closure to make a gm_ttt folder within a given path
                let mut make_temp_dir = |path: &mut PathBuf| {
                    let mut folder = "gm_ttt_".to_string();
                    folder += &rand.next_int(99999).to_string();
                    path.push(&folder);
                    while path.exists() {
                        path.pop();
                        folder.truncate(7); // length of "gm_ttt_"
                        folder += &rand.next_int(99999).to_string();
                        path.push(&folder);
                    }
                    std::fs::create_dir_all(path)
                };
                // try making folders
                if let Err(e) = make_temp_dir(&mut dir) {
                    eprintln!("Could not create temp folder in {:?}: {}", dir, e);
                    // GM8 would try C:\temp but let's skip that
                    match std::env::current_dir().map(|x| {
                        dir = x;
                        make_temp_dir(&mut dir)
                    }) {
                        Ok(_) => eprintln!("Using game directory instead."),
                        Err(e) => {
                            eprintln!("Could not use game directory either: {}", e);
                            eprintln!("Trying to run anyway. If this game uses the temp folder, it will likely crash.");
                            dir = PathBuf::new();
                        },
                    }
                }
                dir
            },
        };

        let included_files = included_files
            .into_iter()
            .map(|i| {
                use gm8exe::asset::included_file::ExportSetting;
                let export_settings = match i.export_settings {
                    ExportSetting::NoExport => includedfile::ExportSetting::NoExport,
                    ExportSetting::TempFolder => includedfile::ExportSetting::TempFolder,
                    ExportSetting::GameFolder => includedfile::ExportSetting::GameFolder,
                    ExportSetting::CustomFolder(dir) => match decode_str_maybe(dir.0.to_vec()) {
                        Some(s) => includedfile::ExportSetting::CustomFolder(s),
                        None => {
                            panic!("could not decode includedfile export directory {}", String::from_utf8_lossy(&dir.0))
                        },
                    },
                };
                let mut i = IncludedFile {
                    name: match decode_str_maybe(i.file_name.0.to_vec()) {
                        Some(s) => s,
                        None => {
                            panic!("could not decode includedfile name {}", String::from_utf8_lossy(&i.file_name.0))
                        },
                    },
                    data: i.embedded_data,
                    export_settings,
                    overwrite: i.overwrite_file,
                    free_after_export: i.free_memory,
                    remove_at_end: i.remove_at_end,
                };
                i.export(temp_directory.clone(), program_directory.to_string().into())?;
                Ok(i)
            })
            .collect::<Result<Vec<_>, std::io::Error>>()
            .expect("failed to extract included files");

        // Set up a GML compiler
        let mut compiler = Compiler::new();
        compiler.reserve_scripts(scripts.iter().flatten().count());
        compiler.reserve_constants(
            backgrounds.iter().flatten().count()
                + fonts.iter().flatten().count()
                + objects.iter().flatten().count()
                + paths.iter().flatten().count()
                + rooms.iter().flatten().count()
                + scripts.iter().flatten().count()
                + sounds.iter().flatten().count()
                + sprites.iter().flatten().count()
                + timelines.iter().flatten().count()
                + triggers.iter().flatten().count(),
        );
        compiler.reserve_user_constants(constants.len());

        // Helper fn for registering asset names as constants
        fn register_all<T>(compiler: &mut Compiler, assets: &[Option<T>], get_name: fn(&T) -> &PascalString) {
            assets
                .iter()
                .enumerate()
                .filter_map(|(i, x)| x.as_ref().map(|x| (i, x)))
                .for_each(|(i, x)| compiler.register_constant(get_name(x).0.clone(), i as f64))
        }

        // Register all asset names
        // These are in order of asset precedence, please don't change the order
        register_all(&mut compiler, &objects, |x| &x.name);
        register_all(&mut compiler, &sprites, |x| &x.name);
        register_all(&mut compiler, &sounds, |x| &x.name);
        register_all(&mut compiler, &backgrounds, |x| &x.name);
        register_all(&mut compiler, &paths, |x| &x.name);
        register_all(&mut compiler, &fonts, |x| &x.name);
        register_all(&mut compiler, &timelines, |x| &x.name);
        register_all(&mut compiler, &scripts, |x| &x.name);
        register_all(&mut compiler, &rooms, |x| &x.name);
        register_all(&mut compiler, &triggers, |x| &x.constant_name);

        // Register scripts
        scripts
            .iter()
            .enumerate()
            .filter_map(|(i, x)| x.as_ref().map(|x| (i, x)))
            .for_each(|(i, x)| compiler.register_script(x.name.0.clone(), i));

        // Register extension function names and constants
        compiler.reserve_extension_functions(
            extensions.iter().map(|x| x.files.iter().map(|x| x.functions.len()).sum::<usize>()).sum::<usize>(),
        );
        let mut fn_index = 0;
        let mut const_index = 0;
        let mut extension_initializers = Vec::new();
        let mut extension_finalizers = Vec::new();
        for extension in extensions.iter() {
            for file in extension.files.iter() {
                for function in file.functions.iter() {
                    compiler.register_extension_function(function.name.0.as_ref().into(), fn_index);
                    if function.name.0 == file.initializer.0 {
                        extension_initializers.push(fn_index);
                    }
                    if function.name.0 == file.finalizer.0 {
                        extension_finalizers.push(fn_index);
                    }
                    fn_index += 1;
                }
                for constant in file.consts.iter() {
                    compiler.register_user_constant(constant.name.0.clone(), const_index);
                    const_index += 1;
                }
            }
        }

        // Register user constants
        constants
            .iter()
            .enumerate()
            .for_each(|(i, x)| compiler.register_user_constant(x.name.0.clone(), i + const_index));

        // Set up a Renderer
        let options = RendererOptions {
            size: (room1_width, room1_height),
            vsync: settings.vsync, // TODO: Overrideable
            interpolate_pixels: settings.interpolate_pixels,
            normalize_normals: gm_version == Version::GameMaker8_1,
            zbuf_24: gm_version == Version::GameMaker8_1, // TODO: set to true if surface fix is found
        };

        let (width, height) = options.size;
        let window_border = !settings.dont_draw_border;
        let window_icons = !settings.dont_show_buttons;

        let connection = ramen::connection::Connection::new()?;
        #[cfg(all(unix, not(target_os = "android")))]
        unsafe {
            let display = connection.xdisplay();
            let screen = connection.xscreenid();
            crate::render::opengl::glx::glx_init(display, screen);
        }

        #[allow(unused_mut)]
        let mut builder = connection
            .builder()
            .class_name("OpenGMK")
            .visible(false)
            .size((width as _, height as _))
            .borderless(!window_border && play_type != PlayType::Record)
            .title(room1_caption.to_owned())
            .resizable(match play_type {
                PlayType::Normal => settings.allow_resize,
                PlayType::Record => true,
                PlayType::Replay => false,
            })
            .controls(if play_type == PlayType::Record {
                Some(Controls::new())
            } else if window_icons {
                Some(Controls::new().minimise(settings.allow_resize).maximise(settings.allow_resize))
            } else {
                None
            });

        // if unix... pass visual...
        #[cfg(all(unix, not(target_os = "android")))]
        unsafe {
            let glx = crate::render::opengl::glx::GLX.as_ref().unwrap();
            builder = builder.depth(glx.depth).visual(glx.visual);
        }

        let window = builder.build()?;
        let ffmpeg_recorder = capture_recording.then(|| {
            Command::new("ffmpeg")
                .arg("-y")
                .arg("-f")
                .arg("rawvideo")
                .arg("-pixel_format")
                .arg("rgba")
                .arg("-video_size")
                .arg(format!("{}x{}", width, height))
                .arg("-framerate")
                .arg("50")
                .arg("-an")
                .arg("-i")
                .arg("-")
                .arg("-c:v")
                .arg("libx264rgb")
                .arg("-preset")
                .arg("veryslow")
                .arg("-qp")
                .arg("0")
                .arg("capture.mkv")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("Failed to open FFmpeg stdin")
        });

        // Set up audio manager
        let mut audio = audio::AudioManager::new(play_type != PlayType::Record, capture_recording);

        // TODO: specific flags here (make wb mutable)

        let mut renderer = Renderer::new((), &connection, &options, &window, settings.clear_colour.into())?;

        let mut atlases = AtlasBuilder::new(renderer.max_texture_size() as _);

        let scaling = match settings.scaling {
            0 => Scaling::Full,
            n if n < 0 => Scaling::Aspect(f64::from(n) / 100.0),
            n => Scaling::Fixed(f64::from(n) / 100.0),
        };

        println!("GPU Max Texture Size: {}", renderer.max_texture_size());

        let particle_shapes = particle::load_shapes(&mut atlases);

        let default_font = asset::font::load_default_font(&mut atlases)?;

        let mut externals = external::ExternalManager::new(play_type == PlayType::Record);
        externals.gm82 = crate::gm82::Versions::of(&extensions);
        if externals.gm82.direct3d {
            // Without it the game goes on, but without what only the extension can draw
            if let Err(e) = renderer.direct3d().start() {
                eprintln!("GameMaker 8.2's Direct3D extension can't be used: {}", e);
            }
        }

        // Code compiling starts here. The order in which things are compiled is important for
        // keeping savestates compatible. This isn't 100% accurate right now, but it's mostly right.

        let mut extension_functions = Vec::with_capacity(
            extensions.iter().map(|x| x.files.iter().map(|f| f.functions.len()).sum::<usize>()).sum::<usize>(),
        );
        for extension in extensions.iter() {
            temp_directory.push(&*String::from_utf8_lossy(extension.folder_name.0.as_ref()));
            std::fs::create_dir_all(&temp_directory)?;

            for file in extension.files.iter() {
                match file.kind {
                    FileKind::DynamicLibrary => {
                        // DLL - save this to disk then define all the externals in it
                        let dll_name = gml::String::from(file.name.0.clone().as_ref());
                        temp_directory.push(&*String::from_utf8_lossy(dll_name.as_ref()));

                        File::create(&temp_directory)?.write_all(&file.contents)?;
                        for function in file.functions.iter() {
                            let dll = &*temp_directory.to_string_lossy();
                            let symbol = gml::String::from(if function.external_name.0.len() == 0 {
                                &*function.name.0
                            } else {
                                &*function.external_name.0
                            });
                            let sym = &*symbol.decode(match gm_version {
                                Version::GameMaker8_0 => encoding,
                                Version::GameMaker8_1 => encoding_rs::UTF_8,
                            });
                            match externals.define(external::dll::ExternalSignature {
                                dll: dll.to_string(),
                                symbol: sym.to_string(),
                                call_conv: match function.convention {
                                    CallingConvention::Cdecl => external::dll::CallConv::Cdecl,
                                    _ => external::dll::CallConv::Stdcall,
                                },
                                type_args: function
                                    .arg_types
                                    .iter()
                                    .take(function.arg_count as usize)
                                    .map(|x| match x {
                                        FunctionValueKind::GMReal => external::dll::ValueType::Real,
                                        FunctionValueKind::GMString => external::dll::ValueType::Str,
                                    })
                                    .collect::<Vec<_>>(),
                                type_return: match function.return_type {
                                    FunctionValueKind::GMReal => external::dll::ValueType::Real,
                                    FunctionValueKind::GMString => external::dll::ValueType::Str,
                                },
                            }) {
                                Ok(id) => extension_functions.push(Some(ExtensionFunction::Dll(sym.into(), id))),
                                Err(e) => {
                                    println!(
                                        "WARNING: failed to load extension function {} (from {}): {}",
                                        function.name, dll_name, e
                                    );
                                    extension_functions.push(None);
                                },
                            }
                        }
                        temp_directory.pop();
                    },
                    FileKind::GmlScript => {
                        // GML - compile, then set up all the functions defined in it
                        // Note: GameMaker does a lazy search for #define to look for function definitions,
                        // not caring if the #define is in the middle of a string or comment, so we do the same here
                        for function in file.functions.iter() {
                            let define_string = "#define ".as_bytes();
                            let function_name = if function.external_name.0.len() == 0 {
                                function.name.0.as_ref()
                            } else {
                                function.external_name.0.as_ref()
                            };

                            let len = define_string.len() + function_name.len() + 1;
                            match file
                                .contents
                                .as_ref()
                                .windows(len)
                                .position(|x| {
                                    &x[..define_string.len()] == define_string
                                        && &x[define_string.len()..(len - 1)] == function_name
                                        && (x[len - 1] == 10 || x[len - 1] == 13)
                                })
                                .map(|x| x + len)
                            {
                                Some(start) => {
                                    let fn_code = if let Some(len) = file.contents[start..]
                                        .windows(define_string.len())
                                        .position(|x| x == define_string)
                                    {
                                        &file.contents[start..(start + len)]
                                    } else {
                                        &file.contents[start..]
                                    };
                                    extension_functions.push(Some(ExtensionFunction::Gml(compiler.compile(fn_code)?)));
                                },
                                None => {
                                    println!(
                                        "WARNING: failed to load extension function {} (from {})",
                                        function.name, file.name
                                    );
                                    extension_functions.push(None);
                                },
                            }
                        }
                    },
                    FileKind::ActionLibrary => (), // Lib - don't think we need to do anything with this
                    FileKind::Other => {
                        // Other - just save this to disk
                        temp_directory.push(&*String::from_utf8_lossy(file.name.0.as_ref()));
                        let mut f = File::create(&temp_directory)?;
                        f.write_all(&file.contents)?;
                        temp_directory.pop();
                    },
                }
            }

            temp_directory.pop();
        }

        let sounds = sounds
            .into_iter()
            .enumerate()
            .map(|(sound_id, o)| {
                o.map(|b| {
                    use asset::sound::FileType;
                    use gm8exe::asset::sound::SoundKind;
                    let handle = match b.data {
                        Some(data) => match b.extension.0.as_ref() {
                            b".mp3" => match audio.add_mp3(data, sound_id as i32) {
                                Some(x) => FileType::Mp3(x),
                                None => {
                                    println!(
                                        "WARNING: invalid mp3 data in sound '{}'",
                                        String::from_utf8_lossy(b.name.0.as_ref())
                                    );
                                    FileType::None
                                },
                            },
                            b".wav" => {
                                // The start of the file, enough to tell its format if it can't be played
                                let head = data[..data.len().min(4096)].to_vec();
                                match audio.add_wav(
                                    data,
                                    sound_id as i32,
                                    b.volume,
                                    b.kind == SoundKind::ThreeDimensional,
                                    b.kind == SoundKind::Multimedia,
                                ) {
                                    Some(x) => FileType::Wav(x),
                                    None => {
                                        println!(
                                            "WARNING: invalid wav data in sound '{}' ({})",
                                            String::from_utf8_lossy(b.name.0.as_ref()),
                                            describe_wav(&head),
                                        );
                                        FileType::None
                                    },
                                }
                            },
                            _ => FileType::None,
                        },
                        None => FileType::None,
                    };
                    Box::new(Sound {
                        name: b.name.into(),
                        handle,
                        gml_kind: f64::from(b.kind as u8).into(),
                        gml_preload: f64::from(u8::from(b.preload)).into(),
                    })
                })
            })
            .collect::<Vec<_>>();

        let sprites = sprites
            .into_iter()
            .map(|o| {
                o.map(|b| {
                    let (w, h) = b.frames.first().map_or((0, 0), |f| (f.width, f.height));
                    let origin_x = b.origin_x;
                    let origin_y = b.origin_y;
                    let bbox_left = b.colliders.iter().map(|x| x.bbox_left).min().unwrap_or(0);
                    let bbox_right = b.colliders.iter().map(|x| x.bbox_right).max().unwrap_or(0);
                    let bbox_top = b.colliders.iter().map(|x| x.bbox_top).min().unwrap_or(0);
                    let bbox_bottom = b.colliders.iter().map(|x| x.bbox_bottom).max().unwrap_or(0);
                    Ok(Box::new(Sprite {
                        name: b.name.into(),
                        frames: b
                            .frames
                            .into_iter()
                            .map(|f| {
                                Ok(Frame {
                                    width: f.width,
                                    height: f.height,
                                    atlas_ref: atlases
                                        .texture(f.width as _, f.height as _, origin_x, origin_y, f.data)
                                        .ok_or(())?,
                                })
                            })
                            .collect::<Result<_, ()>>()?,
                        colliders: b
                            .colliders
                            .into_iter()
                            .map(|c| Collider {
                                width: c.width,
                                height: c.height,
                                bbox_left: c.bbox_left,
                                bbox_right: c.bbox_right,
                                bbox_top: c.bbox_top,
                                bbox_bottom: c.bbox_bottom,
                                data: c.data,
                            })
                            .collect(),
                        width: w,
                        height: h,
                        origin_x,
                        origin_y,
                        per_frame_colliders: b.per_frame_colliders,
                        bbox_left,
                        bbox_right,
                        bbox_top,
                        bbox_bottom,
                    }))
                })
                .transpose()
            })
            .collect::<Result<Vec<_>, ()>>()
            .expect("failed to pack sprites");

        let backgrounds = backgrounds
            .into_iter()
            .map(|o| {
                o.map(|b| {
                    let width = b.width;
                    let height = b.height;
                    Ok(Box::new(asset::Background {
                        name: b.name.into(),
                        width,
                        height,
                        atlas_ref: match b.data {
                            Some(data) => Some(atlases.texture(width as _, height as _, 0, 0, data).ok_or(())?),
                            None => None,
                        },
                    }))
                })
                .transpose()
            })
            .collect::<Result<Vec<_>, ()>>()
            .expect("failed to pack backgrounds");

        let fonts = fonts
            .into_iter()
            .map(|o| {
                o.map(|b| {
                    let mut tallest_char_height = 0;
                    let charset = match gm_version {
                        Version::GameMaker8_0 => 1, // DEFAULT_CHARSET
                        Version::GameMaker8_1 => b.charset,
                    };
                    let chars = b
                        .dmap
                        .chunks_exact(6)
                        .skip(b.range_start as usize)
                        .take(((b.range_end - b.range_start) + 1) as usize)
                        .map(|char_blob| {
                            if tallest_char_height < char_blob[3] {
                                tallest_char_height = char_blob[3];
                            }
                            let mut data: Vec<u8> = Vec::with_capacity((char_blob[2] * char_blob[3] * 4) as usize);
                            for y in 0..char_blob[3] {
                                for x in 0..char_blob[2] {
                                    data.push(0xFF);
                                    data.push(0xFF);
                                    data.push(0xFF);
                                    data.push(
                                        b.pixel_map[((y + char_blob[1]) * b.map_width + x + char_blob[0]) as usize],
                                    );
                                }
                            }
                            Ok(Character {
                                offset: char_blob[4] as _,
                                distance: char_blob[5] as _,
                                atlas_ref: atlases
                                    .texture(char_blob[2] as _, char_blob[3] as _, 0, 0, data.into_boxed_slice())
                                    .ok_or(())?,
                            })
                        })
                        .collect::<Result<Box<_>, ()>>()?;
                    Ok(Box::new(Font {
                        name: b.name.into(),
                        sys_name: b.sys_name.into(),
                        charset,
                        size: b.size,
                        bold: b.bold,
                        italic: b.italic,
                        first: b.range_start as _,
                        last: b.range_end as _,
                        tallest_char_height,
                        chars,
                        own_graphics: true,
                    }))
                })
                .transpose()
            })
            .collect::<Result<Vec<_>, ()>>()
            .expect("failed to pack fonts");

        let paths = paths
            .into_iter()
            .map(|t| {
                t.map(|b| {
                    let mut path = Path {
                        name: b.name.into(),
                        points: b
                            .points
                            .into_iter()
                            .map(|point| path::Point {
                                x: Real::from(point.x),
                                y: Real::from(point.y),
                                speed: Real::from(point.speed),
                            })
                            .collect(),
                        control_nodes: Default::default(),
                        length: Default::default(),
                        curve: b.connection as u32 == 1,
                        closed: b.closed,
                        precision: b.precision.min(8) as _, // ghetto clamp
                        start: Default::default(),
                        end: Default::default(),
                    };
                    path.update();
                    Box::new(path)
                })
            })
            .collect();

        let triggers = triggers
            .into_iter()
            .map(|t| {
                t.map(|b| {
                    let condition = match compiler.compile(&b.condition.0) {
                        Ok(s) => s,
                        Err(e) => return Err(format!("Compiler error in trigger {}: {}", b.name, e)),
                    };
                    Ok(Box::new(Trigger { name: b.name.into(), condition, moment: b.moment.into() }))
                })
                .transpose()
            })
            .collect::<Result<Vec<_>, _>>()?;

        let scripts = scripts
            .into_iter()
            .map(|t| {
                t.map(|b| {
                    let compiled = match compiler.compile(&b.source.0) {
                        Ok(s) => s,
                        Err(e) => return Err(format!("Compiler error in script {}: {}", b.name, e)),
                    };
                    Ok(Box::new(Script { name: b.name.into(), source: b.source.into(), compiled }))
                })
                .transpose()
            })
            .collect::<Result<Vec<_>, _>>()?;

        let timelines = timelines
            .into_iter()
            .map(|t| {
                t.map(|b| {
                    let mut moments: BTreeMap<i32, Rc<RefCell<Tree>>> = BTreeMap::new();
                    for (moment, actions) in b.moments.iter() {
                        match Tree::from_list(actions, &mut compiler) {
                            Ok(t) => {
                                moments.insert(*moment as i32, Rc::new(RefCell::new(t)));
                            },
                            Err(e) => {
                                return Err(format!("Compiler error in timeline {} moment {}: {}", b.name, moment, e))
                            },
                        };
                    }
                    Ok(Box::new(Timeline { name: b.name.into(), moments: Rc::new(RefCell::new(moments)) }))
                })
                .transpose()
            })
            .collect::<Result<Vec<_>, _>>()?;

        let objects = {
            let mut object_parents: Vec<Option<i32>> = Vec::with_capacity(objects.len());
            let mut objects = objects
                .into_iter()
                .map(|o| {
                    object_parents.push(match &o {
                        Some(b) => Some(b.parent_index),
                        None => None,
                    });
                    o.map(|b| {
                        let mut events: [NumberMap<u32, Rc<RefCell<Tree>>>; 12] = std::default::Default::default();
                        for ((i, map), input) in events.iter_mut().enumerate().zip(b.events.iter()) {
                            map.reserve(input.len());
                            for (sub, actions) in input {
                                map.insert(
                                    *sub,
                                    match Tree::from_list(actions, &mut compiler) {
                                        Ok(t) => Rc::new(RefCell::new(t)),
                                        Err(e) => {
                                            return Err(format!(
                                                "Compiler error in object {} event {},{}: {}",
                                                b.name, i, sub, e
                                            ))
                                        },
                                    },
                                );
                            }
                        }
                        Ok(Box::new(Object {
                            name: b.name.into(),
                            solid: b.solid,
                            visible: b.visible,
                            persistent: b.persistent,
                            depth: b.depth,
                            sprite_index: b.sprite_index,
                            mask_index: b.mask_index,
                            parent_index: b.parent_index,
                            events,
                            children: Default::default(),
                            parents: Default::default(),
                        }))
                    })
                    .transpose()
                })
                .collect::<Result<Vec<_>, _>>()?;

            // Populate identity lists
            for (i, object) in objects.iter_mut().enumerate().filter_map(|(i, x)| x.as_mut().map(|x| (i, x))) {
                object.children.borrow_mut().insert(i as _);
                object.parents.borrow_mut().insert(i as _);
            }
            for (i, mut parent_index) in
                object_parents.iter().enumerate().filter_map(|(i, x)| x.as_ref().map(|x| (i, *x)))
            {
                while parent_index >= 0 {
                    if let Some(Some(parent)) = objects.get_mut(parent_index as usize) {
                        parent.children.borrow_mut().insert(i as _);
                        let next_parent_index = parent.parent_index;
                        objects.get_asset_mut(i as _).unwrap().parents.borrow_mut().insert(parent_index);
                        parent_index = next_parent_index;
                    } else {
                        return Err(format!(
                            "Invalid parent tree for object {}: non-existent object: {}",
                            i, parent_index
                        )
                        .into());
                    }
                }
            }

            objects
        };

        let rooms = rooms
            .into_iter()
            .map(|t| {
                t.map(|b| {
                    let creation_code = compiler
                        .compile(&b.creation_code.0)
                        .map_err(|e| format!("Compiler error in room {} creation code: {}", b.name, e));
                    let width = b.width;
                    let height = b.height;
                    Box::new(Room {
                        name: b.name.into(),
                        caption: b.caption.into(),
                        width,
                        height,
                        speed: room_speed(b.speed),
                        persistent: b.persistent,
                        bg_colour: (b.bg_colour.r, b.bg_colour.g, b.bg_colour.b).into(),
                        clear_screen: b.clear_screen,
                        creation_code,
                        backgrounds: b
                            .backgrounds
                            .into_iter()
                            .map(|bg| Background {
                                visible: bg.visible_on_start,
                                is_foreground: bg.is_foreground,
                                background_id: bg.source_bg,
                                x_offset: Real::from(bg.xoffset),
                                y_offset: Real::from(bg.yoffset),
                                tile_horizontal: bg.tile_horz,
                                tile_vertical: bg.tile_vert,
                                hspeed: Real::from(bg.hspeed),
                                vspeed: Real::from(bg.vspeed),
                                xscale: if bg.stretch {
                                    if let Some(bg_asset) = backgrounds.get_asset(bg.source_bg) {
                                        Real::from(width) / Real::from(bg_asset.width)
                                    } else {
                                        Real::from(width)
                                    }
                                } else {
                                    Real::from(1.0)
                                },
                                yscale: if bg.stretch {
                                    if let Some(bg_asset) = backgrounds.get_asset(bg.source_bg) {
                                        Real::from(height) / Real::from(bg_asset.height)
                                    } else {
                                        Real::from(height)
                                    }
                                } else {
                                    Real::from(1.0)
                                },
                                blend: 0xFFFFFF,
                                alpha: Real::from(1.0),
                            })
                            .collect::<Vec<_>>()
                            .into(),
                        views_enabled: b.views_enabled,
                        views: b
                            .views
                            .into_iter()
                            .map(|v| View {
                                visible: v.visible,
                                source_x: v.source_x,
                                source_y: v.source_y,
                                source_w: v.source_w as _,
                                source_h: v.source_h as _,
                                port_x: v.port_x,
                                port_y: v.port_y,
                                port_w: v.port_w,
                                port_h: v.port_h,
                                angle: Real::from(0.0),
                                follow_target: v.following.target,
                                follow_hborder: v.following.hborder,
                                follow_vborder: v.following.vborder,
                                follow_hspeed: v.following.hspeed,
                                follow_vspeed: v.following.vspeed,
                                source_fraction: [0.0; 4],
                            })
                            .collect::<Vec<_>>()
                            .into(),
                        instances: b
                            .instances
                            .into_iter()
                            .map(|i| room::Instance {
                                x: i.x,
                                y: i.y,
                                object: i.object,
                                id: i.id,
                                creation: compiler.compile(&i.creation_code.0).map_err(|e| {
                                    format!("Compiler error in creation code of instance {}: {}", i.id, e)
                                }),
                                xscale: i.xscale,
                                yscale: i.yscale,
                                blend: i.blend,
                                angle: i.angle,
                            })
                            .collect::<Vec<_>>()
                            .into(),
                        tiles: b
                            .tiles
                            .into_iter()
                            .map(|t| tile::Tile {
                                x: Cell::new(t.x.into()),
                                y: Cell::new(t.y.into()),
                                background_index: Cell::new(t.source_bg),
                                tile_x: Cell::new(t.tile_x as _),
                                tile_y: Cell::new(t.tile_y as _),
                                width: Cell::new(t.width as _),
                                height: Cell::new(t.height as _),
                                depth: Cell::new(t.depth.into()),
                                id: Cell::new(t.id),
                                alpha: Cell::new(Real::from(t.blend >> 24) / Real::from(255)),
                                blend: Cell::new((t.blend & 0xFFFFFF) as i32),
                                xscale: Cell::new(t.xscale.into()),
                                yscale: Cell::new(t.yscale.into()),
                                visible: Cell::new(true),
                            })
                            .collect::<Vec<_>>()
                            .into(),
                    })
                })
            })
            .collect::<Vec<_>>();

        // gm8player: the keys a game uses are noted from here on (see used_keys.rs)
        used_keys::clear();
        // Make event holder lists
        let mut event_holders: [IndexMap<u32, Rc<RefCell<Vec<i32>>>>; 12] = Default::default();
        Self::fill_event_holders(&mut event_holders, &objects, false);

        // Make list of objects with custom draw events. gm8player: only the Draw event itself counts (GM8 has no
        // others); an object with just GameMaker: Studio's Draw GUI event still draws its sprite.
        let custom_draw_objects =
            event_holders[ev::DRAW].get(&0).map(|x| x.borrow().iter().copied().collect()).unwrap_or_default();

        renderer.push_atlases(atlases)?;

        let mut game = Self {
            compiler,
            text_files: HandleArray::new(),
            binary_files: HandleArray::new(),
            rand,
            renderer: renderer,
            background_colour: settings.clear_colour.into(),
            library_init_strings: library_init_strings.into_iter().map(|x| x.0).collect(),
            extension_functions,
            extension_initializers,
            extension_finalizers,
            externals,
            surface_fix: false,
            input: Input::new(),
            assets: Assets { backgrounds, fonts, objects, paths, rooms, scripts, sprites, sounds, timelines, triggers },
            event_holders,
            custom_draw_objects,
            particles: particle::Manager::new(particle_shapes),
            room: RoomState {
                instance_list: InstanceList::new(),
                tile_list: TileList::new(),
                id: room1_id,
                width: room1_width as i32,
                height: room1_height as i32,
                speed: room1_speed,
                colour: room1_colour,
                show_colour: room1_show_colour,
                views_enabled: false,
                views: Vec::new(),
                backgrounds: Vec::new(),
                caption: "".to_string().into(),
                persistent: false,
            },
            stored_rooms: Vec::new(),
            room_order: room_order.into_boxed_slice(),
            view_current: 0,
            scene_change: None,
            user_transitions: HashMap::new(),
            constants: Vec::with_capacity(constants.len()),
            globals: DummyFieldHolder::new(),
            globalvars: Default::default(),
            game_start: true,
            stacks: HandleList::new(),
            queues: HandleList::new(),
            lists: HandleList::new(),
            maps: HandleList::new(),
            priority_queues: HandleList::new(),
            grids: HandleList::new(),
            mpgrids: HandleList::new(),
            ds_precision: Real::from(0.00000001),
            default_font,
            draw_font_id: -1,
            draw_colour: Colour::new(0.0, 0.0, 0.0),
            draw_alpha: Real::from(1.0),
            draw_halign: draw::Halign::Left,
            draw_valign: draw::Valign::Top,
            surfaces: HandleList::new(),
            surface_target: None,
            models: HandleList::new(),
            model_matrix_stack: Vec::new(),
            auto_draw: true,
            last_instance_id,
            last_tile_id,
            uninit_fields_are_zero: settings.zero_uninitialized_vars,
            uninit_args_are_zero: !settings.error_on_uninitialized_args,
            arguments: Default::default(),
            swap_creation_events: settings.swap_creation_events,
            ignore_errors: false,
            abort_on_errors: settings.always_abort,
            potential_step_settings: Default::default(),
            transition_kind: 0,
            transition_steps: 80,
            cursor_sprite: -1,
            cursor_sprite_frame: 0,
            score: 0,
            score_capt: "Score: ".to_string().into(),
            lives: -1,
            lives_capt: "Lives: ".to_string().into(),
            health: Real::from(100.0),
            health_capt: "Health: ".to_string().into(),
            game_id: game_id as i32,
            program_directory: program_directory.into(),
            temp_directory: "".into(),
            included_files,
            gm_version,
            open_ini: None,
            open_file: None,
            file_finder: None,
            clock: GameClock::SpoofedNanos(0), // to avoid accessing the system timer for now
            frame_limiter,
            frame_limit_at,
            ffmpeg_recorder,
            fps: 0,
            frame_counter: 0,
            parameters: game_arguments,
            encoding,
            esc_close_game: settings.esc_close_game,
            information: gml::rtf::text(&help_dialog.info.0, encoding),
            f1_help_menu: settings.f1_help_menu,
            score_capt_d: true,
            has_set_show_score: false,
            lives_capt_d: false,
            health_capt_d: false,
            error_occurred: false,
            error_last: "".to_string().into(),
            audio,
            window,
            window_border,
            window_icons,
            close_requested: false,
            treat_close_as_esc: settings.treat_close_as_esc,
            close_pressed_esc: None,
            simulated_keys: Vec::new(),
            scaling,
            play_type,
            stored_events: VecDeque::new(),
            gms: None,
            gm82: Default::default(),
            is_gm82,

            // load_room sets this
            unscaled_width: 0,
            unscaled_height: 0,

            // lazy state
            window_caption: room1_caption.clone(),
            window_cursor_gml: gml::mappings::constants::CR_DEFAULT as _,
            window_inner_size: (width, height),
            window_is_logical_dpi: false,
            window_offset_spoof: (0, 0),
            window_sizeable: settings.allow_resize,
            window_visible: true,
        };

        // gm8player: a name in a Windows user's folder, which games look for their saves in (see user_folders.rs)
        let temp_name = user_folders::set(program_directory.as_ref(), &temp_directory);
        game.temp_directory = game.encode_str_maybe(&temp_name).unwrap().into_owned().into();

        // Evaluate constants
        for extension in extensions {
            for file in extension.files {
                for constant in file.consts {
                    let expr = game.compiler.compile_expression(&constant.value.0)?;
                    let dummy_instance = game
                        .room
                        .instance_list
                        .insert_dummy(Instance::new_dummy(game.assets.objects.get_asset(0).map(|x| x.as_ref())));
                    let value = game.eval(&expr, &mut Context::with_single_instance(dummy_instance))?;
                    game.constants.push(value);
                    game.room.instance_list.remove_dummy(dummy_instance);
                }
            }
        }

        for c in &constants {
            let expr = game.compiler.compile_expression(&c.expression.0)?;
            let dummy_instance = game
                .room
                .instance_list
                .insert_dummy(Instance::new_dummy(game.assets.objects.get_asset(0).map(|x| x.as_ref())));
            let value = game.eval(&expr, &mut Context::with_single_instance(dummy_instance))?;
            game.constants.push(value);
            game.room.instance_list.remove_dummy(dummy_instance);
        }

        // Re-initialization after constants are done
        game.globals.fields.clear();
        game.globals.vars.clear();
        game.globalvars.clear();

        game.window.set_visible(true);

        Ok(game)
    }

    pub fn refresh_event_holders(&mut self) {
        // It might be better to not redo the entire holder list from scratch?

        // Clear holder lists
        for holder_list in self.event_holders.iter_mut() {
            holder_list.clear();
        }

        // Refill holder lists
        Self::fill_event_holders(&mut self.event_holders, &self.assets.objects, self.gms.is_some());

        // Make list of objects with custom draw events (only the Draw event itself; see launch)
        self.custom_draw_objects =
            self.event_holders[ev::DRAW].get(&0).map(|x| x.borrow().iter().copied().collect()).unwrap_or_default();
    }

    fn fill_event_holders(
        event_holders: &mut [IndexMap<u32, Rc<RefCell<Vec<ID>>>>],
        objects: &Vec<Option<Box<Object>>>,
        gms: bool,
    ) {
        // gm8player: keys with keyboard events are keys the game uses (see used_keys.rs)
        for object in objects.iter().flatten() {
            for event in [ev::KEYBOARD, ev::KEYPRESS, ev::KEYRELEASE] {
                for (&key, _) in object.events[event].iter() {
                    used_keys::mark(key as u8);
                }
            }
        }

        for object in objects.iter().flatten() {
            for (holder_list, object_events) in event_holders.iter_mut().zip(object.events.iter()) {
                for (sub, _) in object_events.iter() {
                    let mut sub_list = holder_list.entry(*sub).or_insert(Default::default()).borrow_mut();
                    for object_id in object.children.borrow().iter() {
                        if !sub_list.contains(object_id) {
                            sub_list.push(*object_id);
                        }
                    }
                }
            }
        }

        if gms {
            // gm8player: GameMaker: Studio's pairs of objects that collide (gmsref/reference.txt). An object goes with
            // each object its collision events, its own or inherited, are for, and their children. A pair where both
            // objects have an event for the other belongs to the lower object, and runs both events; a pair where only
            // one has an event belongs to that one, even if it's the higher.
            let mut targets: BTreeMap<ID, std::collections::BTreeSet<ID>> = BTreeMap::new();
            for object in objects.iter().flatten() {
                for (&sub, _) in object.events[ev::COLLISION].iter() {
                    let hit: Vec<ID> = match objects.get(sub as usize) {
                        Some(Some(target)) => target.children.borrow().iter().copied().collect(),
                        _ => continue,
                    };
                    for &holder in object.children.borrow().iter() {
                        targets.entry(holder).or_default().extend(hit.iter().copied());
                    }
                }
            }
            let mut holders = IndexMap::new();
            for (&holder, list) in targets.iter() {
                let own: Vec<ID> = list
                    .iter()
                    .copied()
                    .filter(|&t| t >= holder || !targets.get(&t).map_or(false, |l| l.contains(&holder)))
                    .collect();
                if !own.is_empty() {
                    holders.insert(holder as u32, Rc::new(RefCell::new(own)));
                }
            }
            event_holders[ev::COLLISION] = holders;
            for map in event_holders.iter_mut() {
                map.sort_by(|x, _, y, _| x.cmp(y));
                for list in map.values_mut() {
                    list.borrow_mut().sort();
                }
            }
            return
        }

        // Swap collision events over to targets and their children etc...
        let collision_holders = &mut event_holders[ev::COLLISION];
        let mut i = 0;
        while let Some(key) = collision_holders.get_index(i).map(|(x, _)| *x) {
            if let Some(Some(object)) = objects.get(key as usize) {
                let list = collision_holders[&key].clone();
                let mut j = 0;
                while let Some(collider) = {
                    let a = list.borrow();
                    a.get(j).copied()
                } {
                    {
                        let mut sub_list =
                            collision_holders.entry(collider as _).or_insert(Default::default()).borrow_mut();
                        for child in object.children.borrow().iter() {
                            if !sub_list.contains(child) {
                                sub_list.push(*child);
                            }
                        }
                    }
                    for child in object.children.borrow().iter().copied() {
                        let mut sub_list =
                            collision_holders.entry(child as _).or_insert(Default::default()).borrow_mut();
                        if !sub_list.contains(&collider) {
                            sub_list.push(collider);
                        }
                    }
                    j += 1;
                }
            }
            i += 1;
        }
        for (sub, list) in collision_holders.iter() {
            list.borrow_mut().retain(|x| *x >= *sub as _);
        }
        event_holders[ev::COLLISION].retain(|_, x| !x.borrow_mut().is_empty());

        // Sort all the event holder lists into ascending order
        for map in event_holders.iter_mut() {
            map.sort_by(|x, _, y, _| x.cmp(y));
            for list in map.values_mut() {
                list.borrow_mut().sort();
            }
        }
    }

    fn resize_window(&mut self, width: u32, height: u32) {
        // GameMaker only actually resizes the window if the expected (unscaled) size is changing.
        if self.unscaled_width != width || self.unscaled_height != height {
            self.unscaled_width = width;
            self.unscaled_height = height;
            self.window_inner_size = (width, height);
            self.renderer.resize_framebuffer(width, height, false);
            self.region_changed();
            let (width, height) = match self.scaling {
                Scaling::Fixed(scale) => ((f64::from(width) * scale) as u32, (f64::from(height) * scale) as u32),
                _ => (width, height),
            };
            if self.play_type != PlayType::Record {
                self.window_inner_size = (width, height);
                self.window.set_size((width as _, height as _));
            }
        }
    }

    /// gm8player: how big the picture is that's drawn to. That's not always how big it's shown: rooms set both sizes,
    /// but games can change them one by one.
    pub fn back_buffer_size(&self) -> (u32, u32) {
        self.renderer.direct3d_state().framebuffer_size()
    }

    /// Tells the renderer how big the picture is shown
    pub fn region_changed(&mut self) {
        let region = (self.unscaled_width, self.unscaled_height);
        let same = region == self.back_buffer_size();
        self.renderer.direct3d().set_region(Some(region).filter(|_| !same));
    }

    /// Changes how big the picture is that's drawn to, but not how big it's shown (GameMaker 8.2's
    /// window_resize_buffer)
    pub fn resize_back_buffer(&mut self, width: u32, height: u32) {
        let limit = self.renderer.max_texture_size();
        if width == 0 || height == 0 || width > limit || height > limit {
            return
        }
        if self.back_buffer_size() != (width, height) {
            self.renderer.resize_framebuffer(width, height, false);
            self.region_changed();
        }
        // This starts Direct3D anew, with everything in view
        self.renderer.direct3d().reset_states();
        match self.surface_target.and_then(|id| self.surfaces.get(id)) {
            Some(surface) => self.renderer.set_target(surface.atlas_ref),
            None => self.renderer.reset_target(),
        }
    }

    /// Makes the window big enough for the picture if that has a fixed scale, or exactly as big with `shrink`
    pub fn fit_window(&mut self, shrink: bool) {
        if let Scaling::Fixed(scale) = self.scaling {
            let (width, height) = (self.unscaled_width, self.unscaled_height);
            let (mut width, mut height) = ((f64::from(width) * scale) as u32, (f64::from(height) * scale) as u32);
            if !shrink {
                width = width.max(self.window_inner_size.0);
                height = height.max(self.window_inner_size.1);
            }
            self.window_inner_size = (width, height);
            self.window.set_size((width as _, height as _));
        }
    }

    pub fn decode_str<'a>(&self, string: &'a [u8]) -> Cow<'a, str> {
        match self.gm_version {
            Version::GameMaker8_0 => self.encoding.decode_without_bom_handling(string).0,
            Version::GameMaker8_1 => String::from_utf8_lossy(string),
        }
    }

    pub fn encode_str_maybe<'a>(&self, utf8: &'a str) -> Option<Cow<'a, [u8]>> {
        match self.gm_version {
            Version::GameMaker8_0 => {
                let (encoded, _, is_bad) = self.encoding.encode(utf8);
                if is_bad { None } else { Some(encoded) }
            },
            Version::GameMaker8_1 => Some(Cow::from(utf8.as_bytes())),
        }
    }

    pub fn load_room(&mut self, room_id: i32) -> Result<(), Box<dyn std::error::Error>> {
        let (room, room_state, is_stored) = if let Some(room) = self.assets.rooms.get_asset(room_id) {
            if let Some(p) = self.stored_rooms.iter().position(|x| x.id == room_id) {
                (room.clone(), self.stored_rooms.remove(p), true)
            } else {
                (
                    room.clone(),
                    RoomState {
                        instance_list: if self.gms.is_some() { InstanceList::new_gms() } else { InstanceList::new() },
                        tile_list: TileList::new(),
                        id: room_id,
                        width: room.width as _,
                        height: room.height as _,
                        speed: room.speed,
                        colour: room.bg_colour,
                        show_colour: room.clear_screen,
                        views_enabled: room.views_enabled,
                        views: room.views.clone(),
                        backgrounds: room.backgrounds.clone(),
                        caption: room.caption.clone(),
                        persistent: room.persistent,
                    },
                    false,
                )
            }
        } else {
            // If the error is ignored, the game stays in the room it's in, as in GM8
            self.scene_change = None;
            self.runtime_error(gml::Error::NonexistentAsset(asset::Type::Room, room_id), |_| {
                "going to another room".into()
            })?;
            return Ok(())
        };

        // Update this early so the other events run
        self.scene_change = None;

        // Initialize room transition surface
        let transition_kind = self.transition_kind;
        let (trans_surf_old, trans_surf_new) = if self.get_transition(transition_kind).is_some() {
            let (width, height) = self.window_inner_size;

            let make_zbuf = self.gm_version == Version::GameMaker8_1 || self.surface_fix;
            let old_surf = surface::Surface {
                width: width as _,
                height: height as _,
                atlas_ref: self.renderer.create_surface(width as _, height as _, make_zbuf)?,
            };
            let new_surf = surface::Surface {
                width: width as _,
                height: height as _,
                atlas_ref: self.renderer.create_surface(width as _, height as _, make_zbuf)?,
            };
            self.renderer.set_target(old_surf.atlas_ref);
            self.draw()?;
            self.renderer.set_target(new_surf.atlas_ref);
            (self.surfaces.put(old_surf), self.surfaces.put(new_surf))
        } else {
            (-1, -1)
        };

        // Run room end event for each instance
        self.run_other_event(5)?;
        // You can't change room during room end
        self.scene_change = None;

        // Backup persistent instances
        let persistent_instances = self.room.instance_list.remove_as_vec(|instance| instance.persistent.get());

        // Update renderer
        let (view_width, view_height) = {
            if !room_state.views_enabled {
                (room_state.width, room_state.height)
            } else {
                let xw = |view: &View| view.port_x + (view.port_w as i32);
                let yh = |view: &View| view.port_y + (view.port_h as i32);
                let x_max = room_state
                    .views
                    .iter()
                    .filter(|view| view.visible)
                    .max_by(|v1, v2| xw(v1).cmp(&xw(v2)))
                    .map(xw)
                    .unwrap_or(room_state.width as i32);
                let y_max = room_state
                    .views
                    .iter()
                    .filter(|view| view.visible)
                    .max_by(|v1, v2| yh(v1).cmp(&yh(v2)))
                    .map(yh)
                    .unwrap_or(room_state.height as i32);
                if x_max < 0 || y_max < 0 {
                    return Err(format!("Bad room width/height {},{} loading room {}", x_max, y_max, room_id).into());
                }
                (x_max, y_max)
            }
        };

        self.resize_window(view_width as u32, view_height as u32);

        // Update some stored vars
        let mut room_state = room_state;
        std::mem::swap(&mut self.room, &mut room_state);
        // `self.room` is now the room being entered and `room_state` the room
        // being left, so persistence must be tested on the room we are leaving.
        if room_state.persistent && !self.game_start {
            self.stored_rooms.push(room_state);
        }
        // clearing input here breaks direct keyboard checks, so just step instead
        // self.input.keyboard_clear_all();
        // self.input.mouse_clear_all();
        // (GameMaker 8.2 can turn this off)
        if self.gm82.core.clear_keys_between_rooms {
            self.input.step();
        }
        self.particles.effect_clear();
        self.cursor_sprite_frame = 0;

        // Load all tiles in new room
        for tile in room.tiles.iter() {
            self.room.tile_list.insert(tile.clone());
        }

        // Re-add persistent instances, overwriting any in the stored room with the same ID
        // TODO: these might not be in the right order because InstanceList::remove_as_vec is unordered?
        let readd_persistent = |list: &mut InstanceList, instances: Vec<Instance>| {
            for instance in instances {
                if let Some(i) = list.get_by_instid(instance.id.get()) {
                    list.mark_deleted(i);
                }
                list.insert(instance);
            }
        };
        // They go in after the new room's instances. GameMaker: Studio puts each before the others of its depth in its
        // drawing order (gm8player, see instancelist.rs), so they're drawn first among instances of the same depth:
        // Morning Dew's save menu is drawn over the background of its title, which is persistent and of the same depth.
        let mut persistent_instances = Some(persistent_instances);

        // Load all instances in new room, unless they already exist due to persistence
        let mut new_handles: Vec<(usize, &asset::room::Instance)> =
            if is_stored { Vec::new() } else { Vec::with_capacity(room.instances.len()) };
        if !is_stored {
            for instance in room.instances.iter() {
                if self.room.instance_list.get_by_instid(instance.id).is_none() {
                    // Get object
                    let object = match self.assets.objects.get_asset(instance.object) {
                        Some(o) => o.as_ref(),
                        _ => return Err(format!("Instance of invalid Object in room {}", room.name).into()),
                    };

                    // Add instance to list
                    new_handles.push((
                        self.room.instance_list.insert(Instance::new_ext(
                            instance.id as _,
                            Real::from(instance.x),
                            Real::from(instance.y),
                            instance.object,
                            Some(object),
                            Real::from(instance.xscale),
                            Real::from(instance.yscale),
                            (instance.blend & 0xFFFFFF) as i32,
                            Real::from(instance.blend >> 24) / Real::from(255),
                            Real::from(instance.angle),
                        )),
                        instance,
                    ));
                }
            }
        }
        if let Some(instances) = persistent_instances.take() {
            readd_persistent(&mut self.room.instance_list, instances);
        }

        for (handle, instance) in &new_handles {
            if self.room.instance_list.get(*handle).is_active() {
                if self.swap_creation_events {
                    // Run create event for this instance
                    self.run_instance_event(ev::CREATE, 0, *handle, *handle, None)?;
                }

                // Run this instance's room creation code
                let mut new_context = Context::with_single_instance(*handle);
                new_context.event_object = instance.object;
                self.run_creation_code(instance.creation.clone(), &mut new_context, |_| {
                    format!("creation code of instance {} in room {}", instance.id, room.name)
                })?;

                if !self.swap_creation_events {
                    // Run create event for this instance
                    self.run_instance_event(ev::CREATE, 0, *handle, *handle, None)?;
                }
            }
        }

        if self.game_start {
            // Run game start event for each instance
            self.run_other_event(2)?;
            self.game_start = false;
        }

        // Run room creation code
        if !is_stored {
            let dummy_instance = self
                .room
                .instance_list
                .insert_dummy(Instance::new_dummy(self.assets.objects.get_asset(0).map(|x| x.as_ref())));
            let mut new_context = Context::with_single_instance(dummy_instance);
            self.run_creation_code(room.creation_code, &mut new_context, |_| format!("room {}", room.name))?;
            self.room.instance_list.remove_dummy(dummy_instance);
        }

        // Run room start event for each instance
        self.run_other_event(4)?;

        if self.play_type != PlayType::Record {
            let w: i32 = self.window_inner_size.0.try_into().unwrap();
            let h: i32 = self.window_inner_size.1.try_into().unwrap();
            let pixels = self.renderer.get_pixels(0, 0, w, h);
            if self.ffmpeg_recorder.is_some() {
                self.ffmpeg_recorder
                    .as_mut()
                    .unwrap()
                    .stdin
                    .as_mut()
                    .expect("Failed to open stdin")
                    .write_all(&pixels)
                    .unwrap();
            }
        }

        if self.scene_change.is_some() {
            // GM8 would have a memory leak here. We're not doing that.
            if let Some(surf) = self.surfaces.remove(trans_surf_old) {
                self.renderer.delete_sprite(surf.atlas_ref);
            }
            if let Some(surf) = self.surfaces.remove(trans_surf_new) {
                self.renderer.delete_sprite(surf.atlas_ref);
            }

            // Let then next frame handle it
            Ok(())
        } else if self.gms.is_some() {
            // gm8player: GameMaker: Studio draws a room for the first time after its first step
            Ok(())
        } else {
            // Draw "frame 0", perform transition if applicable, and then return
            if self.auto_draw {
                self.draw()?;
                if let Some(transition) = self.get_transition(transition_kind) {
                    let (width, height) = self.window_inner_size;
                    self.renderer.reset_target();
                    // Here, we see the limitations of GM8's vsync.
                    // Room transitions don't have a specific framerate, they just vsync. Unfortunately, this gets
                    // messy. Instead of telling the display driver to use vsync like a sane program, GM8 manually waits
                    // for vsync before drawing. It does this by calling WaitForVBlank(DDWAITVB_BLOCKBEGIN) from
                    // DirectDraw (the only use of ddraw in the entire runner). According to experimentation, this
                    // function will wait until the next vblank, unless a vblank just happened, in which case it returns
                    // instantly. There's usually enough processing between vblanks that this isn't a problem, but when
                    // using builtin room transitions, the processing is so lightweight it will skip frames. This means
                    // the builtin transitions will run too fast.
                    // This would be hell to emulate, so let's just standardize the framerate and call it a day.
                    // Most of the builtin transitions seem to run at around 120FPS in our tests, so let's go with that.
                    const TRANSITION_FRAMERATE: u32 = 120;
                    const FRAME_TIME: Duration = Duration::from_nanos(1_000_000_000 / TRANSITION_FRAMERATE as u64);
                    let mut current_time = Instant::now();
                    let perspective = self.renderer.get_perspective();
                    // the fps of the room transition minus 1 so that we don't dump a frame immediately.
                    // If you start at 120 the transitions are 1 frame too long.
                    let mut current_frame_time: u32 = TRANSITION_FRAMERATE - 1;
                    for i in 0..self.transition_steps + 1 {
                        let progress = Real::from(i) / self.transition_steps.into();
                        if self.surface_fix {
                            self.renderer.set_perspective(false);
                            self.renderer.set_projection_ortho(
                                0.0,
                                0.0,
                                self.unscaled_width.into(),
                                self.unscaled_height.into(),
                                0.0,
                            );
                        }
                        transition(self, trans_surf_old, trans_surf_new, width as _, height as _, progress)?;
                        if self.play_type != PlayType::Record {
                            let (width, height) = self.window_size();
                            self.renderer.present(width, height, self.scaling);
                            self.capture_recording_frame(&mut current_frame_time, TRANSITION_FRAMERATE);
                            let diff = current_time.elapsed();
                            if let Some(dur) = FRAME_TIME.checked_sub(diff) {
                                gml::datetime::sleep(dur);
                            }
                        }
                        if let GameClock::SpoofedNanos(t) = &mut self.clock {
                            *t += FRAME_TIME.as_nanos();
                        }
                        current_time += FRAME_TIME;
                    }
                    if self.surface_fix {
                        self.renderer.set_perspective(perspective);
                    }
                }
            }
            if let Some(surf) = self.surfaces.remove(trans_surf_old) {
                self.renderer.delete_sprite(surf.atlas_ref);
            }
            if let Some(surf) = self.surfaces.remove(trans_surf_new) {
                self.renderer.delete_sprite(surf.atlas_ref);
            }
            self.transition_kind = 0;
            Ok(())
        }
    }

    /// Restarts the game in the same half-baked way GM8 does, including running all relevant events.
    pub fn restart(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        // Room end, game end events
        self.run_game_end_events()?;

        // gm8player: GameMaker: Studio stops every sound when the game restarts. Games count on it: Crimson Needle 3
        // forgets the song it was playing (its Game Start event resets its globals) and starts the title music again,
        // so with the old songs left playing, each F2 added one more on top.
        if let Some(runner) = self.gms.as_mut() {
            runner.audio.stop_all();
        }

        // Clear some stored variables
        self.room.instance_list = if self.gms.is_some() { InstanceList::new_gms() } else { InstanceList::new() };
        self.stored_rooms.clear();
        self.globals = DummyFieldHolder::new();
        self.game_start = true;

        // Go to first room
        self.room.id = self.room_order.first().copied().ok_or("Empty room order during Game::restart()")?;
        self.init()
    }

    pub fn load_gm_save(&mut self, path: PathBuf) -> Result<(), Box<dyn std::error::Error>> {
        use std::io::Read;
        self.input.keyboard_clear_all();
        self.input.mouse_clear_all();
        let mut file = std::fs::File::open(path)
            .map(std::io::BufReader::new)
            .map_err(|e| gml::Error::FunctionError("game_load".into(), format!("{}", e)))?;
        let mut magnum = [0u8; 4];
        file.read(&mut magnum).map_err(|e| gml::Error::FunctionError("game_load".into(), format!("{}", e)))?;
        if magnum != [0x1d, 0x02, 0x00, 0x00] {
            return Err(Box::new(gml::Error::FunctionError(
                "game_load".into(),
                "tried to load wrong version of save file".into(),
            )));
        }
        let save: GMSave = bincode::deserialize_from(file)
            .map_err(|e| gml::Error::FunctionError("game_load".into(), format!("{}", e)))?;
        save.into_game(self).map_err(|e| gml::Error::FunctionError("game_load".into(), e))?;
        self.scene_change = None;
        Ok(Default::default())
    }

    /// gm8player: runs one of the frame's events. In GameMaker: Studio, only instances that are already there when
    /// it begins run it (see instancelist.rs).
    pub fn gms_phase(&mut self, run: fn(&mut Self) -> gml::Result<()>) -> gml::Result<()> {
        let previous = self.room.instance_list.gms_begin_phase();
        let result = run(self);
        self.room.instance_list.gms_end_phase(previous);
        result
    }

    /// gm8player: GameMaker: Studio moves sprite animations on at the start of each frame, before the begin step,
    /// object by object. As an animation goes past its last frame, or before its first when going backwards, the
    /// instance's Animation End event runs.
    fn gms_animate(&mut self) -> gml::Result<()> {
        for object_id in 0..self.assets.objects.len() as ID {
            let mut iter = self.room.instance_list.iter_by_object(object_id);
            while let Some(handle) = iter.next(&self.room.instance_list) {
                let instance = self.room.instance_list.get(handle);
                let frames = Real::from(
                    self.assets.sprites.get_asset(instance.sprite_index.get()).map_or(0, |s| s.frames.len()) as f64,
                );
                let index = crate::instance::stored(instance.image_index.get() + instance.image_speed.get());
                let ended = if index >= frames {
                    instance.image_index.set(index - frames);
                    true
                } else if index < Real::from(0) {
                    instance.image_index.set(index + frames);
                    true
                } else {
                    instance.image_index.set(index);
                    false
                };
                if ended {
                    self.run_instance_event(ev::OTHER, 7, handle, handle, None)?;
                }
            }
        }
        Ok(())
    }

    /// gm8player: shows the game information, if there is any. Only the text: the window it has in GM8 is the app's.
    pub fn show_information(&mut self) {
        if !self.information.is_empty() {
            self.ask(dialogs::Dialog::Message { text: self.information.clone() });
        }
    }

    /// Runs a frame loop and draws the screen. Exits immediately, without waiting for any FPS limitation.
    pub fn frame(&mut self) -> gml::Result<()> {
        // gm8player: GameMaker: Studio's audio fades (see gms/kernel.rs) and answers to web requests (see gms/web.rs)
        if self.gms.is_some() {
            self.gms_frame();
            self.gms_web_events()?;
            if self.scene_change.is_some() {
                return Ok(());
            }
        }

        if self.esc_close_game && self.input.keyboard_lastkey() == input::Button::Escape as u8 {
            self.scene_change = Some(SceneChange::End);
            return Ok(());
        }
        if self.f1_help_menu && self.input.keyboard_check_pressed(input::Button::F1 as u8) {
            self.show_information();
        }

        // gm8player: GameMaker: Studio moves sprite animations on first
        if self.gms.is_some() {
            self.gms_phase(Self::gms_animate)?;
            if self.scene_change.is_some() {
                return Ok(());
            }
        }

        // Update xprevious and yprevious for all instances
        let mut iter = self.room.instance_list.iter_by_drawing();
        while let Some(instance) = iter.next(&self.room.instance_list).map(|x| self.room.instance_list.get(x)) {
            instance.xprevious.set(instance.x.get());
            instance.yprevious.set(instance.y.get());
            // gm8player: in GameMaker: Studio, the position can stay outside of 0 to 1 (see gms_follow_path)
            let position = instance.path_position.get();
            let previous = if self.gms.is_some() { position } else { position.clamp(0.into(), 1.into()) };
            instance.path_positionprevious.set(previous);
        }

        // Begin step trigger events
        self.run_triggers(trigger::TriggerTime::BeginStep)?;
        if self.scene_change.is_some() {
            return Ok(());
        }

        // Begin step event
        self.run_object_event(ev::STEP, 1, None)?;
        if self.scene_change.is_some() {
            return Ok(());
        }

        // Advance timelines for all instances
        let mut iter = self.room.instance_list.iter_by_drawing();
        while let Some(handle) = iter.next(&self.room.instance_list) {
            let instance = self.room.instance_list.get(handle);
            let object_index = instance.object_index.get();
            if instance.timeline_running.get() {
                if let Some(timeline) = self.assets.timelines.get_asset(instance.timeline_index.get()) {
                    let moments = timeline.moments.clone();
                    let timeline_len = Real::from(*moments.borrow().keys().max().unwrap_or(&0));
                    let old_position = instance.timeline_position.get();
                    let speed = instance.timeline_speed.get();
                    let new_position = old_position + speed;

                    if new_position > timeline_len && instance.timeline_loop.get() {
                        if speed >= Real::from(0) {
                            instance.timeline_position.set(Real::from(0));
                        } else {
                            instance.timeline_position.set(timeline_len);
                        }
                    } else {
                        instance.timeline_position.set(new_position)
                    }

                    if timeline_len >= Real::from(0) {
                        if speed > Real::from(0) {
                            for (_, tree) in moments
                                .borrow()
                                .iter()
                                .filter(|(&x, _)| Real::from(x) >= old_position && Real::from(x) < new_position)
                            {
                                self.execute_tree(tree.clone(), handle, handle, 0, 0, object_index)?;
                            }
                        } else if speed < Real::from(0) {
                            for (_, tree) in moments
                                .borrow()
                                .iter()
                                .filter(|(&x, _)| Real::from(x) <= old_position && Real::from(x) > new_position)
                                .rev()
                            {
                                self.execute_tree(tree.clone(), handle, handle, 0, 0, object_index)?;
                            }
                        }
                    }
                }
            }
        }

        if self.scene_change.is_some() {
            return Ok(());
        }

        // Alarm events
        self.gms_phase(Self::run_alarms)?;
        if self.scene_change.is_some() {
            return Ok(());
        }

        // Key events
        self.gms_phase(Self::run_keyboard_events)?;
        if self.scene_change.is_some() {
            return Ok(());
        }

        // Key press events
        self.gms_phase(Self::run_key_press_events)?;
        if self.scene_change.is_some() {
            return Ok(());
        }

        // Key release events
        self.gms_phase(Self::run_key_release_events)?;
        if self.scene_change.is_some() {
            return Ok(());
        }

        // All mouse events
        self.gms_phase(Self::run_mouse_events)?;
        if self.scene_change.is_some() {
            return Ok(());
        }

        // Step trigger events
        self.run_triggers(trigger::TriggerTime::Step)?;
        if self.scene_change.is_some() {
            return Ok(());
        }

        // gm8player: GameMaker: Studio's instances leave or move in its lists before the step and the drawing (see
        // instancelist.rs)
        self.room.instance_list.gms_process();

        // Step event
        self.run_object_event(ev::STEP, 0, None)?;
        if self.scene_change.is_some() {
            return Ok(());
        }

        // Movement: apply friction, gravity, and hspeed/vspeed
        self.process_speeds();
        if self.gms.is_some() {
            // gm8player: GameMaker: Studio moves the oldest instances first
            for handle in self.room.instance_list.draw_order_backwards() {
                if self.room.instance_list.get(handle).is_active() && self.apply_speeds(handle) {
                    // Path end event
                    self.run_instance_event(ev::OTHER, 8, handle, handle, None)?;
                }
            }
        } else {
            let mut iter = self.room.instance_list.iter_by_drawing();
            while let Some(handle) = iter.next(&self.room.instance_list) {
                if self.apply_speeds(handle) {
                    // Path end event
                    self.run_instance_event(ev::OTHER, 8, handle, handle, None)?;
                }
            }
        }

        // Outside room, intersect boundary, outside/intersect view
        self.gms_phase(Self::run_bound_events)?;
        if self.scene_change.is_some() {
            return Ok(());
        }

        // Run collision events
        self.gms_phase(Self::run_collisions)?;
        if self.scene_change.is_some() {
            return Ok(());
        }

        // End step trigger events
        self.run_triggers(trigger::TriggerTime::EndStep)?;
        if self.scene_change.is_some() {
            return Ok(());
        }

        // End step event
        self.run_object_event(ev::STEP, 2, None)?;
        if self.scene_change.is_some() {
            return Ok(());
        }

        self.particles.auto_update_systems(&mut self.rand);

        // Clear out any deleted instances
        self.room.instance_list.remove_with(|instance| instance.state.get() == InstanceState::Deleted);

        self.room.instance_list.gms_process();

        // Draw everything, including running draw events
        if self.auto_draw {
            self.draw()?;
        }

        // Move backgrounds
        for bg in self.room.backgrounds.iter_mut() {
            bg.x_offset += bg.hspeed;
            bg.y_offset += bg.vspeed;
        }

        // Advance sprite animations
        let mut iter = self.room.instance_list.iter_by_drawing();
        while let Some(handle) = iter.next(&self.room.instance_list).filter(|_| self.gms.is_none()) {
            let instance = self.room.instance_list.get(handle);
            let new_index = instance.image_index.get() + instance.image_speed.get();
            instance.image_index.set(new_index);
            let frame_count = self
                .assets
                .sprites
                .get_asset(instance.sprite_index.get())
                .map(|s| s.frames.len() as f64)
                .unwrap_or(0.0);
            if new_index.into_inner() >= frame_count {
                instance.image_index.set(new_index - Real::from(frame_count));
                self.run_instance_event(ev::OTHER, 7, handle, handle, None)?; // animation end event
            }
        }
        self.cursor_sprite_frame += 1;

        // Tell renderer to finish the frame
        if self.auto_draw && self.scene_change.is_none() && self.play_type != PlayType::Record {
            let (width, height) = self.window_size();
            self.renderer.present(width, height, self.scaling);
        }

        // Clear inputs for this frame
        self.input.step();

        Ok(())
    }

    pub fn process_window_events(&mut self) {
        self.input.mouse_step();
        self.window.poll_events();
        match self.play_type {
            PlayType::Normal => {
                for (press, vk) in std::mem::take(&mut self.simulated_keys) {
                    if press {
                        self.input.button_press(vk, true);
                    } else {
                        self.input.button_release(vk, true);
                    }
                }
                // gm8player: what a GameMaker: Studio game's keyboard_key_press and keyboard_key_release did in the
                // last frame (see gms/kernel.rs)
                if let Some(runner) = self.gms.as_mut() {
                    for (press, vk) in std::mem::take(&mut runner.state.key_messages) {
                        if press {
                            self.input.key_message(vk);
                        } else {
                            self.input.key_up_message(vk);
                        }
                    }
                }
                // gm8player: input goes through `apply_input`, so that it can be recorded for bug reports. One being
                // played back brings what the player did then instead (see report.rs).
                let mut close = false;
                let mut inputs = Vec::new();
                match crate::report::begin_poll() {
                    Some(replayed) => {
                        close = self.window.events().into_iter().any(|event| matches!(event, Event::CloseRequest));
                        inputs = replayed;
                        inputs.iter().for_each(|&input| self.apply_input(input));
                    },
                    None => {
                        for input in crate::devtest::take_inputs() {
                            self.apply_input(input);
                            inputs.push(input);
                        }
                        let events: Vec<Event> = self.window.events().into_iter().copied().collect();
                        for event in events {
                            let input = match event {
                                Event::KeyboardDown(key) => report::Input::KeyDown(input::ramen2vk(key)),
                                Event::KeyboardUp(key) => report::Input::KeyUp(input::ramen2vk(key)),
                                Event::MouseMove((x, y)) => {
                                    let (x, y) = self.window_to_game(i32::from(x), i32::from(y));
                                    report::Input::MouseMove(x, y)
                                },
                                Event::MouseDown(button) => report::Input::MouseDown(input::ramen2mb(button)),
                                Event::MouseUp(button) => report::Input::MouseUp(input::ramen2mb(button)),
                                Event::ScrollUp => report::Input::WheelUp,
                                Event::ScrollDown => report::Input::WheelDown,
                                Event::Resize((width, height)) => report::Input::Resize(width as _, height as _),
                                Event::CloseRequest => {
                                    close = true;
                                    continue
                                },
                                _ => continue,
                            };
                            self.apply_input(input);
                            inputs.push(input);
                        }
                    },
                }
                if close {
                    self.apply_input(report::Input::Close);
                    inputs.push(report::Input::Close);
                }
                crate::report::note_inputs(&inputs);
            },
            _ => (),
        }
        // gm8player: tell the touch controls where the game is drawn (see `on_display`)
        if let Some(rect) = self.display_rect() {
            set_display_rect(rect);
        }
    }

    /// gm8player: something the player did, from the window, a test's script or a bug report being played back
    fn apply_input(&mut self, input: report::Input) {
        match input {
            report::Input::KeyDown(vk) => {
                self.input.button_press(vk, true);
                // and the character it types (keyboard_lastchar, keyboard_string)
                self.input.type_key(vk);
            },
            report::Input::KeyUp(vk) => self.input.button_release(vk, true),
            report::Input::MouseMove(x, y) => self.input.mouse_move_to((x, y)),
            report::Input::MouseDown(button) => self.input.mouse_press(button, true),
            report::Input::MouseUp(button) => self.input.mouse_release(button, true),
            report::Input::WheelUp => self.input.mouse_scroll_up(),
            report::Input::WheelDown => self.input.mouse_scroll_down(),
            report::Input::Resize(width, height) => self.window_inner_size = (width, height),
            report::Input::Close => self.request_close(),
        }
    }

    /// The window is being closed, by the user or (on Android) from the app's menu. Local change, not upstream (which
    /// always ends the game): like GM8, a game that treats the close button as <Esc> gets an Esc press instead, so its
    /// own code can end it. Games often save or tidy up there, e.g. delete a file that otherwise makes the next start
    /// carry on from the last save. Unlike GM8, a game that is still running a moment later is ended anyway (see
    /// `run`), so a game can always be closed.
    pub fn request_close(&mut self) {
        if self.treat_close_as_esc && self.close_pressed_esc.is_none() {
            let esc = input::Button::Escape as u8;
            self.input.button_press(esc, true);
            self.input.button_release(esc, true);
            self.close_pressed_esc = Some(Instant::now());
        } else {
            self.close_requested = true;
        }
    }

    pub fn call_external(&mut self, id: i32, context: &mut Context, args: &[gml::Value]) -> gml::Result<gml::Value> {
        if crate::devtest::logs_dll_calls() {
            let label = self.externals.get_external(id).map(|e| (e.signature.dll.clone(), e.signature.symbol.clone()));
            let result = self.call_external_inner(id, context, args);
            if let Some((dll, sym)) = label {
                crate::devtest::log_dll_call(&dll, &sym, args, &result);
            }
            return result
        }
        self.call_external_inner(id, context, args)
    }

    fn call_external_inner(&mut self, id: i32, context: &mut Context, args: &[gml::Value]) -> gml::Result<gml::Value> {
        use external::dll;
        if let Some(external) = self.externals.get_external(id) {
            if args.len() != external.signature.type_args.len() {
                return Ok(Default::default()); // unfortunately required
            }
            let convert_args = || {
                args.iter()
                    .zip(&external.signature.type_args)
                    .map(|(a, t)| match (a, t) {
                        (gml::Value::Real(x), dll::ValueType::Real) => dll::Value::Real((*x).into()),
                        (gml::Value::Str(_), dll::ValueType::Real) => dll::Value::Real(0.0),
                        (gml::Value::Str(s), dll::ValueType::Str) => {
                            dll::Value::Str(dll::PascalString::new(s.as_ref()))
                        },
                        (gml::Value::Real(_), dll::ValueType::Str) => dll::Value::Str(dll::PascalString::empty()),
                    })
                    .collect::<Vec<_>>()
            };
            match &external.call {
                external::Call::Dummy(x) => Ok(x.clone()),
                &external::Call::Emulated(func) => func.invoke(self, context, args),
                external::Call::Native(_) => {
                    let args = convert_args();
                    Ok(self.externals.call_native(id as _, &args).into())
                },
                external::Call::Ipc(_) => {
                    let args = convert_args();
                    Ok(self.externals.call_ipc(id as _, &args).into())
                },
            }
        } else {
            Ok(Default::default()) // unfortunately required
        }
    }

    /// Runs an ExtensionFunction by its ID
    pub fn run_extension_function(
        &mut self,
        id: usize,
        context: &mut Context,
        args: [gml::Value; 16],
        arg_count: usize,
    ) -> gml::Result<gml::Value> {
        match &self.extension_functions[id] {
            Some(ExtensionFunction::Dll(sym, id)) => {
                let sym = sym.clone();
                let id = *id;
                self.call_external(id, context, &args[..arg_count])
                    .map(gml::Value::from)
                    .map_err(|err| gml::Error::ExternalFunction(sym, err.to_string()))
            },
            Some(ExtensionFunction::Gml(gml)) => {
                let instructions = gml.clone();
                self.execute_with_arguments(&instructions, context, args, arg_count)
            },
            None => Ok(Default::default()), // unfortunately required
        }
    }

    /// Starts the game, loading the first room. Does not need to be called immediately before loading a savestate.
    pub fn init(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        // Library initialization code
        for i in 0..self.library_init_strings.len() {
            let dummy_instance = self
                .room
                .instance_list
                .insert_dummy(Instance::new_dummy(self.assets.objects.get_asset(0).map(|x| x.as_ref())));
            let code = self.compiler.compile(&self.library_init_strings[i]).map_err(|e| e.to_string());
            self.run_creation_code(code, &mut Context::with_single_instance(dummy_instance), |_| {
                "initialization of an action library".into()
            })?;
            self.room.instance_list.remove_dummy(dummy_instance);
        }

        // Extension initializers
        for i in 0..self.extension_initializers.len() {
            let dummy_instance = self
                .room
                .instance_list
                .insert_dummy(Instance::new_dummy(self.assets.objects.get_asset(0).map(|x| x.as_ref())));
            let result = self.run_extension_function(
                self.extension_initializers[i],
                &mut Context::with_single_instance(dummy_instance),
                Default::default(),
                0,
            );
            if let Err(error) = result {
                self.runtime_error(error, |_| "initialization of an extension".into())?;
            }
            self.room.instance_list.remove_dummy(dummy_instance);
        }

        // Load first room
        self.load_room(self.room.id)
    }

    /// Gets the whole String to be used as the window title, including score and lives if applicable
    pub fn get_window_title(&self) -> Cow<'_, str> {
        use std::fmt::Write;

        let show_score = self.score_capt_d && (self.has_set_show_score || self.score > 0);
        if show_score || self.lives_capt_d {
            let mut caption = self.decode_str(self.room.caption.as_ref()).into_owned();
            // write!() on a String never panics
            if show_score {
                write!(caption, " {}{}", self.decode_str(self.score_capt.as_ref()), self.score).unwrap();
            }
            if self.lives_capt_d {
                write!(caption, " {}{}", self.decode_str(self.lives_capt.as_ref()), self.lives).unwrap();
            }
            caption.into()
        } else {
            self.decode_str(self.room.caption.as_ref())
        }
    }

    // Plays the game normally
    pub fn run(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        // gm8player: what the player does is recorded for bug reports, and one is saved if the game stops with an
        // error (see report.rs)
        let start = report::Start { clock: self.clock.as_nanos(), zone: 0, seed: self.rand.seed() };
        if let Some(start) = report::begin_run(start) {
            self.clock = GameClock::SpoofedNanos(start.clock);
            self.rand.set_seed(start.seed);
        }
        let result = self.run_until_end();
        if let Err(error) = &result {
            crate::report::save_after_error(self, &error.to_string());
        }
        crate::report::end_run();
        result
    }

    fn run_until_end(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        self.init()?;
        handle_scene_change!(self);

        let mut time_now = Instant::now();
        let mut time_last = time_now;
        let mut current_frame_time: u32 = 0;
        loop {
            crate::devtest::before_frame(self);
            self.process_window_events();

            self.frame()?;

            let replay_over = crate::report::after_frame(self);
            if crate::devtest::after_frame(self) || replay_over {
                break Ok(self.run_game_end_events()?);
            }

            self.capture_recording_frame(&mut current_frame_time, self.room.speed);
            if let Some(SceneChange::End) = self.scene_change {
                println!("game ending");
                if let Some(recorder) = self.ffmpeg_recorder.take() {
                    self.stop_recording_capture(recorder);
                }
            }
            handle_scene_change!(self);

            // Closing the window pressed Esc, but the game is still running a second later: end it (see request_close)
            if self.close_pressed_esc.map_or(false, |pressed| pressed.elapsed() >= Duration::from_secs(1)) {
                self.close_requested = true;
            }

            // Exit if the window was closed by the user, such as by pressing 'X'
            if self.close_requested {
                break Ok(self.run_game_end_events()?);
            }

            // frame limiter
            let diff = Instant::now().duration_since(time_now);
            let duration = Duration::from_nanos(1_000_000_000 / self.room.speed as u64);
            if let GameClock::SpoofedNanos(t) = &mut self.clock {
                *t += duration.as_nanos();
                self.fps = self.room.speed.into();
            } else {
                // gm8 just ignores any leftover time after a second has passed, so we do the same
                if time_now.duration_since(time_last) >= Duration::from_secs(1) {
                    time_last = time_now;
                    self.fps = self.frame_counter;
                    self.frame_counter = 0;
                }
            }
            self.frame_counter += 1;

            if let (Some(time), true) = (duration.checked_sub(diff), self.frame_limiter) {
                gml::datetime::sleep(time);
                time_now += duration;
            } else {
                time_now = Instant::now();
            }
        }
    }

    fn capture_recording_frame(&mut self, current_frame_time: &mut u32, game_speed: u32) {
        if let Some(ffmpeg_recorder) = self.ffmpeg_recorder.as_mut() {
            while *current_frame_time < 50 {
                if self.scene_change.is_none() {
                    let w: i32 = self.window_inner_size.0.try_into().unwrap();
                    let h: i32 = self.window_inner_size.1.try_into().unwrap();
                    let pixels = self.renderer.get_pixels(0, 0, w, h);
                    let stdin = ffmpeg_recorder.stdin.as_mut().expect("Failed to open stdin");
                    stdin.write_all(&pixels).unwrap();
                }
                *current_frame_time += game_speed;
                self.audio.capture_audio();
            }

            *current_frame_time -= 50;
        }
    }

    pub fn set_input_from_frame(&mut self, frame: &crate::game::replay::Frame) {
        for ev in frame.events.iter() {
            self.stored_events.push_back(ev.clone());
        }

        if let Some(seed) = &frame.new_seed {
            match seed {
                FrameRng::Override(new_seed) => self.rand.set_seed(*new_seed),
                FrameRng::Increment(count) => for _ in 0..*count { self.rand.cycle(); },
            }
        }

        if let Some(time) = frame.new_time {
            self.clock = GameClock::SpoofedNanos(time);
        }

        self.input.mouse_move_to((frame.mouse_x as i32, frame.mouse_y as i32));
        for ev in frame.inputs.iter() {
            match ev {
                replay::Input::KeyPress(v) => {
                    self.input.button_press(*v as u8, true);
                    self.input.type_key(*v as u8);
                },
                replay::Input::KeyRelease(v) => self.input.button_release(*v as u8, true),
                replay::Input::MousePress(b) => self.input.mouse_press(*b as i8, true),
                replay::Input::MouseRelease(b) => self.input.mouse_release(*b as i8, true),
                replay::Input::MouseWheelUp => self.input.mouse_scroll_up(),
                replay::Input::MouseWheelDown => self.input.mouse_scroll_down(),
            }
        }
    }

    // Replays some recorded inputs to the game
    pub fn replay(
        mut self,
        replay: Replay,
        output_bin: Option<PathBuf>,
        start_save_path: Option<&PathBuf>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut frame_count: usize = 0;
        self.rand.set_seed(replay.start_seed);
        self.clock = GameClock::SpoofedNanos(replay.start_time);
        let mut current_frame_time: u32 = 0;

        // the tas ui creates some sprites, so as a hotfix we need to generate them here too
        // TODO don't
        for _ in 0..2 {
            self.renderer.upload_sprite(Box::new([0, 0, 0, 0]), 1, 1, 0, 0).expect("Failed to upload blank sprite");
        }

        let mut clean_state = true;
        if start_save_path.is_some() {
            let mut save_buffer = savestate::Buffer::new();
            match SaveState::from_file(start_save_path.unwrap(), &mut save_buffer) {
                Ok(state) => {
                    let (rep, ren) = state.clone().load_into(&mut self);
                    if !replay.contains_part(&rep) {
                        panic!("Savestate is not part of replay");
                    }

                    frame_count = rep.frame_count();
                    clean_state = state.clean_state;
                    self.renderer.set_state(&ren);
                },
                Err(e) => {
                    panic!("(Fatal) Error loading savestate file: {:?}", e);
                },
            }
        } else {
            for ev in replay.startup_events.iter() {
                self.stored_events.push_back(ev.clone());
            }
            self.init()?;
            handle_scene_change!(self);
        }

        let mut time_now = Instant::now();
        return loop {
            self.window.poll_events();
            self.input.mouse_step();

            if self.frame_limit_at > 0 && frame_count == self.frame_limit_at || frame_count == replay.frame_count() {
                if let Some(bin) = &output_bin {
                    if start_save_path.is_some() {
                        // Store the current framebuffer since it's used by the savestate.
                        // Only matters if there already is a framebuffer stored which is the case when loading a savestate.
                        self.renderer.resize_framebuffer(self.renderer.stored_size().0, self.renderer.stored_size().1, true);
                    }
                    let render_state = self.renderer.state();
                    let mut new_replay = replay.clone();
                    new_replay.truncate_frames(frame_count);
                    match SaveState::from(&self, new_replay, render_state, clean_state)
                        .save_to_file(bin, &mut savestate::Buffer::new())
                    {
                        Ok(()) => break Ok(()),
                        Err(e) => break Err(format!("Error saving to {:?}: {:?}", output_bin, e).into()),
                    }
                }
                if let Some(recorder) = self.ffmpeg_recorder.take() {
                    self.stop_recording_capture(recorder);
                    break Ok(());
                }
            }

            if let Some(frame) = replay.get_frame(frame_count) {
                if !self.stored_events.is_empty() {
                    break Err(format!(
                        "ERROR: {} stored events remaining at beginning of frame {}; aborting",
                        self.stored_events.len(),
                        frame_count,
                    )
                    .into());
                }

                self.set_input_from_frame(frame);
            }

            self.frame()?;
            self.capture_recording_frame(&mut current_frame_time, self.room.speed);

            match self.scene_change {
                Some(SceneChange::Room(id)) => self.load_room(id)?,
                Some(SceneChange::Restart) => self.restart()?,
                Some(SceneChange::End) => self.restart()?,
                Some(SceneChange::Load(ref mut path)) => {
                    let path = std::mem::take(path);
                    self.load_gm_save(path)?
                },
                None => (),
            }

            // exit if X pressed or game_end() invoked
            if self.close_requested {
                break Ok(self.run_game_end_events()?);
            }

            // frame limiter
            let diff = Instant::now().duration_since(time_now);
            let duration = Duration::from_nanos(1_000_000_000 / self.room.speed as u64);
            if let GameClock::SpoofedNanos(t) = &mut self.clock {
                *t += duration.as_nanos();
            }

            if self.frame_counter == self.room.speed {
                self.fps = self.room.speed;
                self.frame_counter = 0;
            }
            self.frame_counter += 1;

            self.frame_limiter |= frame_count == self.frame_limit_at && self.frame_limit_at != 0;

            if let (Some(time), true) = (duration.checked_sub(diff), self.frame_limiter) {
                gml::datetime::sleep(time);
                time_now += duration;
            } else {
                time_now = Instant::now();
            }

            frame_count += 1;
        };
    }

    fn stop_recording_capture(&mut self, recorder: Child) {
        recorder.wait_with_output().expect("video recorder should close");
        self.audio.stop_audio_capture();

        //combine audio and video capture into one file
        Command::new("ffmpeg")
            .arg("-y")
            .arg("-i")
            .arg("capture.mkv")
            .arg("-i")
            .arg("capture.flac")
            .arg("-c")
            .arg("copy")
            .arg("--")
            .arg("tas recording.mkv")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .expect("Failed to open FFmpeg stdin")
            .wait_with_output()
            .expect("ffmpeg recorder should close");
    }

    /// gm8player: the window's size. It isn't the one the game sees while a bug report from a phone is played back.
    pub fn window_size(&self) -> (u32, u32) {
        if report::from_elsewhere() { (self.unscaled_width, self.unscaled_height) } else { self.window_inner_size }
    }

    /// Where the game's picture is in the window: left, top, width and height. On Android the game is scaled to fit
    /// the screen with its aspect ratio kept, then zoomed as the player chose (see the renderer's `present` and
    /// zoom.rs); elsewhere the window shows the game at its own size, and there is nothing to work out (`None`).
    fn display_rect(&self) -> Option<(i32, i32, i32, i32)> {
        if !cfg!(target_os = "android") {
            return None
        }
        let (window_w, window_h) = (self.window_inner_size.0 as i32, self.window_inner_size.1 as i32);
        let (game_w, game_h) = (self.unscaled_width as i32, self.unscaled_height as i32);
        if window_w <= 0 || window_h <= 0 || game_w <= 0 || game_h <= 0 {
            return None
        }
        let fitted_w = window_h * game_w / game_h;
        let fitted = if fitted_w < window_w {
            ((window_w - fitted_w) / 2, 0, fitted_w, window_h)
        } else {
            let fitted_h = window_w * game_h / game_w;
            (0, (window_h - fitted_h) / 2, window_w, fitted_h)
        };
        Some(crate::zoom::apply(fitted))
    }

    /// Where a point in the window is in the game's own pixels (see `display_rect`)
    fn window_to_game(&self, x: i32, y: i32) -> (i32, i32) {
        match self.display_rect() {
            Some((left, top, w, h)) => {
                let (game_w, game_h) = (self.unscaled_width as i32, self.unscaled_height as i32);
                ((x - left) * game_w / w.max(1), (y - top) * game_h / h.max(1))
            },
            None => (x, y),
        }
    }

    // Gets the mouse position in room coordinates
    pub fn get_mouse_in_room(&self) -> (i32, i32) {
        let (x, y) = (self.input.mouse_x(), self.input.mouse_y());
        self.translate_screen_to_room(x, y)
    }

    // Gets the previous mouse position in room coordinates
    pub fn get_mouse_previous_in_room(&self) -> (i32, i32) {
        let (x, y) = (self.input.mouse_x_previous(), self.input.mouse_y_previous());
        self.translate_screen_to_room(x, y)
    }

    // Translates screen coordinates to room coordinates
    pub fn translate_screen_to_room(&self, x: i32, y: i32) -> (i32, i32) {
        if self.room.views_enabled {
            match self.room.views.iter().rev().find(|view| view.visible && view.contains_point(x, y)) {
                Some(view) => view.transform_point(x, y),
                None => match self.room.views.iter().find(|view| view.visible) {
                    Some(view) => view.transform_point(x, y),
                    None => (x, y),
                },
            }
        } else {
            (x, y)
        }
    }

    // Checks for collision between two instances
    /// gm8player: whether a GameMaker: Studio sprite's mask is precise. Other masks collide with their bounding box.
    fn gms_precise(&self, sprite_index: i32) -> bool {
        self.gms.as_ref().map_or(false, |r| {
            usize::try_from(sprite_index).ok().and_then(|i| r.state.precise_sprites.get(i)).copied().unwrap_or(false)
        })
    }

    /// gm8player: the sprite an instance collides with
    fn mask_sprite(&self, inst: &Instance) -> Option<(i32, &asset::Sprite)> {
        let index = if inst.mask_index.get() < 0 { inst.sprite_index.get() } else { inst.mask_index.get() };
        self.assets.sprites.get_asset(index).map(|s| (index, s.as_ref()))
    }

    /// gm8player: whether an instance's precise mask covers a point, in GameMaker: Studio. The point is rounded to whole
    /// pixels, halves to even, then turned into the mask's own pixels by the instance's 32-bit angle and its scale.
    /// Fitted to every grid of points the real runner tested in gmsref/reference.txt.
    fn gms_mask_hit(inst: &Instance, sprite: &asset::Sprite, px: f64, py: f64) -> bool {
        let Some(collider) = GmsMask::collider(inst, sprite) else { return false };
        let round = GmsMask::round;
        let (wx, wy) = (round(px) - inst.x.get().into_inner(), round(py) - inst.y.get().into_inner());
        let angle = inst.image_angle.get();
        let (rx, ry) = if angle == Real::from(0.0) {
            (wx, wy)
        } else {
            let r = crate::instance::gms_radians(angle);
            let (cos, sin) = (crate::instance::cos32(r) as f64, crate::instance::sin32(r) as f64);
            (wx * cos - wy * sin, wx * sin + wy * cos)
        };
        let lx = (rx / inst.image_xscale.get().into_inner() + f64::from(sprite.origin_x)).floor();
        let ly = (ry / inst.image_yscale.get().into_inner() + f64::from(sprite.origin_y)).floor();
        if !(lx >= 0.0 && ly >= 0.0 && lx < f64::from(collider.width) && ly < f64::from(collider.height)) {
            return false
        }
        collider.data.get(ly as usize * collider.width as usize + lx as usize).copied().unwrap_or(false)
    }

    /// gm8player: GameMaker: Studio's collision between two instances: their bounding boxes overlap, and if one of the
    /// masks is precise, both masks cover a pixel that is in both boxes
    fn gms_check_collision(&self, i1: usize, i2: usize) -> bool {
        let (inst1, inst2) = (self.room.instance_list.get(i1), self.room.instance_list.get(i2));
        let (Some((m1, sprite1)), Some((m2, sprite2))) = (self.mask_sprite(inst1), self.mask_sprite(inst2)) else {
            return false
        };
        inst1.update_bbox(Some(sprite1));
        inst2.update_bbox(Some(sprite2));
        if inst1.bbox_right < inst2.bbox_left
            || inst2.bbox_right < inst1.bbox_left
            || inst1.bbox_bottom < inst2.bbox_top
            || inst2.bbox_bottom < inst1.bbox_top
        {
            return false
        }
        let (p1, p2) = (self.gms_precise(m1), self.gms_precise(m2));
        if !p1 && !p2 {
            return true
        }
        let (Some(mask1), Some(mask2)) = (GmsMask::new(inst1, sprite1, p1), GmsMask::new(inst2, sprite2, p2)) else {
            return false
        };
        let top = inst1.bbox_top.get().max(inst2.bbox_top.get());
        let bottom = inst1.bbox_bottom.get().min(inst2.bbox_bottom.get());
        let left = inst1.bbox_left.get().max(inst2.bbox_left.get());
        let right = inst1.bbox_right.get().min(inst2.bbox_right.get());
        (top..=bottom).any(|y| (left..=right).any(|x| mask1.covers(x, y) && mask2.covers(x, y)))
    }

    /// gm8player: GameMaker: Studio's collision with a point: in the bounding box (so 79.5 is in a box whose right edge
    /// is 79), and with `precise`, on a precise mask
    fn gms_check_collision_point(&self, inst: usize, x: f64, y: f64, precise: bool) -> bool {
        let inst = self.room.instance_list.get(inst);
        let Some((index, sprite)) = self.mask_sprite(inst) else { return false };
        inst.update_bbox(Some(sprite));
        let inside = x >= f64::from(inst.bbox_left.get())
            && x < f64::from(inst.bbox_right.get()) + 1.0
            && y >= f64::from(inst.bbox_top.get())
            && y < f64::from(inst.bbox_bottom.get()) + 1.0;
        inside && (!precise || !self.gms_precise(index) || Self::gms_mask_hit(inst, sprite, x, y))
    }

    /// gm8player: GameMaker: Studio's collision with a rectangle (left, top, right, bottom): it covers the points from
    /// its left to its right edge as collision_point takes them, and for a precise mask, the pixels from its corners
    /// rounded halves to even
    pub fn gms_check_collision_rectangle(&self, inst: usize, rect: (f64, f64, f64, f64), precise: bool) -> bool {
        let inst = self.room.instance_list.get(inst);
        let Some((index, sprite)) = self.mask_sprite(inst) else { return false };
        inst.update_bbox(Some(sprite));
        let (left, right) = (inst.bbox_left.get(), inst.bbox_right.get());
        let (top, bottom) = (inst.bbox_top.get(), inst.bbox_bottom.get());
        let (rl, rt, rr, rb) = rect;
        if !(rr >= f64::from(left) && rl < f64::from(right) + 1.0 && rb >= f64::from(top) && rt < f64::from(bottom) + 1.0)
        {
            return false
        }
        if !precise || !self.gms_precise(index) {
            return true
        }
        let round = |v: f64| (if (v - v.trunc()).abs() == 0.5 { 2.0 * (v / 2.0).round() } else { v.round() }) as i64;
        let (x0, x1) = (round(rl).max(left.into()), round(rr).min(right.into()));
        let (y0, y1) = (round(rt).max(top.into()), round(rb).min(bottom.into()));
        (y0..=y1).any(|y| (x0..=x1).any(|x| Self::gms_mask_hit(inst, sprite, x as f64, y as f64)))
    }

    /// gm8player: an instance scaled to nothing never collides in GameMaker 8.2. (Before that, the runner tried to divide
    /// by the scale and skipped the rest of the frame.)
    fn never_collides(&self, instance: &Instance) -> bool {
        self.is_gm82 && instance.image_xscale.get() * instance.image_yscale.get() == Real::from(0.0)
    }

    pub fn check_collision(&self, i1: usize, i2: usize) -> bool {
        // Don't check for collision with yourself
        if i1 == i2 {
            return false;
        }
        if self.gms.is_some() {
            return self.gms_check_collision(i1, i2)
        }
        // Get the sprite masks we're going to use and update instances' bbox vars
        let inst1 = self.room.instance_list.get(i1);
        let inst2 = self.room.instance_list.get(i2);
        if self.never_collides(inst1) || self.never_collides(inst2) {
            return false
        }
        let sprite1 = self
            .assets
            .sprites
            .get_asset(if inst1.mask_index.get() < 0 { inst1.sprite_index.get() } else { inst1.mask_index.get() })
            .map(|x| x.as_ref());
        let sprite2 = self
            .assets
            .sprites
            .get_asset(if inst2.mask_index.get() < 0 { inst2.sprite_index.get() } else { inst2.mask_index.get() })
            .map(|x| x.as_ref());
        inst1.update_bbox(sprite1);
        inst2.update_bbox(sprite2);

        // First, an AABB. This is specifically matching how it's coded in GM8 runner.
        if inst1.bbox_right < inst2.bbox_left
            || inst2.bbox_right < inst1.bbox_left
            || inst1.bbox_bottom < inst2.bbox_top
            || inst2.bbox_bottom < inst1.bbox_top
        {
            return false;
        }

        // AABB passed - now we do precise pixel checks in the intersection of the two rectangles.
        // Collision cannot be true if either instance does not have a sprite.
        if let (Some(sprite1), Some(sprite2)) = (sprite1, sprite2) {
            // Get the colliders we're going to be colliding with
            let collider1 = match if sprite1.per_frame_colliders {
                sprite1
                    .colliders
                    .get((inst1.image_index.get().floor().to_i32().rem_euclid(sprite1.colliders.len() as i32)) as usize)
            } else {
                sprite1.colliders.first()
            } {
                Some(c) => c,
                None => return false,
            };

            let collider2 = match if sprite2.per_frame_colliders {
                sprite2
                    .colliders
                    .get((inst2.image_index.get().floor().to_i32().rem_euclid(sprite2.colliders.len() as i32)) as usize)
            } else {
                sprite2.colliders.first()
            } {
                Some(c) => c,
                None => return false,
            };

            // round x and y values, and get sin and cos of each angle...
            let x1 = inst1.x.get().round();
            let y1 = inst1.y.get().round();
            let x2 = inst2.x.get().round();
            let y2 = inst2.y.get().round();
            let angle1 = inst1.image_angle.get().to_radians();
            let sin1 = angle1.sin().into_inner();
            let cos1 = angle1.cos().into_inner();
            let angle2 = inst2.image_angle.get().to_radians();
            let sin2 = angle2.sin().into_inner();
            let cos2 = angle2.cos().into_inner();

            // Get intersect rectangle
            let intersect_top = inst1.bbox_top.get().max(inst2.bbox_top.get());
            let intersect_bottom = inst1.bbox_bottom.get().min(inst2.bbox_bottom.get());
            let intersect_left = inst1.bbox_left.get().max(inst2.bbox_left.get());
            let intersect_right = inst1.bbox_right.get().min(inst2.bbox_right.get());

            // Go through each pixel in the intersect
            for intersect_y in intersect_top..=intersect_bottom {
                for intersect_x in intersect_left..=intersect_right {
                    // check precise collisions for this pixel
                    if collider1.check_collision_point_precise(
                        intersect_x,
                        intersect_y,
                        x1.to_i32(),
                        y1.to_i32(),
                        sprite1.origin_x,
                        sprite1.origin_y,
                        inst1.image_xscale.get(),
                        inst1.image_yscale.get(),
                        sin1,
                        cos1,
                    ) && collider2.check_collision_point_precise(
                        intersect_x,
                        intersect_y,
                        x2.to_i32(),
                        y2.to_i32(),
                        sprite2.origin_x,
                        sprite2.origin_y,
                        inst2.image_xscale.get(),
                        inst2.image_yscale.get(),
                        sin2,
                        cos2,
                    ) {
                        return true;
                    }
                }
            }

            false
        } else {
            false
        }
    }

    // Checks if an instance is colliding with a point
    pub fn check_collision_point(&self, inst: usize, x: Real, y: Real, precise: bool) -> bool {
        if self.gms.is_some() {
            return self.gms_check_collision_point(inst, x.into_inner(), y.into_inner(), precise)
        }
        // Get sprite mask, update bbox
        let inst = self.room.instance_list.get(inst);
        if self.never_collides(inst) {
            return false
        }
        let sprite = self
            .assets
            .sprites
            .get_asset(if inst.mask_index.get() < 0 { inst.sprite_index.get() } else { inst.mask_index.get() })
            .map(|x| x.as_ref());
        inst.update_bbox(sprite);

        // AABB with the point
        if Real::from(inst.bbox_right.get()) < x
            || x < Real::from(inst.bbox_left.get())
            || Real::from(inst.bbox_bottom.get()) < y
            || y < Real::from(inst.bbox_top.get())
        {
            return false;
        }

        // Stop now if precise collision is disabled
        if !precise {
            true
        } else if let Some(sprite) = sprite {
            // Get collider
            let collider = match if sprite.per_frame_colliders {
                sprite.colliders.get(inst.image_index.get().floor().into_inner() as usize % sprite.colliders.len())
            } else {
                sprite.colliders.first()
            } {
                Some(c) => c,
                None => return false,
            };
            let angle = inst.image_angle.get().to_radians();
            collider.check_collision_point_precise(
                x.round().to_i32(),
                y.round().to_i32(),
                inst.x.get().round().to_i32(),
                inst.y.get().round().to_i32(),
                sprite.origin_x,
                sprite.origin_y,
                inst.image_xscale.get(),
                inst.image_yscale.get(),
                angle.sin().into_inner(),
                angle.cos().into_inner(),
            )
        } else {
            false
        }
    }

    // Checks if an instance is colliding with a rectangle
    pub fn check_collision_rectangle(&self, inst: usize, x1: i32, y1: i32, x2: i32, y2: i32, precise: bool) -> bool {
        // Get sprite mask, update bbox
        let inst = self.room.instance_list.get(inst);
        if self.never_collides(inst) {
            return false
        }
        let sprite = self
            .assets
            .sprites
            .get_asset(if inst.mask_index.get() < 0 { inst.sprite_index.get() } else { inst.mask_index.get() })
            .map(|x| x.as_ref());
        inst.update_bbox(sprite);

        let rect_left = x1.min(x2);
        let rect_top = y1.min(y2);
        let rect_right = x1.max(x2);
        let rect_bottom = y1.max(y2);

        // AABB with the rectangle
        if inst.bbox_right.get() < rect_left
            || rect_right < inst.bbox_left.get()
            || inst.bbox_bottom.get() < rect_top
            || rect_bottom < inst.bbox_top.get()
        {
            return false;
        }

        // Stop now if precise collision is disabled
        if !precise {
            return true;
        }

        // Can't collide if no sprite or no associated collider
        if let Some(sprite) = sprite {
            // Get collider
            let collider = match if sprite.per_frame_colliders {
                sprite.colliders.get(inst.image_index.get().floor().into_inner() as usize % sprite.colliders.len())
            } else {
                sprite.colliders.first()
            } {
                Some(c) => c,
                None => return false,
            };

            let inst_x = inst.x.get().round().to_i32();
            let inst_y = inst.y.get().round().to_i32();
            let angle = inst.image_angle.get().to_radians();
            let sin = angle.sin().into_inner();
            let cos = angle.cos().into_inner();

            // Get intersect rectangle
            let intersect_top = inst.bbox_top.get().max(rect_top);
            let intersect_bottom = inst.bbox_bottom.get().min(rect_bottom);
            let intersect_left = inst.bbox_left.get().max(rect_left);
            let intersect_right = inst.bbox_right.get().min(rect_right);

            // Go through each pixel in the intersect
            for intersect_y in intersect_top..=intersect_bottom {
                for intersect_x in intersect_left..=intersect_right {
                    if collider.check_collision_point_precise(
                        intersect_x,
                        intersect_y,
                        inst_x,
                        inst_y,
                        sprite.origin_x,
                        sprite.origin_y,
                        inst.image_xscale.get(),
                        inst.image_yscale.get(),
                        sin,
                        cos,
                    ) {
                        return true;
                    }
                }
            }

            false
        } else {
            false
        }
    }

    pub fn check_collision_ellipse(&self, inst: usize, x1: Real, y1: Real, x2: Real, y2: Real, precise: bool) -> bool {
        // Get sprite mask, update bbox
        let inst = self.room.instance_list.get(inst);
        if self.never_collides(inst) {
            return false
        }
        let sprite = self
            .assets
            .sprites
            .get_asset(if inst.mask_index.get() < 0 { inst.sprite_index.get() } else { inst.mask_index.get() })
            .map(|x| x.as_ref());
        inst.update_bbox(sprite);

        let bbox_left: Real = inst.bbox_left.get().into();
        let bbox_right: Real = inst.bbox_right.get().into();
        let bbox_top: Real = inst.bbox_top.get().into();
        let bbox_bottom: Real = inst.bbox_bottom.get().into();

        let rect_left = x1.min(x2);
        let rect_right = x1.max(x2);
        let rect_top = y1.min(y2);
        let rect_bottom = y1.max(y2);

        // AABB with the rectangle
        if bbox_right + Real::from(1.0) <= rect_left
            || rect_right < bbox_left
            || bbox_bottom + Real::from(1.0) <= rect_top
            || rect_bottom < bbox_top
        {
            return false;
        }

        let rect_left = rect_left.round().to_i32();
        let rect_right = rect_right.round().to_i32();
        let rect_top = rect_top.round().to_i32();
        let rect_bottom = rect_bottom.round().to_i32();

        let ellipse_xcenter = Real::from(rect_right + rect_left) / 2.into();
        let ellipse_ycenter = Real::from(rect_bottom + rect_top) / 2.into();
        let ellipse_xrad = Real::from(rect_right - rect_left) / 2.into();
        let ellipse_yrad = Real::from(rect_bottom - rect_top) / 2.into();

        let point_in_ellipse = |x: Real, y: Real| {
            let x_dist = (x - ellipse_xcenter) / ellipse_xrad;
            let y_dist = (y - ellipse_ycenter) / ellipse_yrad;
            x_dist * x_dist + y_dist * y_dist <= 1.into()
        };

        // The AABB passed, so if the ellipse's center isn't diagonally separated from the instance's bbox,
        // that means the leftmost or rightmost or whatever point of the circle is inside the bbox, so we're colliding.
        if (ellipse_xcenter < bbox_left || ellipse_xcenter > bbox_right)
            && (ellipse_ycenter < bbox_top || ellipse_ycenter > bbox_bottom)
        {
            // If this isn't the case, there can only be collision if the closest corner is inside the ellipse.
            if !point_in_ellipse(bbox_left.into(), bbox_top.into())
                && !point_in_ellipse(bbox_left.into(), bbox_bottom.into())
                && !point_in_ellipse(bbox_right.into(), bbox_top.into())
                && !point_in_ellipse(bbox_right.into(), bbox_bottom.into())
            {
                return false;
            }
        }

        // Stop now if precise collision is disabled
        if !precise {
            return true;
        } else if let Some(sprite) = sprite {
            // Get collider
            let collider = match if sprite.per_frame_colliders {
                sprite.colliders.get(inst.image_index.get().floor().into_inner() as usize % sprite.colliders.len())
            } else {
                sprite.colliders.first()
            } {
                Some(c) => c,
                None => return false,
            };

            // Round everything, as GM does
            let inst_x = inst.x.get().round();
            let inst_y = inst.y.get().round();
            let angle = inst.image_angle.get().to_radians();
            let sin = angle.sin().into_inner();
            let cos = angle.cos().into_inner();

            // Get intersect rectangle
            let intersect_top = inst.bbox_top.get().max(rect_top);
            let intersect_bottom = inst.bbox_bottom.get().min(rect_bottom);
            let intersect_left = inst.bbox_left.get().max(rect_left);
            let intersect_right = inst.bbox_right.get().min(rect_right);

            // Go through each pixel in the intersect
            for intersect_y in intersect_top..=intersect_bottom {
                for intersect_x in intersect_left..=intersect_right {
                    // Check if point is in ellipse
                    if point_in_ellipse(intersect_x.into(), intersect_y.into())
                        && collider.check_collision_point_precise(
                            intersect_x,
                            intersect_y,
                            inst_x.to_i32(),
                            inst_y.to_i32(),
                            sprite.origin_x,
                            sprite.origin_y,
                            inst.image_xscale.get(),
                            inst.image_yscale.get(),
                            sin,
                            cos,
                        )
                    {
                        return true;
                    }
                }
            }

            false
        } else {
            false
        }
    }

    pub fn check_collision_line(&self, inst: usize, x1: Real, y1: Real, x2: Real, y2: Real, precise: bool) -> bool {
        // Get sprite mask, update bbox
        let inst = self.room.instance_list.get(inst);
        if self.never_collides(inst) {
            return false
        }
        let sprite = self
            .assets
            .sprites
            .get_asset(if inst.mask_index.get() < 0 { inst.sprite_index.get() } else { inst.mask_index.get() })
            .map(|x| x.as_ref());
        inst.update_bbox(sprite);

        let bbox_left: Real = inst.bbox_left.get().into();
        let bbox_right: Real = inst.bbox_right.get().into();
        let bbox_top: Real = inst.bbox_top.get().into();
        let bbox_bottom: Real = inst.bbox_bottom.get().into();

        let rect_left = x1.min(x2);
        let rect_right = x1.max(x2);
        let rect_top = y1.min(y2);
        let rect_bottom = y1.max(y2);

        // AABB with the rectangle
        if bbox_right + Real::from(1.0) <= rect_left
            || rect_right < bbox_left
            || bbox_bottom + Real::from(1.0) <= rect_top
            || rect_bottom < bbox_top
        {
            return false;
        }

        // Truncate to the line horizontally
        let (mut x1, mut y1, mut x2, mut y2) = if x2 < x1 { (x2, y2, x1, y1) } else { (x1, y1, x2, y2) };
        if x1 < bbox_left {
            y1 = (y2 - y1) * (bbox_left - x1) / (x2 - x1) + y1;
            x1 = bbox_left;
        }
        if x2 > bbox_right + Real::from(1.0) {
            let new_x2 = bbox_right + Real::from(1.0);
            y2 = (y2 - y1) * (new_x2 - x2) / (x2 - x1) + y2;
            x2 = new_x2;
        }

        // Check for overlap
        if (bbox_top > y1 && bbox_top > y2)
            || (y1 >= bbox_bottom + Real::from(1.0) && y2 >= bbox_bottom + Real::from(1.0))
        {
            return false;
        }

        // Stop now if precise collision is disabled
        if !precise {
            return true;
        }

        // Can't collide if no sprite or no associated collider
        if let Some(sprite) = sprite {
            // Get collider
            let collider = match if sprite.per_frame_colliders {
                sprite.colliders.get(inst.image_index.get().floor().into_inner() as usize % sprite.colliders.len())
            } else {
                sprite.colliders.first()
            } {
                Some(c) => c,
                None => return false,
            };

            // Round everything, as GM does
            let inst_x = inst.x.get().round();
            let inst_y = inst.y.get().round();
            let angle = inst.image_angle.get().to_radians();
            let sin = angle.sin().into_inner();
            let cos = angle.cos().into_inner();

            let x1 = x1.round().to_i32();
            let y1 = y1.round().to_i32();
            let x2 = x2.round().to_i32();
            let y2 = y2.round().to_i32();

            // Set up the iterator
            let iter_vert = (x2 - x1).abs() < (y2 - y1).abs();
            // If iterating vertically, make sure we're going top to bottom
            let (x1, y1, x2, y2) = if iter_vert && y2 < y1 { (x2, y2, x1, y1) } else { (x1, y1, x2, y2) };
            let point_count = (if iter_vert { y2 - y1 } else { x2 - x1 }) + 1;
            // Helper function for getting points on the line
            let get_point = |i: i32| {
                // Avoid dividing by zero
                if point_count == 1 {
                    return (Real::from(x1), Real::from(y1));
                }
                if iter_vert {
                    let slope = Real::from(x2 - x1) / Real::from(y2 - y1);
                    (Real::from(x1) + Real::from(i) * slope, Real::from(y1 + i))
                } else {
                    let slope = Real::from(y2 - y1) / Real::from(x2 - x1);
                    (Real::from(x1 + i), Real::from(y1) + Real::from(i) * slope)
                }
            };

            for i in 0..point_count {
                // Note this is probably not correct - doesn't use collision_point_precise and x and y are not rounded
                // as they would be if that function was used - check disasm before doing anything else with this code
                let (mut x, mut y) = get_point(i);

                // Transform point to be relative to collider
                x -= inst_x.into();
                y -= inst_y.into();
                util::rotate_around_center(x.as_mut_ref(), y.as_mut_ref(), sin, cos);
                let x = (Real::from(sprite.origin_x) + (x / inst.image_xscale.get()).floor()).to_i32();
                let y = (Real::from(sprite.origin_y) + (y / inst.image_yscale.get()).floor()).to_i32();

                // And finally, look up this point in the collider
                if x >= collider.bbox_left as i32
                    && y >= collider.bbox_top as i32
                    && x <= collider.bbox_right as i32
                    && y <= collider.bbox_bottom as i32
                    && collider.data.get((y as usize * collider.width as usize) + x as usize).copied().unwrap_or(false)
                {
                    return true;
                }
            }
            false
        } else {
            false
        }
    }

    // Checks if an instance is colliding with any solid, returning the solid if it is, otherwise None
    pub fn check_collision_solid(&self, inst: usize) -> Option<usize> {
        let mut iter = self.room.instance_list.iter_by_drawing();
        while let Some(target) = iter.next(&self.room.instance_list) {
            if self.room.instance_list.get(target).solid.get() {
                if self.check_collision(inst, target) {
                    return Some(target);
                }
            }
        }
        None
    }

    // Checks if an instance is colliding with any instance, returning the target if it is, otherwise None
    pub fn check_collision_any(&self, inst: usize) -> Option<usize> {
        let mut iter = self.room.instance_list.iter_by_drawing();
        while let Some(target) = iter.next(&self.room.instance_list) {
            if inst != target {
                if self.check_collision(inst, target) {
                    return Some(target);
                }
            }
        }
        None
    }

    /// Finds an instance that matches the predicate.
    /// `object_id` can be -3 for `all`, an object ID, or an instance ID.
    /// The predicate should take an instance handle as an argument, and return true if it matches.
    pub fn find_instance_with(&self, object_id: i32, pred: impl Fn(usize) -> bool) -> Option<usize> {
        match object_id {
            gml::ALL => {
                let mut iter = self.room.instance_list.iter_by_drawing();
                loop {
                    match iter.next(&self.room.instance_list) {
                        Some(handle) => {
                            if pred(handle) {
                                break Some(handle);
                            }
                        },
                        None => break None,
                    }
                }
            },
            _ if object_id < 0 => None,
            object_id if object_id < 100000 => {
                let mut iter = self.room.instance_list.iter_by_identity(object_id);
                loop {
                    match iter.next(&self.room.instance_list) {
                        Some(handle) => {
                            if pred(handle) {
                                break Some(handle);
                            }
                        },
                        None => break None,
                    }
                }
            },
            instance_id => {
                if let Some(handle) = self.room.instance_list.get_by_instid(instance_id) {
                    if self.room.instance_list.get(handle).is_active() && pred(handle) {
                        Some(handle)
                    } else {
                        None
                    }
                } else {
                    None
                }
            },
        }
    }
}

pub trait GetAsset<T> {
    fn get_asset(&self, index: ID) -> Option<&T>;
    fn get_asset_mut(&mut self, index: ID) -> Option<&mut T>;
}

impl<T> GetAsset<T> for Vec<Option<T>> {
    fn get_asset(&self, index: ID) -> Option<&T> {
        self.get(usize::try_from(index).ok()?)?.as_ref()
    }

    fn get_asset_mut(&mut self, index: ID) -> Option<&mut T> {
        self.get_mut(usize::try_from(index).ok()?)?.as_mut()
    }
}

/// The format of a WAV file as its header gives it, for the warning about a sound that can't be played (local change)
fn describe_wav(data: &[u8]) -> String {
    let u16_at = |p: usize| data.get(p..p + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |p: usize| data.get(p..p + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if data.get(0..4) != Some(b"RIFF") || data.get(8..12) != Some(b"WAVE") {
        return format!("not a RIFF WAVE file, starts with {:02x?}", &data[..data.len().min(8)])
    }
    let mut pos = 12usize;
    let mut chunks = Vec::new();
    while let (Some(id), Some(size)) = (data.get(pos..pos + 4), u32_at(pos + 4)) {
        chunks.push(String::from_utf8_lossy(id).into_owned());
        if id == b"fmt " {
            let (tag, channels, rate, bits) = (u16_at(pos + 8), u16_at(pos + 10), u32_at(pos + 12), u16_at(pos + 22));
            return format!(
                "format tag {:#06x}, {:?} channels, {:?} Hz, {:?} bits, chunks {:?}",
                tag.unwrap_or(0),
                channels,
                rate,
                bits,
                chunks
            )
        }
        pos = pos.saturating_add(8).saturating_add(size as usize).saturating_add(size as usize & 1);
    }
    format!("no fmt chunk, chunks {:?}", chunks)
}

/// gm8player: an instance's mask when GameMaker: Studio checks two instances against each other pixel by pixel. The
/// instance's position is rounded to whole pixels, halves to even, and a mask that isn't precise is all of the sprite's
/// box, turned and scaled with the instance. Fitted to the 7650 pairs the real runner tested in gmsref/reference.txt
/// (group mask9).
struct GmsMask<'a> {
    collider: Option<&'a asset::sprite::Collider>, // None if it isn't precise
    x: f64,
    y: f64,
    turned: bool, // or scaled
    cos: f64,
    sin: f64,
    xscale: f64,
    yscale: f64,
    origin_x: f64,
    origin_y: f64,
    edges: [f64; 4], // left, right, top and bottom of the sprite's box
}

impl<'a> GmsMask<'a> {
    /// To whole pixels, halves to even
    fn round(v: f64) -> f64 {
        if (v - v.trunc()).abs() == 0.5 { 2.0 * (v / 2.0).round() } else { v.round() }
    }

    /// The mask of the frame an instance shows
    fn collider(inst: &Instance, sprite: &'a asset::Sprite) -> Option<&'a asset::sprite::Collider> {
        if sprite.per_frame_colliders && !sprite.colliders.is_empty() {
            let frame = inst.image_index.get().into_inner().floor() as i64;
            sprite.colliders.get(frame.rem_euclid(sprite.colliders.len() as i64) as usize)
        } else {
            sprite.colliders.first()
        }
    }

    fn new(inst: &Instance, sprite: &'a asset::Sprite, precise: bool) -> Option<Self> {
        let collider = if precise { Some(Self::collider(inst, sprite)?) } else { None };
        let angle = inst.image_angle.get();
        let (cos, sin) = if angle == Real::from(0.0) {
            (1.0, 0.0)
        } else {
            let r = crate::instance::gms_radians(angle);
            (f64::from(crate::instance::cos32(r)), f64::from(crate::instance::sin32(r)))
        };
        let (xscale, yscale) = (inst.image_xscale.get().into_inner(), inst.image_yscale.get().into_inner());
        Some(Self {
            collider,
            x: Self::round(inst.x.get().into_inner()),
            y: Self::round(inst.y.get().into_inner()),
            turned: angle != Real::from(0.0) || xscale != 1.0 || yscale != 1.0,
            cos,
            sin,
            xscale,
            yscale,
            origin_x: f64::from(sprite.origin_x),
            origin_y: f64::from(sprite.origin_y),
            edges: [sprite.bbox_left, sprite.bbox_right, sprite.bbox_top, sprite.bbox_bottom].map(f64::from),
        })
    }

    fn covers(&self, x: i32, y: i32) -> bool {
        let (wx, wy) = (f64::from(x) - self.x, f64::from(y) - self.y);
        let (mx, my) = if self.turned {
            // the point in the mask's own pixels, made a 32-bit float before it's cut to a whole pixel
            let mx = (wx * self.cos - wy * self.sin) / self.xscale + self.origin_x;
            let my = (wx * self.sin + wy * self.cos) / self.yscale + self.origin_y;
            (f64::from((mx as f32).floor()), f64::from((my as f32).floor()))
        } else {
            (wx + self.origin_x, wy + self.origin_y)
        };
        match self.collider {
            Some(c) => {
                mx >= 0.0
                    && my >= 0.0
                    && mx < f64::from(c.width)
                    && my < f64::from(c.height)
                    && c.data.get(my as usize * c.width as usize + mx as usize).copied().unwrap_or(false)
            },
            None => {
                let [left, right, top, bottom] = self.edges;
                mx >= left && mx <= right && my >= top && my <= bottom
            },
        }
    }
}
