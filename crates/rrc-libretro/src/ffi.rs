//! The part of the libretro interface that RRC uses.
//!
//! Numbers and layouts from `libretro.h`, Copyright (C) 2010-2024 The RetroArch team, MIT license.

use std::ffi::{c_char, c_uint, c_void};

pub const API_VERSION: c_uint = 1;
pub const REGION_NTSC: c_uint = 0;
pub const REGION_PAL: c_uint = 1;
pub const DEVICE_JOYPAD: c_uint = 1;
pub const MEMORY_SAVE_RAM: c_uint = 0;
pub const MEMORY_RTC: c_uint = 1;
pub const PIXEL_FORMAT_RGB565: c_uint = 2;
/// Whether the frontend repeats the last picture when it gets no pixels.
pub const ENV_GET_CAN_DUPE: c_uint = 3;
pub const ENV_SET_MESSAGE: c_uint = 6;
pub const ENV_SET_PIXEL_FORMAT: c_uint = 10;
pub const ENV_SET_INPUT_DESCRIPTORS: c_uint = 11;
pub const ENV_GET_VARIABLE: c_uint = 15;
pub const ENV_GET_VARIABLE_UPDATE: c_uint = 17;
pub const ENV_SET_VARIABLES: c_uint = 16;
pub const ENV_GET_SAVE_DIRECTORY: c_uint = 31;
/// What the frontend will use of the next frame: the picture (bit 0), the sound (bit 1).
pub const ENV_GET_AUDIO_VIDEO_ENABLE: c_uint = 47 | 0x10000;

pub type EnvironmentFn = unsafe extern "C" fn(c_uint, *mut c_void) -> bool;
pub type VideoFn = unsafe extern "C" fn(*const c_void, c_uint, c_uint, usize);
pub type AudioFn = unsafe extern "C" fn(i16, i16);
pub type AudioBatchFn = unsafe extern "C" fn(*const i16, usize) -> usize;
pub type InputPollFn = unsafe extern "C" fn();
pub type InputStateFn = unsafe extern "C" fn(c_uint, c_uint, c_uint, c_uint) -> i16;

#[repr(C)]
pub struct SystemInfo {
    pub library_name: *const c_char,
    pub library_version: *const c_char,
    pub valid_extensions: *const c_char,
    pub need_fullpath: bool,
    pub block_extract: bool,
}

#[repr(C)]
pub struct Geometry {
    pub base_width: c_uint,
    pub base_height: c_uint,
    pub max_width: c_uint,
    pub max_height: c_uint,
    pub aspect_ratio: f32,
}

#[repr(C)]
pub struct Timing {
    pub fps: f64,
    pub sample_rate: f64,
}

#[repr(C)]
pub struct AvInfo {
    pub geometry: Geometry,
    pub timing: Timing,
}

#[repr(C)]
pub struct GameInfo {
    pub path: *const c_char,
    pub data: *const c_void,
    pub size: usize,
    pub meta: *const c_char,
}

#[repr(C)]
pub struct InputDescriptor {
    pub port: c_uint,
    pub device: c_uint,
    pub index: c_uint,
    pub id: c_uint,
    pub description: *const c_char,
}

/// A core option. When it is offered, the value is "Name; first|second", and the first is the default.
#[repr(C)]
pub struct Variable {
    pub key: *const c_char,
    pub value: *const c_char,
}

#[repr(C)]
pub struct Message {
    pub text: *const c_char,
    /// How long it stays.
    pub frames: c_uint,
}
