//! The C interface of the core.

mod calendar;
mod callbacks;
mod ffi;
mod files;
mod instance;
mod preparation;

use ffi::{AvInfo, GameInfo, SystemInfo};
use instance::instance;
use rrc_core::machine::Machine;
use std::ffi::{c_char, c_uint, c_void};

#[unsafe(no_mangle)]
pub extern "C" fn retro_api_version() -> c_uint {
    ffi::API_VERSION
}

/// # Safety
/// `info` is valid for a write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn retro_get_system_info(info: *mut SystemInfo) {
    let filled = SystemInfo {
        library_name: c"RRC".as_ptr(),
        library_version: concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast(),
        valid_extensions: c"sfc|smc|swc|fig".as_ptr(),
        need_fullpath: false,
        block_extract: false,
    };
    // SAFETY: the caller promises that `info` is valid for a write.
    unsafe { info.write(filled) }
}

/// # Safety
/// `info` is valid for a write.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn retro_get_system_av_info(info: *mut AvInfo) {
    // SAFETY: the caller promises that `info` is valid for a write.
    unsafe { info.write(instance().av_info()) }
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_set_environment(callback: ffi::EnvironmentFn) {
    instance().callbacks.environment = Some(callback);
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_set_video_refresh(callback: ffi::VideoFn) {
    instance().callbacks.video = Some(callback);
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_set_audio_sample(_callback: ffi::AudioFn) {}

#[unsafe(no_mangle)]
pub extern "C" fn retro_set_audio_sample_batch(callback: ffi::AudioBatchFn) {
    instance().callbacks.audio = Some(callback);
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_set_input_poll(callback: ffi::InputPollFn) {
    instance().callbacks.input_poll = Some(callback);
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_set_input_state(callback: ffi::InputStateFn) {
    instance().callbacks.input_state = Some(callback);
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_set_controller_port_device(_port: c_uint, _device: c_uint) {}

#[unsafe(no_mangle)]
pub extern "C" fn retro_init() {}

#[unsafe(no_mangle)]
pub extern "C" fn retro_deinit() {}

/// # Safety
/// `game` is null, or points to a `GameInfo` whose `data` holds `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn retro_load_game(game: *const GameInfo) -> bool {
    // SAFETY: the caller promises that `game` is null or valid.
    let Some(game) = (unsafe { game.as_ref() }) else {
        return false;
    };
    if game.data.is_null() {
        return false;
    }
    // SAFETY: the caller promises that `data` holds `size` bytes.
    let rom = unsafe { std::slice::from_raw_parts(game.data.cast::<u8>(), game.size) };
    instance().load(rom)
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_load_game_special(
    _kind: c_uint,
    _info: *const GameInfo,
    _count: usize,
) -> bool {
    false
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_unload_game() {
    instance().unload();
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_run() {
    instance().run();
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_reset() {
    instance().reset();
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_serialize_size() -> usize {
    instance().machine.as_mut().map_or(0, Machine::state_size)
}

/// # Safety
/// `data` holds `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn retro_serialize(data: *mut c_void, size: usize) -> bool {
    // SAFETY: the caller promises that `data` holds `size` bytes.
    let bytes = unsafe { std::slice::from_raw_parts_mut(data.cast::<u8>(), size) };
    let mut instance = instance();
    let machine = instance.machine.as_mut();
    machine.is_some_and(|machine| machine.save_state(bytes))
}

/// # Safety
/// `data` holds `size` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn retro_unserialize(data: *const c_void, size: usize) -> bool {
    // SAFETY: the caller promises that `data` holds `size` bytes.
    let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size) };
    let mut instance = instance();
    let machine = instance.machine.as_mut();
    machine.is_some_and(|machine| machine.load_state(bytes))
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_cheat_reset() {}

#[unsafe(no_mangle)]
pub extern "C" fn retro_cheat_set(_index: c_uint, _enabled: bool, _code: *const c_char) {}

#[unsafe(no_mangle)]
pub extern "C" fn retro_get_region() -> c_uint {
    if instance().is_pal() {
        ffi::REGION_PAL
    } else {
        ffi::REGION_NTSC
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_get_memory_data(id: c_uint) -> *mut c_void {
    let mut instance = instance();
    match instance.memory(id) {
        [] => std::ptr::null_mut(),
        bytes => bytes.as_mut_ptr().cast(),
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn retro_get_memory_size(id: c_uint) -> usize {
    instance().memory(id).len()
}
