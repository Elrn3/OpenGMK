//! Old functions for time, joysticks and sound.

use super::{functions, threads::MILLISECOND};

const NO_JOYSTICK: u32 = 167; // JOYERR_UNPLUGGED
const BAD_DEVICE: u32 = 2; // MMSYSERR_BADDEVICEID
const MCI_CANNOT_LOAD: u32 = 266;

functions! { FUNCTIONS, stdcall, pc:
    timeGetTime() { pc.look(1, |pc| ((pc.time_since_boot() / MILLISECOND) as u32).into()) }
    timeBeginPeriod(_period) { 0 }
    timeEndPeriod(_period) { 0 }
    timeGetDevCaps(out, _size) {
        pc.cpu.memory.set(out, 1u32);
        pc.cpu.memory.set(out + 4, 1_000_000u32);
        0
    }
    joyGetNumDevs() { 16 }
    joyGetPos(_n, _out) { NO_JOYSTICK }
    joyGetPosEx(_n, _out) { NO_JOYSTICK }
    joyGetDevCapsA(_n, _out, _size) { NO_JOYSTICK }
    joyGetDevCapsW(_n, _out, _size) { NO_JOYSTICK }
    joySetCapture(_window, _n, _period, _changed) { NO_JOYSTICK }
    joyReleaseCapture(_n) { NO_JOYSTICK }
    mciSendStringA(command, out, size, _window) {
        let command = pc.ansi_text(command);
        pc.log(format_args!("the program wanted Windows to {}", command));
        pc.put_text(out, size, "", false);
        MCI_CANNOT_LOAD
    }
    mciSendStringW(command, out, size, _window) {
        let command = pc.wide_text(command);
        pc.log(format_args!("the program wanted Windows to {}", command));
        pc.put_text(out, size, "", true);
        MCI_CANNOT_LOAD
    }
    mciGetErrorStringA(_error, out, size) {
        pc.put_text(out, size, "The driver cannot be loaded.", false);
        true
    }
    PlaySoundA(_sound, _module, _flags) { false }
    PlaySoundW(_sound, _module, _flags) { false }
    waveInGetNumDevs() { 0 }
    waveInGetDevCapsA(_n, _out, _size) { BAD_DEVICE }
    waveInGetDevCapsW(_n, _out, _size) { BAD_DEVICE }
    waveInOpen(_out, _n, _format, _callback, _instance, _flags) { BAD_DEVICE }
    waveInClose(_device) { BAD_DEVICE }
    waveInStart(_device) { BAD_DEVICE }
    waveInStop(_device) { BAD_DEVICE }
    waveInReset(_device) { BAD_DEVICE }
    waveInAddBuffer(_device, _header, _size) { BAD_DEVICE }
    waveInPrepareHeader(_device, _header, _size) { BAD_DEVICE }
    waveInUnprepareHeader(_device, _header, _size) { BAD_DEVICE }
    waveOutGetNumDevs() { 0 }
    waveOutGetDevCapsA(_n, _out, _size) { BAD_DEVICE }
    waveOutGetDevCapsW(_n, _out, _size) { BAD_DEVICE }
    waveOutOpen(_out, _n, _format, _callback, _instance, _flags) { BAD_DEVICE }
    waveOutClose(_device) { BAD_DEVICE }
    waveOutReset(_device) { BAD_DEVICE }
    waveOutRestart(_device) { BAD_DEVICE }
    waveOutPrepareHeader(_device, _header, _size) { BAD_DEVICE }
    waveOutUnprepareHeader(_device, _header, _size) { BAD_DEVICE }
    waveOutWrite(_device, _header, _size) { BAD_DEVICE }
}
