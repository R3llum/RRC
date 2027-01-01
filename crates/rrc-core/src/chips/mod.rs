//! Chips inside a cartridge that calculate for the game.

pub mod calendar;
pub mod compiled;
pub mod cx4;
pub mod dsp1;
pub mod dsp2;
pub mod gsu;
pub mod obc1;
pub mod sa1;
pub mod sdd1;
pub mod spc7110;
pub mod srtc;
pub mod st010;

use crate::bus::memory::Block;
use crate::state::{Field, State};
use calendar::Calendar;
use compiled::CodePlace;
use cx4::Cx4;
use dsp1::Dsp1;
use dsp2::Dsp2;
use gsu::Gsu;
use sa1::Sa1;
use sdd1::Sdd1;
use spc7110::Spc7110;
use srtc::Srtc;
use st010::St010;

pub enum Chip {
    None,
    Dsp1(Box<Dsp1>),
    Dsp2(Box<Dsp2>),
    Sa1(Box<Sa1>),
    SuperFx(Box<Gsu>),
    Sdd1(Box<Sdd1>),
    Cx4(Box<Cx4>),
    /// It has no state, only RAM.
    Obc1,
    /// All that changes is in its RAM.
    St010(Box<St010>),
    Srtc(Box<Srtc>),
    Spc7110(Box<Spc7110>),
    /// One that this core does not know yet, by name.
    Missing(&'static str),
}

/// The memories of the cartridge, which some chips use too.
pub struct Memories<'a> {
    pub rom: &'a Block,
    pub battery: &'a mut Block,
}

/// The header bytes that tell which chip there is, and the title of the game.
#[derive(Clone, Copy)]
pub struct Label<'a> {
    pub title: &'a [u8],
    /// Byte `$26`: the lower half tells whether there is a chip, the upper half which one.
    pub chips: u8,
    /// Byte `$0F`: which one it is if the upper half is `$F`.
    pub more: u8,
    pub pal: bool,
}

impl Chip {
    /// The chip that a header names. Follows fullsnes by Martin Korth, "SNES Cartridge ROM Header".
    #[must_use]
    pub fn new(label: Label<'_>) -> Self {
        if label.chips & 0x0f < 3 {
            return Self::None;
        }
        let is_titled = |title: &str| label.title.starts_with(title.as_bytes());
        match label.chips >> 4 {
            // The four DSPs share a number.
            0x0 if is_titled("DUNGEON MASTER") => Self::Dsp2(Box::default()),
            0x0 if is_titled("SD") => Self::Missing("DSP-3"),
            0x0 if is_titled("TOP GEAR 3000") || is_titled("PLANETS CHAMP") => {
                Self::Missing("DSP-4")
            }
            0x0 => Self::Dsp1(Box::default()),
            0x1 => Self::SuperFx(Box::default()),
            0x2 => Self::Obc1,
            0x3 => Self::Sa1(Box::new(Sa1::new(label.pal))),
            0x4 => Self::Sdd1(Box::default()),
            0x5 => Self::Srtc(Box::default()),
            0xf if label.more == 0x10 => Self::Cx4(Box::new(Cx4::new(label.pal))),
            // Two games by Seta share these numbers. The other one has a different chip.
            0xf if label.more == 0x01 && !is_titled("2DAN MORITA SHOUGI") => {
                Self::St010(Box::default())
            }
            0xf if label.more == 0x00 => {
                // Of the three games one has a clock too.
                Self::Spc7110(Box::new(Spc7110::new(label.chips & 0xf == 9)))
            }
            0xf => Self::Missing(match label.more {
                0x01 => "ST011",
                0x02 => "ST018",
                _ => "unknown",
            }),
            _ => Self::Missing("unknown"),
        }
    }

    /// Runs the chip until `now`, in clocks since power on.
    pub fn catch_up(&mut self, memories: &mut Memories<'_>, now: u64) {
        match self {
            Self::Sa1(chip) => chip.catch_up(now, memories),
            Self::SuperFx(chip) => chip.catch_up(now, memories),
            Self::Cx4(chip) => chip.catch_up(now, memories),
            Self::Srtc(chip) => chip.time.catch_up(now),
            Self::Spc7110(chip) => chip.catch_up(now),
            Self::Dsp1(_)
            | Self::Dsp2(_)
            | Self::Sdd1(_)
            | Self::Obc1
            | Self::St010(_)
            | Self::None
            | Self::Missing(_) => {}
        }
    }

    /// It goes on beside the main CPU: it has a program of its own, or a clock.
    #[must_use]
    pub const fn runs(&self) -> bool {
        match self {
            Self::Sa1(_) | Self::SuperFx(_) | Self::Cx4(_) | Self::Srtc(_) => true,
            Self::Spc7110(chip) => chip.clock.is_some(),
            Self::Dsp1(_)
            | Self::Dsp2(_)
            | Self::Sdd1(_)
            | Self::Obc1
            | Self::St010(_)
            | Self::None
            | Self::Missing(_) => false,
        }
    }

    /// The date and time that it keeps.
    pub const fn calendar(&mut self) -> Option<&mut Calendar> {
        match self {
            Self::Srtc(chip) => Some(&mut chip.time),
            Self::Spc7110(chip) => match &mut chip.clock {
                Some(clock) => Some(&mut clock.time),
                None => None,
            },
            Self::Sa1(_)
            | Self::Dsp1(_)
            | Self::Dsp2(_)
            | Self::SuperFx(_)
            | Self::Sdd1(_)
            | Self::Cx4(_)
            | Self::Obc1
            | Self::St010(_)
            | Self::None
            | Self::Missing(_) => None,
        }
    }

    pub const fn gsu(&mut self) -> Option<&mut Gsu> {
        match self {
            Self::SuperFx(chip) => Some(chip),
            Self::Sa1(_)
            | Self::Dsp1(_)
            | Self::Dsp2(_)
            | Self::Sdd1(_)
            | Self::Cx4(_)
            | Self::Obc1
            | Self::St010(_)
            | Self::Srtc(_)
            | Self::Spc7110(_)
            | Self::None
            | Self::Missing(_) => None,
        }
    }

    /// The place for its compiled code, if its program is compiled.
    pub fn code(&mut self) -> Option<&mut dyn CodePlace> {
        match self {
            Self::SuperFx(chip) => Some(&mut chip.code),
            Self::Sa1(chip) => Some(&mut chip.code),
            Self::Dsp1(_)
            | Self::Dsp2(_)
            | Self::Sdd1(_)
            | Self::Cx4(_)
            | Self::Obc1
            | Self::St010(_)
            | Self::Srtc(_)
            | Self::Spc7110(_)
            | Self::None
            | Self::Missing(_) => None,
        }
    }

    /// Takes the compiled code of the same chip as it was before a reset.
    pub fn take_code(&mut self, before: &mut Self) {
        match (self, before) {
            (Self::SuperFx(chip), Self::SuperFx(before)) => chip.code = before.code.take(),
            (Self::Sa1(chip), Self::Sa1(before)) => chip.code = before.code.take(),
            _ => {}
        }
    }

    /// Instructions of such a program that the interpreter ran.
    #[must_use]
    pub const fn interpreted(&self) -> u64 {
        match self {
            Self::SuperFx(chip) => chip.interpreted,
            Self::Sa1(chip) => chip.interpreted,
            Self::Dsp1(_)
            | Self::Dsp2(_)
            | Self::Sdd1(_)
            | Self::Cx4(_)
            | Self::Obc1
            | Self::St010(_)
            | Self::Srtc(_)
            | Self::Spc7110(_)
            | Self::None
            | Self::Missing(_) => 0,
        }
    }

    pub const fn sdd1(&mut self) -> Option<&mut Sdd1> {
        match self {
            Self::Sdd1(chip) => Some(chip),
            Self::Sa1(_)
            | Self::Dsp1(_)
            | Self::Dsp2(_)
            | Self::SuperFx(_)
            | Self::Cx4(_)
            | Self::Obc1
            | Self::St010(_)
            | Self::Srtc(_)
            | Self::Spc7110(_)
            | Self::None
            | Self::Missing(_) => None,
        }
    }

    /// It interrupts the main CPU now.
    #[must_use]
    pub const fn interrupts_main(&self) -> bool {
        match self {
            Self::Sa1(chip) => chip.interrupts_main(),
            Self::SuperFx(chip) => chip.interrupts_main(),
            Self::Cx4(chip) => chip.interrupts_main(),
            Self::Dsp1(_)
            | Self::Dsp2(_)
            | Self::Sdd1(_)
            | Self::Obc1
            | Self::St010(_)
            | Self::Srtc(_)
            | Self::Spc7110(_)
            | Self::None
            | Self::Missing(_) => false,
        }
    }

    /// It may do so on its own, at any time.
    #[must_use]
    pub const fn may_interrupt(&self) -> bool {
        match self {
            Self::Sa1(chip) => chip.may_interrupt(),
            Self::SuperFx(chip) => chip.may_interrupt(),
            Self::Cx4(chip) => chip.may_interrupt(),
            Self::Dsp1(_)
            | Self::Dsp2(_)
            | Self::Sdd1(_)
            | Self::Obc1
            | Self::St010(_)
            | Self::Srtc(_)
            | Self::Spc7110(_)
            | Self::None
            | Self::Missing(_) => false,
        }
    }

    /// Whether it does nothing more until the main CPU writes something.
    #[must_use]
    pub const fn rests(&self) -> bool {
        match self {
            Self::Sa1(chip) => chip.rests(),
            Self::SuperFx(_)
            | Self::Cx4(_)
            | Self::Dsp1(_)
            | Self::Dsp2(_)
            | Self::Sdd1(_)
            | Self::Obc1
            | Self::St010(_)
            | Self::Srtc(_)
            | Self::Spc7110(_)
            | Self::None
            | Self::Missing(_) => false,
        }
    }

    /// Where the main CPU goes for an interrupt, if the chip and not the ROM decides that.
    #[must_use]
    pub const fn main_vector(&self, vector: u16) -> Option<u16> {
        match self {
            Self::Sa1(chip) => chip.main_vector(vector),
            Self::SuperFx(chip) => chip.main_vector(vector),
            Self::Cx4(chip) => chip.main_vector(vector),
            Self::Dsp1(_)
            | Self::Dsp2(_)
            | Self::Sdd1(_)
            | Self::Obc1
            | Self::St010(_)
            | Self::Srtc(_)
            | Self::Spc7110(_)
            | Self::None
            | Self::Missing(_) => None,
        }
    }

    /// If the chip has just moved the ROM: whether that is now where it was after power on, in a ROM
    /// of this size.
    pub fn take_moved(&mut self, size: usize) -> Option<bool> {
        match self {
            Self::Sa1(chip) => chip.take_moved().then(|| chip.has_usual_rom(size)),
            Self::Sdd1(chip) => chip.take_moved().then(|| chip.has_usual_rom(size)),
            // Only data move, and what compiled code comes from stays.
            Self::Spc7110(chip) => chip.take_moved().then_some(true),
            Self::Dsp1(_)
            | Self::Dsp2(_)
            | Self::SuperFx(_)
            | Self::Cx4(_)
            | Self::Obc1
            | Self::St010(_)
            | Self::Srtc(_)
            | Self::None
            | Self::Missing(_) => None,
        }
    }

    /// Reads one of the registers of the chip, or an address that it watches.
    pub fn read(&mut self, memories: &mut Memories<'_>, register: u32, open_bus: u8) -> u8 {
        match self {
            Self::Dsp1(chip) if register == 0 => chip.read(),
            Self::Dsp1(chip) => chip.status(),
            Self::Dsp2(chip) if register == 0 => chip.read(),
            Self::Dsp2(_) => Dsp2::status(),
            Self::Sa1(chip) => chip.read(memories, register, open_bus),
            Self::SuperFx(chip) => chip.read(register as usize),
            Self::Sdd1(chip) => chip.read(register, open_bus),
            Self::Cx4(chip) => chip.read(register, open_bus),
            Self::Obc1 => obc1::read(memories.battery.bytes(), register as usize),
            Self::St010(_) => memories.battery.bytes()[register as usize],
            Self::Srtc(chip) if register == 0 => chip.read(),
            Self::Srtc(_) => open_bus,
            Self::Spc7110(chip) => chip.read(memories, register, open_bus),
            Self::None | Self::Missing(_) => open_bus,
        }
    }

    pub fn write(&mut self, memories: &mut Memories<'_>, register: u32, value: u8) {
        match self {
            Self::Sa1(chip) => chip.write(memories, register, value),
            Self::SuperFx(chip) => chip.write(memories, register as usize, value),
            Self::Sdd1(chip) => chip.write(register, value),
            Self::Cx4(chip) => chip.write(register, value),
            Self::St010(chip) => {
                chip.write(memories.battery.bytes_mut(), register as usize, value);
            }
            Self::Obc1 => obc1::write(memories.battery.bytes_mut(), register as usize, value),
            Self::Srtc(chip) if register == 1 => chip.write(value),
            Self::Spc7110(chip) => chip.write(memories, register, value),
            Self::Dsp1(chip) if register == 0 => chip.write(value),
            Self::Dsp2(chip) if register == 0 => chip.write(value),
            Self::Dsp1(_) | Self::Dsp2(_) | Self::Srtc(_) | Self::None | Self::Missing(_) => {}
        }
    }
}

impl Field for Chip {
    fn transfer(&mut self, state: &mut State) {
        match self {
            Self::Dsp1(chip) => chip.transfer(state),
            Self::Dsp2(chip) => chip.transfer(state),
            Self::Sa1(chip) => chip.transfer(state),
            Self::SuperFx(chip) => chip.transfer(state),
            Self::Sdd1(chip) => chip.transfer(state),
            Self::Cx4(chip) => chip.transfer(state),
            Self::Srtc(chip) => chip.transfer(state),
            Self::Spc7110(chip) => chip.transfer(state),
            Self::Obc1 | Self::St010(_) | Self::None | Self::Missing(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(title: &str, chips: u8, more: u8) -> &'static str {
        match Chip::new(Label {
            title: title.as_bytes(),
            chips,
            more,
            pal: false,
        }) {
            Chip::None => "none",
            Chip::Dsp1(_) => "DSP-1",
            Chip::Dsp2(_) => "DSP-2",
            Chip::Sa1(_) => "SA-1",
            Chip::SuperFx(_) => "Super FX",
            Chip::Sdd1(_) => "S-DD1",
            Chip::Cx4(_) => "CX4",
            Chip::Obc1 => "OBC1",
            Chip::St010(_) => "ST010",
            Chip::Srtc(_) => "S-RTC",
            Chip::Spc7110(_) => "SPC7110",
            Chip::Missing(name) => name,
        }
    }

    #[test]
    fn the_header_tells_the_chip() {
        assert_eq!(name("ZELDA", 0x02, 0), "none");
        assert_eq!(name("SUPER MARIO KART", 0x05, 0), "DSP-1");
        assert_eq!(name("TOP GEAR 3000", 0x03, 0), "DSP-4");
        assert_eq!(name("SUPER MARIO RPG", 0x35, 0), "SA-1");
        assert_eq!(name("STAR FOX", 0x13, 0), "Super FX");
        assert_eq!(name("MEGAMAN X2", 0xf3, 0x10), "CX4");
        assert_eq!(name("METAL COMBAT", 0x25, 0), "OBC1");
        assert_eq!(name("EXHAUST HEAT2", 0xf6, 1), "ST010");
        assert_eq!(name("DUNGEON MASTER", 0x05, 0), "DSP-2");
        assert_eq!(name("DAIKAIJYUMONOGATARI2", 0x55, 0), "S-RTC");
        assert_eq!(name("HU TENGAI MAKYO ZERO", 0xf9, 0), "SPC7110");
    }
}
