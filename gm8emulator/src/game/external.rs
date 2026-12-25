pub mod dll;
mod dummy;
mod emulated;
pub use emulated::dll_file_name;
pub mod win32;
mod wow64;

use crate::{gml, gml::Function, types::ID};
use serde::{Deserialize, Serialize};

#[cfg(not(all(target_os = "windows", target_arch = "x86")))]
use dummy as native;
#[cfg(all(target_os = "windows", target_arch = "x86"))]
use win32 as native;

#[cfg(all(target_os = "windows", target_arch = "x86"))]
use dummy as ipc;
#[cfg(not(all(target_os = "windows", target_arch = "x86")))]
use wow64 as ipc;

pub use native::NativeExternal;

pub enum Call {
    Dummy(gml::Value),
    Emulated(Function),
    Native(NativeExternal),
    Ipc(ipc::IpcExternal),
}

pub struct External {
    pub call: Call,
    pub signature: dll::ExternalSignature,
}

pub struct ExternalManager {
    externals: Vec<Option<External>>,
    dummy_audio: bool,
    /// IWannaOpen: which versions of GameMaker 8.2's extensions the game has
    pub gm82: crate::gm82::Versions,

    native_manager: native::NativeManager,
    ipc_manager: ipc::IpcManager,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct ExternalState {
    signatures: Vec<Option<dll::ExternalSignature>>,
}

impl ExternalManager {
    pub fn new(dummy_audio: bool) -> Self {
        Self {
            externals: Vec::new(),
            // Windows audio DLLs can't run on Android, so they always get silent stand-ins there (for now)
            dummy_audio: dummy_audio
                || cfg!(target_os = "android")
                || crate::devtest::dummy_dlls()
                || crate::devtest::dummy_audio(),
            gm82: Default::default(),
            native_manager: native::NativeManager::new(),
            ipc_manager: ipc::IpcManager::new(),
        }
    }

    fn make_call(&mut self, signature: &dll::ExternalSignature) -> Result<Call, String> {
        // GameMaker 8.2's DLLs are never used, as they change the original runner's memory (see gm82.rs)
        if let Some(function) = crate::gm82::lookup(&signature.dll, &signature.symbol, &self.gm82) {
            return Ok(Call::Emulated(function))
        }
        // Platforms without Windows DLL support use native re-implementations where we have them.
        if !cfg!(windows) || crate::devtest::emulate() {
            if let Some(function) = emulated::lookup(&signature.dll, &signature.symbol) {
                if crate::devtest::config().is_some() {
                    eprintln!("[devtest] external_define {} :: {} => emulated", signature.dll, signature.symbol);
                }
                return Ok(Call::Emulated(function))
            }
        }
        if let Some(dummy) = self.should_dummy(&signature) {
            return Ok(Call::Dummy(dummy))
        }
        if cfg!(target_os = "android") {
            // Windows DLLs can't be loaded on Android. Functions we don't re-implement do nothing,
            // which is what most helper DLLs (memory cleaners, window tweaks, etc.) can get away with.
            eprintln!("DLL function not available on Android, ignoring: {} :: {}", signature.dll, signature.symbol);
            return Ok(Call::Dummy(match signature.type_return {
                dll::ValueType::Str => gml::Value::Str("".into()),
                dll::ValueType::Real => gml::Value::Real(0.into()),
            }))
        }
        if cfg!(all(target_os = "windows", target_arch = "x86")) {
            Ok(Call::Native(self.native_manager.define(&signature)?))
        } else {
            Ok(Call::Ipc(self.ipc_manager.define(&signature)?))
        }
    }

    pub fn define(&mut self, signature: dll::ExternalSignature) -> Result<ID, String> {
        let external = External { call: self.make_call(&signature)?, signature };
        if let Some((id, cell)) = self.externals.iter_mut().enumerate().find(|(_, o)| o.is_none()) {
            *cell = Some(external);
            Ok(id as ID)
        } else {
            let id = self.externals.len();
            self.externals.push(Some(external));
            Ok(id as ID)
        }
    }

    pub fn get_external(&self, id: i32) -> Option<&External> {
        id.try_into().ok().and_then(|id: usize| self.externals.get(id).map(Option::as_ref).flatten())
    }

    pub fn call_native(&mut self, id: usize, args: &[dll::Value]) -> gml::Value {
        match &self.externals[id].as_ref().unwrap().call {
            Call::Native(ext) => self.native_manager.call(ext, args).into(),
            _ => unreachable!(),
        }
    }

    pub fn call_ipc(&mut self, id: usize, args: &[dll::Value]) -> gml::Value {
        match &self.externals[id].as_ref().unwrap().call {
            Call::Ipc(ext) => self.ipc_manager.call(ext, args).into(),
            _ => unreachable!(),
        }
    }

    pub fn free(&mut self, dll: &str) {
        for option in &mut self.externals {
            if let Some(external) = option.as_ref() {
                if external.signature.dll.eq_ignore_ascii_case(dll) {
                    // ipc externals need the manager so free those with that
                    match option.take().unwrap().call {
                        Call::Ipc(e) => self.ipc_manager.free(e),
                        _ => (),
                    }
                }
            }
        }
    }

    pub fn save_state(&self) -> ExternalState {
        let signatures = self.externals.iter().map(|o| o.as_ref().map(|e| e.signature.clone())).collect();
        ExternalState { signatures }
    }

    pub fn load_state(&mut self, mut state: ExternalState) {
        self.externals.clear();
        for opt in state.signatures.drain(..) {
            let external = opt.map(|s| External { call: self.make_call(&s).unwrap(), signature: s });
            self.externals.push(external);
        }
    }

    fn should_dummy(&self, signature: &dll::ExternalSignature) -> Option<gml::Value> {
        let dll = &signature.dll;
        let sym = &signature.symbol;
        let dll = emulated::dll_file_name(dll);

        let mut dummy = None;
        if self.dummy_audio {
            if dll.eq_ignore_ascii_case("gmfmodsimple.dll") {
                if sym == "FMODSoundAdd" {
                    dummy = Some(gml::Value::Real(1.into()));
                } else {
                    dummy = Some(gml::Value::Real(0.into()));
                }
            } else if dll.eq_ignore_ascii_case("ssound.dll") || dll.eq_ignore_ascii_case("supersound.dll") {
                if sym == "SS_Init" {
                    dummy = Some(gml::Value::Str("Yes".into()));
                } else {
                    dummy = Some(gml::Value::Real(0.into()));
                }
            } else if dll.eq_ignore_ascii_case("sgaudio.dll") || dll.eq_ignore_ascii_case("sxms-3.dll") {
                dummy = Some(gml::Value::Real(0.into()));
            } else if dll.eq_ignore_ascii_case("caster.dll") {
                if sym == "caster_error_message" || sym == "caster_version" {
                    dummy = Some(gml::Value::Str("".into()));
                } else {
                    dummy = Some(gml::Value::Real(0.into()));
                }
            }
        }

        if dll.eq_ignore_ascii_case("gmeffect_0.1.dll") {
            // TODO: don't
            // ^ floogle's original comment, whatever it may mean
            // ^ viri's original comment, made without consulting floogle
            dummy = Some(gml::Value::Real(0.into()));
        }

        if crate::devtest::config().is_some() {
            let ty = |t: &dll::ValueType| match t {
                dll::ValueType::Real => "real",
                dll::ValueType::Str => "string",
            };
            eprintln!(
                "[devtest] external_define {} :: {}({}) -> {} [{:?}] => {}",
                dll,
                sym,
                signature.type_args.iter().map(ty).collect::<Vec<_>>().join(", "),
                ty(&signature.type_return),
                signature.call_conv,
                if dummy.is_some() { "dummy" } else if crate::devtest::dummy_dlls() { "dummy(forced)" } else { "real" }
            );
        }
        if dummy.is_none() && crate::devtest::dummy_dlls() {
            // As on Android (see make_call)
            dummy = Some(match signature.type_return {
                dll::ValueType::Str => gml::Value::Str("".into()),
                dll::ValueType::Real => gml::Value::Real(0.into()),
            });
        }

        dummy
    }
}
