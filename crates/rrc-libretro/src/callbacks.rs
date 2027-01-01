//! What the frontend can do for us.

use crate::ffi;
use rrc_core::options::{Options, SuperFxSpeed};
use rrc_core::ppu::PITCH;
use std::ffi::{CStr, CString, OsStr, c_char, c_int, c_uint, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

/// libretro numbers the buttons in the order in which the joypad sends them.
const BUTTONS: [&CStr; 12] = [
    c"B", c"Y", c"Select", c"Start", c"Up", c"Down", c"Left", c"Right", c"A", c"X", c"L", c"R",
];
const RECOMPILER: &CStr = c"rrc_recompiler";
const THREADS: &CStr = c"rrc_threads";
const PICTURE_ON_ALL_CORES: &CStr = c"rrc_picture_on_all_cores";
const REDUCE_SLOWDOWN: &CStr = c"rrc_reduce_slowdown";
const REDUCE_FLICKER: &CStr = c"rrc_reduce_flicker";
const SUPER_FX_SPEED: &CStr = c"rrc_super_fx_speed";
/// How long a message stays, in frames.
const MESSAGE: c_uint = 300;

/// The option `Recompiler`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    On,
    Off,
    /// As `On`, but the first frame waits until everything is compiled. For tests and benchmarks.
    Wait,
}

/// What the frontend gave us to call.
#[derive(Clone, Copy)]
pub struct Callbacks {
    pub environment: Option<ffi::EnvironmentFn>,
    pub video: Option<ffi::VideoFn>,
    pub audio: Option<ffi::AudioBatchFn>,
    pub input_poll: Option<ffi::InputPollFn>,
    pub input_state: Option<ffi::InputStateFn>,
}

impl Callbacks {
    /// Tells the frontend about our pixels and buttons. False when it cannot show our pixels.
    pub fn prepare(&self) -> bool {
        let Some(environment) = self.environment else {
            return false;
        };
        let button = |port: c_uint, id: c_uint, description: *const _| ffi::InputDescriptor {
            port,
            device: ffi::DEVICE_JOYPAD,
            index: 0,
            id,
            description,
        };
        let mut descriptors: Vec<ffi::InputDescriptor> = (0..2)
            .flat_map(|port| (0..).zip(BUTTONS).map(move |(id, name)| (port, id, name)))
            .map(|(port, id, name)| button(port, id, name.as_ptr()))
            .collect();
        // The end of the list.
        descriptors.push(button(0, 0, std::ptr::null()));
        let option = |key, value| ffi::Variable { key, value };
        let mut options = [
            option(RECOMPILER.as_ptr(), c"Recompiler; on|off".as_ptr()),
            option(THREADS.as_ptr(), c"Threads; on|off".as_ptr()),
            option(
                REDUCE_SLOWDOWN.as_ptr(),
                c"Reduce slowdown; off|on".as_ptr(),
            ),
            option(REDUCE_FLICKER.as_ptr(), c"Reduce flicker; off|on".as_ptr()),
            option(
                SUPER_FX_SPEED.as_ptr(),
                c"Super FX speed; 100%|150%|200%".as_ptr(),
            ),
            option(
                PICTURE_ON_ALL_CORES.as_ptr(),
                c"Picture on all cores (experimental); off|on".as_ptr(),
            ),
            option(std::ptr::null(), std::ptr::null()),
        ];
        let mut format = ffi::PIXEL_FORMAT_RGB565;
        let data: *mut c_void = (&raw mut format).cast();
        // SAFETY: the frontend gave this function. The first two commands take lists that end
        // with an empty entry, the third a pointer to a c_uint.
        unsafe {
            environment(ffi::ENV_SET_VARIABLES, options.as_mut_ptr().cast());
            environment(
                ffi::ENV_SET_INPUT_DESCRIPTORS,
                descriptors.as_mut_ptr().cast(),
            );
            environment(ffi::ENV_SET_PIXEL_FORMAT, data)
        }
    }

    /// The buttons that both players hold, the first one in bit 15.
    pub fn buttons(&self) -> [u16; 2] {
        let (Some(poll), Some(state)) = (self.input_poll, self.input_state) else {
            return [0; 2];
        };
        // SAFETY: the frontend gave this function.
        unsafe { poll() };
        [0, 1].map(|port| {
            (0..12).fold(0, |held, id| {
                // SAFETY: the frontend gave this function.
                let pressed = unsafe { state(port, ffi::DEVICE_JOYPAD, 0, id) } != 0;
                held | u16::from(pressed) << (15 - id)
            })
        })
    }

    pub fn show(&self, (width, height, pixels): (u32, u32, &[u16])) {
        if let Some(video) = self.video {
            // SAFETY: `pixels` holds `height` lines of PITCH pixels.
            unsafe {
                video(
                    pixels.as_ptr().cast(),
                    width,
                    height,
                    PITCH * size_of::<u16>(),
                );
            }
        }
    }

    /// Whether the frontend will show the next picture.
    pub fn wants_picture(&self) -> bool {
        let mut wanted: c_int = 0;
        // SAFETY: this command takes a pointer to an int.
        let is_known =
            unsafe { self.ask(ffi::ENV_GET_AUDIO_VIDEO_ENABLE, (&raw mut wanted).cast()) };
        !is_known || wanted & 1 != 0
    }

    /// Shows the last picture again. False when the frontend cannot do that.
    pub fn repeat(&self, (width, height): (u32, u32)) -> bool {
        let mut can = false;
        // SAFETY: this command takes a pointer to a bool.
        let is_known = unsafe { self.ask(ffi::ENV_GET_CAN_DUPE, (&raw mut can).cast()) };
        let Some(video) = self.video.filter(|_| is_known && can) else {
            return false;
        };
        // SAFETY: the frontend said that it takes no pixels as the last picture.
        unsafe { video(std::ptr::null(), width, height, PITCH * size_of::<u16>()) };
        true
    }

    pub fn play(&self, samples: &[i16]) {
        if let Some(audio) = self.audio {
            // SAFETY: `samples` holds a left and a right value for each sample.
            unsafe { audio(samples.as_ptr(), samples.len() / 2) };
        }
    }

    /// What the player chose for an option, if the frontend knows.
    fn option(&self, key: &CStr) -> Option<Vec<u8>> {
        let mut option = ffi::Variable {
            key: key.as_ptr(),
            value: std::ptr::null(),
        };
        let data = (&raw mut option).cast();
        // SAFETY: this command takes a pointer to a key, with room for its value.
        if !unsafe { self.ask(ffi::ENV_GET_VARIABLE, data) } || option.value.is_null() {
            return None;
        }
        // SAFETY: the frontend gives a valid string.
        Some(unsafe { CStr::from_ptr(option.value) }.to_bytes().to_vec())
    }

    /// The option `Recompiler`. It is on unless the player says no.
    pub fn choice(&self) -> Choice {
        match self.option(RECOMPILER).as_deref() {
            Some(b"off") => Choice::Off,
            Some(b"wait") => Choice::Wait,
            _ => Choice::On,
        }
    }

    /// The option `Threads`: whether other threads help. They do unless the player says no.
    pub fn threads(&self) -> bool {
        self.option(THREADS).as_deref() != Some(b"off")
    }

    /// The option `Picture on all cores (experimental)`.
    pub fn draws_on_all_cores(&self) -> bool {
        self.option(PICTURE_ON_ALL_CORES).as_deref() == Some(b"on")
    }

    /// The options that may change while a game runs. They are off unless the player says yes.
    pub fn options(&self) -> Options {
        let is_on = |key| self.option(key).as_deref() == Some(b"on");
        Options {
            reduce_slowdown: is_on(REDUCE_SLOWDOWN),
            reduce_flicker: is_on(REDUCE_FLICKER),
            super_fx_speed: match self.option(SUPER_FX_SPEED).as_deref() {
                Some(b"150%") => SuperFxSpeed::Faster,
                Some(b"200%") => SuperFxSpeed::Double,
                _ => SuperFxSpeed::Usual,
            },
        }
    }

    /// Whether the player changed an option since the last time that we read one.
    pub fn has_new_options(&self) -> bool {
        let mut is_new = false;
        // SAFETY: this command takes a pointer to a bool.
        let is_known = unsafe { self.ask(ffi::ENV_GET_VARIABLE_UPDATE, (&raw mut is_new).cast()) };
        is_known && is_new
    }

    /// Where files of games go.
    pub fn save_directory(&self) -> Option<PathBuf> {
        let mut path: *const c_char = std::ptr::null();
        let data = (&raw mut path).cast();
        // SAFETY: this command takes a pointer to a pointer to a string.
        if !unsafe { self.ask(ffi::ENV_GET_SAVE_DIRECTORY, data) } || path.is_null() {
            return None;
        }
        // SAFETY: the frontend gives a valid string.
        let path = unsafe { CStr::from_ptr(path) };
        Some(PathBuf::from(OsStr::from_bytes(path.to_bytes())))
    }

    /// Shows a text on top of the game.
    pub fn tell(&self, text: &str) {
        let Ok(text) = CString::new(text) else {
            return;
        };
        let mut message = ffi::Message {
            text: text.as_ptr(),
            frames: MESSAGE,
        };
        // SAFETY: this command takes a pointer to a message, and copies the text.
        unsafe { self.ask(ffi::ENV_SET_MESSAGE, (&raw mut message).cast()) };
    }

    /// # Safety
    /// `data` is what `command` expects.
    unsafe fn ask(&self, command: c_uint, data: *mut c_void) -> bool {
        // SAFETY: the frontend gave this function, and the caller knows the command.
        self.environment
            .is_some_and(|environment| unsafe { environment(command, data) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// The size of the last picture that came without pixels.
    static REPEATED: Mutex<Option<(u32, u32)>> = Mutex::new(None);

    /// A frontend that repeats pictures, and does not show the next one.
    unsafe extern "C" fn hides(command: c_uint, data: *mut c_void) -> bool {
        // SAFETY: the commands take pointers to these types.
        unsafe {
            match command {
                ffi::ENV_GET_CAN_DUPE => data.cast::<bool>().write(true),
                ffi::ENV_GET_AUDIO_VIDEO_ENABLE => data.cast::<c_int>().write(2),
                _ => return false,
            }
        }
        true
    }

    /// A frontend in which the player has just chosen `Reduce slowdown` and a faster Super FX.
    unsafe extern "C" fn has_changed(command: c_uint, data: *mut c_void) -> bool {
        // SAFETY: the commands take pointers to these types, and keys are valid strings.
        unsafe {
            match command {
                ffi::ENV_GET_VARIABLE_UPDATE => data.cast::<bool>().write(true),
                ffi::ENV_GET_VARIABLE => {
                    let option = &mut *data.cast::<ffi::Variable>();
                    let key = CStr::from_ptr(option.key);
                    option.value = if key == REDUCE_SLOWDOWN {
                        c"on".as_ptr()
                    } else if key == SUPER_FX_SPEED {
                        c"150%".as_ptr()
                    } else {
                        return false;
                    };
                }
                _ => return false,
            }
        }
        true
    }

    unsafe extern "C" fn knows_nothing(_: c_uint, _: *mut c_void) -> bool {
        false
    }

    unsafe extern "C" fn video(pixels: *const c_void, width: c_uint, height: c_uint, _: usize) {
        if pixels.is_null() {
            *REPEATED.lock().unwrap() = Some((width, height));
        }
    }

    fn callbacks(environment: ffi::EnvironmentFn) -> Callbacks {
        Callbacks {
            environment: Some(environment),
            video: Some(video),
            audio: None,
            input_poll: None,
            input_state: None,
        }
    }

    #[test]
    fn a_game_is_as_on_the_console_unless_the_player_says_so() {
        let simple = callbacks(knows_nothing);
        assert!(!simple.has_new_options());
        assert_eq!(simple.options(), Options::default());
        let changed = callbacks(has_changed);
        assert!(changed.has_new_options());
        let chosen = Options {
            reduce_slowdown: true,
            reduce_flicker: false,
            super_fx_speed: SuperFxSpeed::Faster,
        };
        assert_eq!(changed.options(), chosen);
    }

    #[test]
    fn a_picture_is_left_out_only_when_the_frontend_says_so() {
        let simple = callbacks(knows_nothing);
        assert!(simple.wants_picture());
        assert!(!simple.repeat((256, 224)));
        assert_eq!(*REPEATED.lock().unwrap(), None);

        let able = callbacks(hides);
        assert!(!able.wants_picture());
        assert!(able.repeat((256, 224)));
        assert_eq!(*REPEATED.lock().unwrap(), Some((256, 224)));
    }
}
