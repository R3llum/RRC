//! A small libretro frontend without a window. It loads any core and runs it.

use crate::picture::{Picture, from_rgb565};
use std::ffi::{CStr, CString, c_char, c_uint, c_void};
use std::sync::{Mutex, MutexGuard, PoisonError};

const ENV_GET_CAN_DUPE: c_uint = 3;
const ENV_GET_SYSTEM_DIRECTORY: c_uint = 9;
const ENV_SET_PIXEL_FORMAT: c_uint = 10;
const ENV_GET_VARIABLE: c_uint = 15;
const ENV_GET_SAVE_DIRECTORY: c_uint = 31;
const FORMAT_XRGB8888: c_uint = 1;
const FORMAT_RGB565: c_uint = 2;
const DEVICE_JOYPAD: c_uint = 1;

/// Our core compiles everything before its first frame. bsnes changes the colors unless told not to.
const OPTIONS: [(&CStr, &CStr); 7] = [
    (c"rrc_recompiler", c"wait"),
    (c"bsnes_blur_emulation", c"OFF"),
    (c"bsnes_video_gamma", c"100"),
    (c"bsnes_mode7_perspective", c"OFF"),
    (c"bsnes_entropy", c"None"),
    (c"bsnes_ppu_no_sprite_limit", c"OFF"),
    (c"bsnes_coprocessor_prefer_hle", c"OFF"),
];

#[repr(C)]
struct Variable {
    key: *const c_char,
    value: *const c_char,
}

/// What the core gave us. libretro callbacks carry no user data, so this must be global.
struct Received {
    format: c_uint,
    picture: Picture,
    samples: Vec<i16>,
    /// Two joypads, in the order of the hardware: the first button of libretro is in bit 15.
    buttons: [u16; 2],
    /// Pictures and sound are dropped, so that they cost no time.
    unseen: bool,
    directory: Option<CString>,
    /// Options from the environment, such as `RRC_THREADS=off rrc-bench ...`.
    chosen: Vec<(CString, CString)>,
}

static RECEIVED: Mutex<Received> = Mutex::new(Received {
    format: 0,
    picture: Picture {
        width: 0,
        height: 0,
        pixels: Vec::new(),
    },
    samples: Vec::new(),
    buttons: [0; 2],
    unseen: false,
    directory: None,
    chosen: Vec::new(),
});

fn received() -> MutexGuard<'static, Received> {
    RECEIVED.lock().unwrap_or_else(PoisonError::into_inner)
}

unsafe extern "C" fn environment(command: c_uint, data: *mut c_void) -> bool {
    match command {
        ENV_GET_CAN_DUPE => {
            // SAFETY: this command passes a pointer to a bool.
            unsafe { data.cast::<bool>().write(true) };
            true
        }
        ENV_SET_PIXEL_FORMAT => {
            // SAFETY: this command passes a pointer to the format.
            received().format = unsafe { data.cast::<c_uint>().read() };
            true
        }
        ENV_GET_SYSTEM_DIRECTORY | ENV_GET_SAVE_DIRECTORY => {
            let Some(directory) = received().directory.as_ref().map(|path| path.as_ptr()) else {
                return false;
            };
            // SAFETY: these commands pass a pointer to a string pointer.
            unsafe { data.cast::<*const c_char>().write(directory) };
            true
        }
        ENV_GET_VARIABLE => {
            // SAFETY: this command passes a pointer to a key with room for its value.
            unsafe { answer_option(&mut *data.cast::<Variable>()) }
        }
        _ => false,
    }
}

/// # Safety
/// The key is a valid string.
unsafe fn answer_option(variable: &mut Variable) -> bool {
    // SAFETY: the caller promises it.
    let key = unsafe { CStr::from_ptr(variable.key) };
    let received = received();
    let chosen = received
        .chosen
        .iter()
        .map(|(name, value)| (&**name, &**value));
    let Some((_, value)) = chosen.chain(OPTIONS).find(|(name, _)| *name == key) else {
        return false;
    };
    // The list stays as it is while the core runs.
    variable.value = value.as_ptr();
    true
}

unsafe extern "C" fn video(data: *const c_void, width: c_uint, height: c_uint, pitch: usize) {
    if data.is_null() {
        return;
    }
    let (width, height) = (width as usize, height as usize);
    let mut received = received();
    if received.unseen {
        return;
    }
    let format = received.format;
    let picture = &mut received.picture;
    (picture.width, picture.height) = (width, height);
    picture.pixels.clear();
    for y in 0..height {
        for x in 0..width {
            // SAFETY: the core gives `height` lines of `pitch` bytes, with `width` pixels in each.
            let pixel = unsafe {
                let line = data.cast::<u8>().add(y * pitch);
                match format {
                    FORMAT_XRGB8888 => line.cast::<u32>().add(x).read_unaligned() & 0x00ff_ffff,
                    FORMAT_RGB565 => from_rgb565(line.cast::<u16>().add(x).read_unaligned()),
                    _ => 0,
                }
            };
            picture.pixels.push(pixel);
        }
    }
}

unsafe extern "C" fn audio_sample(left: i16, right: i16) {
    received().samples.extend_from_slice(&[left, right]);
}

unsafe extern "C" fn audio_batch(data: *const i16, frames: usize) -> usize {
    let mut received = received();
    if !received.unseen {
        // SAFETY: the core gives a left and a right value for each frame.
        let samples = unsafe { std::slice::from_raw_parts(data, frames * 2) };
        received.samples.extend_from_slice(samples);
    }
    frames
}

unsafe extern "C" fn input_poll() {}

unsafe extern "C" fn input_state(port: c_uint, device: c_uint, _: c_uint, id: c_uint) -> i16 {
    let buttons = received().buttons.get(port as usize).copied().unwrap_or(0);
    i16::from(device == DEVICE_JOYPAD && id < 16 && buttons << id & 0x8000 != 0)
}

#[repr(C)]
struct GameInfo {
    path: *const c_char,
    data: *const c_void,
    size: usize,
    meta: *const c_char,
}

#[repr(C)]
#[derive(Default)]
struct AvInfo {
    size: [c_uint; 4],
    aspect: f32,
    frame_rate: f64,
    sample_rate: f64,
}

/// A loaded core.
pub struct Core {
    library: *mut c_void,
    run: unsafe extern "C" fn(),
}

impl Core {
    /// Loads the core in the file `path`.
    ///
    /// # Errors
    /// When the file is not a libretro core.
    pub fn open(path: &str, directory: &str) -> Result<Self, String> {
        received().directory = Some(CString::new(directory).map_err(|error| error.to_string())?);
        received().chosen = std::env::vars()
            .filter(|(name, _)| name.starts_with("RRC_"))
            .filter_map(|(name, value)| {
                Some((
                    CString::new(name.to_lowercase()).ok()?,
                    CString::new(value).ok()?,
                ))
            })
            .collect();
        let path = CString::new(path).map_err(|error| error.to_string())?;
        // SAFETY: `path` is a C string. The core's start code is trusted.
        let library = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW) };
        if library.is_null() {
            // SAFETY: dlopen just failed, so dlerror gives a valid string.
            let error = unsafe { CStr::from_ptr(libc::dlerror()) };
            return Err(error.to_string_lossy().into_owned());
        }
        // SAFETY: libretro defines the types of these functions.
        unsafe {
            let run = symbol::<unsafe extern "C" fn()>(library, c"retro_run")?;
            let core = Self { library, run };
            core.set_callbacks()?;
            symbol::<unsafe extern "C" fn()>(library, c"retro_init")?();
            Ok(core)
        }
    }

    /// # Safety
    /// The library is a libretro core.
    unsafe fn set_callbacks(&self) -> Result<(), String> {
        type Setter<F> = unsafe extern "C" fn(F);
        let library = self.library;
        // SAFETY: libretro defines the types of these functions.
        unsafe {
            let set: Setter<unsafe extern "C" fn(c_uint, *mut c_void) -> bool> =
                symbol(library, c"retro_set_environment")?;
            set(environment);
            let set: Setter<unsafe extern "C" fn(*const c_void, c_uint, c_uint, usize)> =
                symbol(library, c"retro_set_video_refresh")?;
            set(video);
            let set: Setter<unsafe extern "C" fn(i16, i16)> =
                symbol(library, c"retro_set_audio_sample")?;
            set(audio_sample);
            let set: Setter<unsafe extern "C" fn(*const i16, usize) -> usize> =
                symbol(library, c"retro_set_audio_sample_batch")?;
            set(audio_batch);
            let set: Setter<unsafe extern "C" fn()> = symbol(library, c"retro_set_input_poll")?;
            set(input_poll);
            let set: Setter<unsafe extern "C" fn(c_uint, c_uint, c_uint, c_uint) -> i16> =
                symbol(library, c"retro_set_input_state")?;
            set(input_state);
        }
        Ok(())
    }

    /// Starts a game.
    ///
    /// # Errors
    /// When the core refuses it.
    pub fn load(&self, path: &str, rom: &[u8]) -> Result<(), String> {
        let path = CString::new(path).map_err(|error| error.to_string())?;
        let game = GameInfo {
            path: path.as_ptr(),
            data: rom.as_ptr().cast(),
            size: rom.len(),
            meta: std::ptr::null(),
        };
        // SAFETY: `game` lives until the call returns, which is all libretro asks for.
        let loaded = unsafe {
            let load: unsafe extern "C" fn(*const GameInfo) -> bool =
                symbol(self.library, c"retro_load_game")?;
            load(&raw const game)
        };
        if loaded {
            Ok(())
        } else {
            Err("the core refused the game".to_owned())
        }
    }

    /// How many samples the core makes in a second.
    ///
    /// # Errors
    /// When the core cannot say.
    pub fn sample_rate(&self) -> Result<f64, String> {
        let mut info = AvInfo::default();
        // SAFETY: libretro defines the type of this function, and `info` has room for the answer.
        unsafe {
            let get: unsafe extern "C" fn(*mut AvInfo) =
                symbol(self.library, c"retro_get_system_av_info")?;
            get(&raw mut info);
        }
        Ok(info.sample_rate)
    }

    /// A save state.
    ///
    /// # Errors
    /// When the core does not make one.
    pub fn state(&self) -> Result<Vec<u8>, String> {
        // SAFETY: libretro defines the types of these functions, and `state` has the size that the
        // core asks for.
        unsafe {
            let size: unsafe extern "C" fn() -> usize =
                symbol(self.library, c"retro_serialize_size")?;
            let save: unsafe extern "C" fn(*mut u8, usize) -> bool =
                symbol(self.library, c"retro_serialize")?;
            let mut state = vec![0; size()];
            if save(state.as_mut_ptr(), state.len()) {
                Ok(state)
            } else {
                Err("the core made no save state".to_owned())
            }
        }
    }

    /// Runs one frame with these buttons held.
    pub fn run(&self, buttons: [u16; 2]) {
        received().buttons = buttons;
        // SAFETY: a game is loaded, and nothing holds the lock that the callbacks take.
        unsafe { (self.run)() }
    }

    /// Runs one frame and drops the picture and the sound.
    pub fn run_unseen(&self, buttons: [u16; 2]) {
        received().unseen = true;
        self.run(buttons);
    }

    /// The last picture.
    pub fn picture(&self) -> Picture {
        received().picture.clone()
    }

    /// The sound since the last call, left and right in turn.
    pub fn take_samples(&self) -> Vec<i16> {
        std::mem::take(&mut received().samples)
    }
}

/// Ends the game, so that the core can write its files.
impl Drop for Core {
    fn drop(&mut self) {
        for name in [c"retro_unload_game", c"retro_deinit"] {
            // SAFETY: libretro defines the types of these functions.
            unsafe {
                if let Ok(function) = symbol::<unsafe extern "C" fn()>(self.library, name) {
                    function();
                }
            }
        }
    }
}

/// # Safety
/// `F` is the type of the function called `name`.
unsafe fn symbol<F: Copy>(library: *mut c_void, name: &CStr) -> Result<F, String> {
    // SAFETY: `library` came from dlopen.
    let address = unsafe { libc::dlsym(library, name.as_ptr()) };
    if address.is_null() {
        return Err(format!("the core has no {}", name.to_string_lossy()));
    }
    // SAFETY: the caller promises that `F` is the right function pointer type.
    Ok(unsafe { std::mem::transmute_copy(&address) })
}
