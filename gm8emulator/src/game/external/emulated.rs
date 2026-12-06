//! Native stand-ins for small helper DLLs that GameMaker 8 fangames often ship next to the game.
//! Used where Windows DLLs cannot be loaded (e.g. Android). Local patch for the Android port.
//!
//! How behaviour was matched (see devtest.rs): the original DLL was run through the WoW64 server,
//! every call was logged with its arguments, and the on-disk result was compared.
//!
//! crypt.dll
//!   crypto(file, key, keylen) -> 1   XOR the whole file in place with `key[..keylen]` repeated from offset 0.
//!                                    Verified: "i wanna sheep 100" saves are XOR'd with "Nikaple's" (period 9),
//!                                    and the game calls crypto twice around each read (decrypt, re-encrypt).
//!   cryptof(file, key)               Same, key length taken from the string. (not yet seen in a game)
//!   crypt(in, out, key, keylen)      Same, but writes the result to `out`. (not yet seen in a game)
//!   cryptf(in, out, key)             Same as crypt, key length from the string. (not yet seen in a game)
//! CleanMem.dll
//!   halo_shg_clean() -> 1            Trims the process working set on Windows; nothing to do elsewhere.
//!   halo_shg_get_mem() -> 0          Memory usage query; no meaningful equivalent.
//! supersound.dll (also seen as ssound.dll)
//!   SS_* music functions             Re-implemented in game/audio/supersound.rs (OGG/WAV playback).
//! GMFMODSimple.dll
//!   FMOD* sound/music functions      Re-implemented in game/audio/gmfmod.rs (OGG/WAV/MP3 playback).

use crate::{
    game::{
        audio::{gmfmod::GmFmod, supersound::atoi},
        Game,
    },
    gml::{self, file, Function, Value},
};
/// The file name part of a DLL path. Games write paths with Windows separators (`\`), which
/// `std::path::Path` doesn't split on outside Windows, so both separators are handled here.
pub fn dll_file_name(dll: &str) -> &str {
    dll.rsplit(|c| c == '/' || c == '\\').next().unwrap_or(dll)
}

/// Returns a native implementation for a DLL function, if one exists.
pub fn lookup(dll: &str, sym: &str) -> Option<Function> {
    let name = dll_file_name(dll).to_ascii_lowercase();
    let function = match (name.as_str(), sym) {
        ("crypt.dll", "crypto") => Function::Engine(crypt_crypto),
        ("crypt.dll", "cryptof") => Function::Engine(crypt_cryptof),
        ("crypt.dll", "crypt") => Function::Engine(crypt_crypt),
        ("crypt.dll", "cryptf") => Function::Engine(crypt_cryptf),
        ("cleanmem.dll", "halo_shg_clean") => Function::Pure(cleanmem_clean),
        ("cleanmem.dll", "halo_shg_get_mem") => Function::Pure(cleanmem_get_mem),
        ("supersound.dll" | "ssound.dll", sym) => return supersound(sym),
        ("gmfmodsimple.dll", sym) => return gmfmod(sym),
        _ => return None,
    };
    Some(function)
}

/// GMFMODSimple.dll: every argument is a real, except FMODSoundAdd's file name; every result is a real except
/// FMODGetErrorString's. Functions not listed here (effects, spectrum snapshots, recording, encryption, some 3D
/// queries) keep the silent stand-in, which returns 0.
fn gmfmod(sym: &str) -> Option<Function> {
    fn r(args: &[Value], i: usize) -> f64 {
        arg_real(args, i)
    }
    let function: fn(&mut Game, &[Value]) -> gml::Result<Value> = match sym {
        // System
        "FMODinit" => |game, args| Ok(game.audio.gmfmod.init(r(args, 0)).into()),
        "FMODfree" => |game, _| Ok(game.audio.gmfmod.free().into()),
        "FMODUpdate" => |game, _| Ok(game.audio.gmfmod.update().into()),
        "FMODGetLastError" => |game, _| Ok(game.audio.gmfmod.last_error().into()),
        "FMODGetErrorString" => |_, args| Ok(GmFmod::error_string(r(args, 0)).to_string().into()),
        "FMODGetNumInstances" => |game, _| Ok(game.audio.gmfmod.num_instances().into()),
        "FMODListenerSetNumber"
        | "FMODListenerSet3dPosition"
        | "FMODListenerSet3dPositionEx"
        | "FMODListenerHearsDistanceOnly"
        | "FMODSetWorldScale"
        | "FMODSetDopplerFPS"
        | "FMODSpectrumSetSnapshotType"
        | "FMODUpdateTakeOverWhileLocked"
        | "FMODUpdateTakeOverDone" => |game, _| Ok(game.audio.gmfmod.accept().into()),
        // Sounds
        "FMODSoundAdd" => |game, args| {
            let path = arg_path(game, args, 0);
            Ok(game.audio.gmfmod.sound_add(&path, r(args, 1), r(args, 2)).into())
        },
        "FMODSoundAddAsyncStream" => |game, args| {
            let path = arg_path(game, args, 0);
            Ok(game.audio.gmfmod.sound_add(&path, r(args, 1), 1.0).into())
        },
        "FMODSoundFree" => |game, args| Ok(game.audio.gmfmod.sound_free(r(args, 0)).into()),
        "FMODSoundPlay" => |game, args| Ok(game.audio.gmfmod.sound_play(r(args, 0), r(args, 1)).into()),
        "FMODSoundLoop" => |game, args| Ok(game.audio.gmfmod.sound_loop(r(args, 0), r(args, 1)).into()),
        // (sound, x, y, z, paused): played without 3D positioning
        "FMODSoundPlay3d" => |game, args| Ok(game.audio.gmfmod.sound_play(r(args, 0), r(args, 4)).into()),
        "FMODSoundLoop3d" => |game, args| Ok(game.audio.gmfmod.sound_loop(r(args, 0), r(args, 4)).into()),
        "FMODSoundInstanciate" => |game, args| Ok(game.audio.gmfmod.sound_instantiate(r(args, 0)).into()),
        "FMODSoundSetMaxVolume" => {
            |game, args| Ok(game.audio.gmfmod.sound_set_max_volume(r(args, 0), r(args, 1)).into())
        },
        "FMODSoundGetMaxVolume" => |game, args| Ok(game.audio.gmfmod.sound_get_max_volume(r(args, 0)).into()),
        "FMODSoundSetGroup" => |game, args| Ok(game.audio.gmfmod.sound_set_group(r(args, 0), r(args, 1)).into()),
        "FMODSoundGetLength" => |game, args| Ok(game.audio.gmfmod.sound_get_length(r(args, 0)).into()),
        "FMODSoundSetLoopPoints" => {
            |game, args| Ok(game.audio.gmfmod.sound_set_loop_points(r(args, 0), r(args, 1), r(args, 2)).into())
        },
        "FMODSoundSetLoopCount" => {
            |game, args| Ok(game.audio.gmfmod.sound_set_loop_count(r(args, 0), r(args, 1)).into())
        },
        "FMODSoundGetLoopCount" => |game, args| Ok(game.audio.gmfmod.sound_get_loop_count(r(args, 0)).into()),
        "FMODSoundIsStreamed" => |game, args| Ok(game.audio.gmfmod.sound_is_streamed(r(args, 0)).into()),
        "FMODSoundIs3d" => |game, args| Ok(game.audio.gmfmod.sound_is_3d(r(args, 0)).into()),
        "FMODSoundGetNumChannels" => |game, args| Ok(game.audio.gmfmod.sound_get_num_channels(r(args, 0)).into()),
        "FMODSoundAsyncReady" | "FMODSoundSet3dMinMaxDistance" | "FMODSoundSet3dCone" | "FMODSoundSet3dDopplerMax" => {
            |game, args| Ok(game.audio.gmfmod.sound_accept(r(args, 0)).into())
        },
        // Instances
        "FMODInstanceStop" => |game, args| Ok(game.audio.gmfmod.instance_stop(r(args, 0)).into()),
        "FMODInstanceIsPlaying" => |game, args| Ok(game.audio.gmfmod.instance_is_playing(r(args, 0)).into()),
        "FMODInstanceSetPaused" => {
            |game, args| Ok(game.audio.gmfmod.instance_set_paused(r(args, 0), r(args, 1)).into())
        },
        "FMODInstanceGetPaused" => |game, args| Ok(game.audio.gmfmod.instance_get_paused(r(args, 0)).into()),
        "FMODInstanceSetMuted" => {
            |game, args| Ok(game.audio.gmfmod.instance_set_muted(r(args, 0), r(args, 1)).into())
        },
        "FMODInstanceGetMuted" => |game, args| Ok(game.audio.gmfmod.instance_get_muted(r(args, 0)).into()),
        "FMODInstanceSetVolume" => {
            |game, args| Ok(game.audio.gmfmod.instance_set_volume(r(args, 0), r(args, 1)).into())
        },
        "FMODInstanceGetVolume" => |game, args| Ok(game.audio.gmfmod.instance_get_volume(r(args, 0)).into()),
        "FMODInstanceSetPan" => |game, args| Ok(game.audio.gmfmod.instance_set_pan(r(args, 0), r(args, 1)).into()),
        "FMODInstanceGetPan" => |game, args| Ok(game.audio.gmfmod.instance_get_pan(r(args, 0)).into()),
        "FMODInstanceSetFrequency" => {
            |game, args| Ok(game.audio.gmfmod.instance_set_frequency(r(args, 0), r(args, 1)).into())
        },
        "FMODInstanceGetFrequency" => |game, args| Ok(game.audio.gmfmod.instance_get_frequency(r(args, 0)).into()),
        "FMODInstanceSetPitch" => {
            |game, args| Ok(game.audio.gmfmod.instance_set_pitch(r(args, 0), r(args, 1)).into())
        },
        "FMODInstanceGetPitch" => |game, args| Ok(game.audio.gmfmod.instance_get_pitch(r(args, 0)).into()),
        "FMODInstanceGetPosition" => |game, args| Ok(game.audio.gmfmod.instance_get_position(r(args, 0)).into()),
        "FMODInstanceSetPosition" => {
            |game, args| Ok(game.audio.gmfmod.instance_set_position(r(args, 0), r(args, 1)).into())
        },
        "FMODInstanceSetLoopPoints" => |game, args| {
            Ok(game.audio.gmfmod.instance_set_loop_points(r(args, 0), r(args, 1), r(args, 2)).into())
        },
        "FMODInstanceSetLoopCount" => {
            |game, args| Ok(game.audio.gmfmod.instance_set_loop_count(r(args, 0), r(args, 1)).into())
        },
        "FMODInstanceGetLoopCount" => |game, args| Ok(game.audio.gmfmod.instance_get_loop_count(r(args, 0)).into()),
        "FMODInstanceGetSound" => |game, args| Ok(game.audio.gmfmod.instance_get_sound(r(args, 0)).into()),
        "FMODInstanceSoundGetLength" => {
            |game, args| Ok(game.audio.gmfmod.instance_sound_get_length(r(args, 0)).into())
        },
        "FMODInstanceGetAudibility" => {
            |game, args| Ok(game.audio.gmfmod.instance_get_audibility(r(args, 0)).into())
        },
        "FMODInstanceAsyncOK"
        | "FMODInstanceSet3dPosition"
        | "FMODInstanceSet3dMinMaxDistance"
        | "FMODInstanceSet3dDopplerMax"
        | "FMODInstanceSet3dCone"
        | "FMODInstanceSet3dConeOrientation"
        | "FMODInstanceSet3DSpread"
        | "FMODInstanceSet3DPanLevel"
        | "FMODInstanceSetSpeakerMix" => |game, args| Ok(game.audio.gmfmod.instance_accept(r(args, 0)).into()),
        // Groups (0 is the master group)
        "FMODGroupSetVolume" => |game, args| Ok(game.audio.gmfmod.group_set_volume(r(args, 0), r(args, 1)).into()),
        "FMODGroupGetVolume" => |game, args| Ok(game.audio.gmfmod.group_get_volume(r(args, 0)).into()),
        "FMODGroupSetPaused" => |game, args| Ok(game.audio.gmfmod.group_set_paused(r(args, 0), r(args, 1)).into()),
        "FMODGroupGetPaused" => |game, args| Ok(game.audio.gmfmod.group_get_paused(r(args, 0)).into()),
        "FMODGroupSetMuted" => |game, args| Ok(game.audio.gmfmod.group_set_muted(r(args, 0), r(args, 1)).into()),
        "FMODGroupGetMuted" => |game, args| Ok(game.audio.gmfmod.group_get_muted(r(args, 0)).into()),
        "FMODGroupSetPitch" => |game, args| Ok(game.audio.gmfmod.group_set_pitch(r(args, 0), r(args, 1)).into()),
        "FMODGroupGetPitch" => |game, args| Ok(game.audio.gmfmod.group_get_pitch(r(args, 0)).into()),
        "FMODGroupSetPan" => |game, args| Ok(game.audio.gmfmod.group_set_pan(r(args, 0), r(args, 1)).into()),
        "FMODGroupSetFrequency" => {
            |game, args| Ok(game.audio.gmfmod.group_set_frequency(r(args, 0), r(args, 1)).into())
        },
        "FMODGroupStop" => |game, args| Ok(game.audio.gmfmod.group_stop(r(args, 0)).into()),
        "FMODAllStop" => |game, _| Ok(game.audio.gmfmod.all_stop().into()),
        "FMODMasterSetVolume" => |game, args| Ok(game.audio.gmfmod.master_set_volume(r(args, 0)).into()),
        _ => return None,
    };
    Some(Function::Engine(function))
}

/// supersound.dll: every argument is a string holding a number (the first one a handle), except SS_LoadSound's
/// file name. A real passed where the DLL wants a string arrives as "" (as with real DLLs), which reads as 0.
fn supersound(sym: &str) -> Option<Function> {
    fn number(args: &[Value], i: usize) -> i64 {
        atoi(arg_bytes(args, i))
    }
    let function: fn(&mut Game, &[Value]) -> gml::Result<Value> = match sym {
        "SS_Init" => |game, _| Ok(game.audio.supersound.init().into()),
        "SS_Unload" => |game, _| Ok(game.audio.supersound.unload().into()),
        "SS_LoadSound" => |game, args| {
            let path = arg_path(game, args, 0);
            Ok(game.audio.supersound.load(&path, number(args, 1) != 0).into())
        },
        "SS_FreeSound" => |game, args| Ok(game.audio.supersound.free(number(args, 0)).into()),
        "SS_PlaySound" => |game, args| Ok(game.audio.supersound.play(number(args, 0), false).into()),
        "SS_LoopSound" => |game, args| Ok(game.audio.supersound.play(number(args, 0), true).into()),
        "SS_StopSound" => |game, args| Ok(game.audio.supersound.stop(number(args, 0)).into()),
        "SS_PauseSound" => |game, args| Ok(game.audio.supersound.pause(number(args, 0)).into()),
        "SS_ResumeSound" => |game, args| Ok(game.audio.supersound.resume(number(args, 0)).into()),
        "SS_IsSoundPlaying" => |game, args| Ok(game.audio.supersound.is_playing(number(args, 0)).into()),
        "SS_IsSoundLooping" => |game, args| Ok(game.audio.supersound.is_looping(number(args, 0)).into()),
        "SS_IsSoundPaused" => |game, args| Ok(game.audio.supersound.is_paused(number(args, 0)).into()),
        "SS_GetSoundPosition" => |game, args| Ok(game.audio.supersound.position(number(args, 0)).into()),
        "SS_SetSoundPosition" => {
            |game, args| Ok(game.audio.supersound.set_position(number(args, 0), number(args, 1)).into())
        },
        "SS_GetSoundLength" => |game, args| Ok(game.audio.supersound.length(number(args, 0)).into()),
        "SS_SetSoundVol" => |game, args| Ok(game.audio.supersound.set_volume(number(args, 0), number(args, 1)).into()),
        "SS_GetSoundVol" => |game, args| Ok(game.audio.supersound.volume(number(args, 0)).into()),
        "SS_SetSoundPan" => |game, args| Ok(game.audio.supersound.set_pan(number(args, 0), number(args, 1)).into()),
        "SS_GetSoundPan" => |game, args| Ok(game.audio.supersound.pan(number(args, 0)).into()),
        "SS_SetSoundFreq" => |game, args| Ok(game.audio.supersound.set_freq(number(args, 0), number(args, 1)).into()),
        "SS_GetSoundFreq" => |game, args| Ok(game.audio.supersound.freq(number(args, 0)).into()),
        "SS_GetSoundBytesPerSecond" => {
            |game, args| Ok(game.audio.supersound.bytes_per_second(number(args, 0)).into())
        },
        _ => return None,
    };
    Some(Function::Engine(function))
}

fn arg_bytes(args: &[Value], i: usize) -> &[u8] {
    match args.get(i) {
        Some(Value::Str(s)) => s.as_ref(),
        _ => &[],
    }
}

fn arg_real(args: &[Value], i: usize) -> f64 {
    match args.get(i) {
        Some(Value::Real(r)) => (*r).into(),
        _ => 0.0,
    }
}

fn arg_path(game: &Game, args: &[Value], i: usize) -> String {
    file::to_path(&game.decode_str(arg_bytes(args, i))).into_owned()
}

/// The DLL takes an explicit key length; never read past the end of the actual key.
fn key_prefix(key: &[u8], len: f64) -> &[u8] {
    let n = if len.is_finite() && len >= 1.0 { (len as usize).min(key.len()) } else { key.len() };
    &key[..n]
}

/// XORs `data` in place with `key` repeated from the start.
fn xor_repeat(data: &mut [u8], key: &[u8]) {
    if key.is_empty() {
        return
    }
    for (byte, k) in data.iter_mut().zip(key.iter().cycle()) {
        *byte ^= *k;
    }
}

fn xor_file(input: &str, output: &str, key: &[u8]) -> Value {
    match std::fs::read(input) {
        Ok(mut data) => {
            xor_repeat(&mut data, key);
            if std::fs::write(output, &data).is_ok() { 1.0.into() } else { 0.0.into() }
        },
        Err(_) => 0.0.into(),
    }
}

fn crypt_crypto(game: &mut Game, args: &[Value]) -> gml::Result<Value> {
    let path = arg_path(game, args, 0);
    Ok(xor_file(&path, &path, key_prefix(arg_bytes(args, 1), arg_real(args, 2))))
}

fn crypt_cryptof(game: &mut Game, args: &[Value]) -> gml::Result<Value> {
    let path = arg_path(game, args, 0);
    Ok(xor_file(&path, &path, arg_bytes(args, 1)))
}

fn crypt_crypt(game: &mut Game, args: &[Value]) -> gml::Result<Value> {
    let (input, output) = (arg_path(game, args, 0), arg_path(game, args, 1));
    Ok(xor_file(&input, &output, key_prefix(arg_bytes(args, 2), arg_real(args, 3))))
}

fn crypt_cryptf(game: &mut Game, args: &[Value]) -> gml::Result<Value> {
    let (input, output) = (arg_path(game, args, 0), arg_path(game, args, 1));
    Ok(xor_file(&input, &output, arg_bytes(args, 2)))
}

fn cleanmem_clean(_args: &[Value]) -> gml::Result<Value> {
    Ok(1.0.into())
}

fn cleanmem_get_mem(_args: &[Value]) -> gml::Result<Value> {
    Ok(0.0.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xor_matches_observed_save_file() {
        // First 18 bytes of "i wanna sheep 100" Data\Save\DeathTime as written by the original crypt.dll.
        let mut data = vec![
            0x4E, 0x69, 0x6B, 0x67, 0x70, 0x6D, 0x51, 0x1B, 0x73, 0x4E, 0x69, 0x6B, 0x61, 0x70, 0x6C, 0x65, 0x27, 0x73,
        ];
        xor_repeat(&mut data, key_prefix(b"Nikaple's", 9.0));
        assert_eq!(data, vec![0, 0, 0, 6, 0, 1, 0x34, 0x3C, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        // applying it twice gives the original back (what the game relies on)
        let original = data.clone();
        xor_repeat(&mut data, b"Nikaple's");
        xor_repeat(&mut data, b"Nikaple's");
        assert_eq!(data, original);
    }

    #[test]
    fn key_length_is_clamped() {
        assert_eq!(key_prefix(b"abc", 2.0), b"ab");
        assert_eq!(key_prefix(b"abc", 99.0), b"abc");
        assert_eq!(key_prefix(b"abc", 0.0), b"abc");
    }
}
