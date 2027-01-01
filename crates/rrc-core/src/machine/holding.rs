//! Gives a frame more time when its work does not fit. Section 2.4 of DESIGN.md, and `bus::hold`.
//!
//! What begins and ends a hold follows from the program and the registers alone. So it is the same whether the code is
//! compiled or not.

use super::Machine;
use crate::recomp::key::Key;
use crate::recomp::program::{Program, Ram};
use crate::recomp::view::View;
use crate::recomp::wait::Wait;

impl Machine {
    /// At a boundary after which a hold may begin: it does if the program works.
    #[cold]
    pub(super) fn begin_hold(&mut self) {
        let works = !Wait::is_around(&self.program(), self.key());
        self.bus.begin_hold(works);
    }

    /// Runs what is due while the CPU stands still. It needs no more time then.
    #[inline]
    pub(super) fn sync_waiting(&mut self) {
        if self.bus.sync() {
            self.bus.begin_hold(false);
        }
    }

    /// Ends the hold if the instruction at `from` has just gone back for another pass of a loop that only waits. Where
    /// compiled code does, it says so.
    pub(super) fn end_hold_after(&mut self, from: u16) {
        if self.cpu.pc <= from
            && Wait::find(&self.program(), self.key()).is_some_and(|wait| wait.last == from)
        {
            self.bus.end_hold();
        }
    }

    fn key(&self) -> Key {
        Key::of(&self.cpu, self.bus.fast_rom())
    }

    fn program(&self) -> Program<'_> {
        Program {
            view: View::Main(&self.bus.cart),
            ram: Ram::Whole(self.bus.space.wram()),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::machine::Machine;
    use crate::machine::tests::game;
    use crate::options::Options;

    /// Works after the begin of each vertical blank for about 7 lines times `work`, and counts in $30.
    fn working(work: u8) -> Vec<u8> {
        game(&[
            0x78, 0x18, 0xfb, 0xe2, 0x30, 0x64, 0x30, // SEI, CLC, XCE, SEP #$30, STZ $30
            0xad, 0x12, 0x42, 0x30, 0xfb, // LDA $4212, BMI to it
            0xad, 0x12, 0x42, 0x10, 0xfb, // LDA $4212, BPL to it
            0xe6, 0x30, // INC $30
            0xa0, work, 0xa2, 0x00, // LDY #work, LDX #0
            0xca, 0xd0, 0xfd, // DEX, BNE to it
            0x88, 0xd0, 0xf8, // DEY, BNE to the LDX
            0x80, 0xe8, // BRA to the first LDA
        ])
    }

    /// How often the work is done in 40 frames. The interpreter and compiled code must agree.
    fn count(work: u8, is_on: bool) -> u8 {
        let rom = working(work);
        let mut machines = [Machine::new(&rom).unwrap(), Machine::new(&rom).unwrap()];
        machines[1].start_recompiler().unwrap();
        for machine in &mut machines {
            machine.set_options(Options {
                reduce_slowdown: is_on,
                ..Options::default()
            });
        }
        for frame in 0..40 {
            let states = machines.each_mut().map(|machine| {
                machine.run_frame([0; 2]);
                let mut state = vec![0; machine.state_size()];
                machine.save_state(&mut state);
                state
            });
            assert!(states[0] == states[1], "frame {frame}, {work}, {is_on}");
            machines[1].compile_misses().unwrap();
        }
        assert!(machines[1].interpreted < machines[0].interpreted / 4);
        machines[1].bus.space.wram()[0x30]
    }

    #[test]
    fn neon_work_of_up_to_one_and_a_half_frames_fits() {
        let counts = [20, 48, 60].map(|work| [false, true].map(|is_on| count(work, is_on)));
        for (counts, expected) in counts.into_iter().zip([[40, 40], [20, 40], [20, 20]]) {
            for (count, expected) in counts.into_iter().zip(expected) {
                assert!(count.abs_diff(expected) <= 1, "{counts:?}");
            }
        }
    }

    #[test]
    fn a_reset_keeps_the_option() {
        let rom = working(48);
        let mut machine = Machine::new(&rom).unwrap();
        machine.set_options(Options {
            reduce_slowdown: true,
            ..Options::default()
        });
        machine.restart(&rom).unwrap();
        for _ in 0..40 {
            machine.run_frame([0; 2]);
        }
        assert!(machine.bus.space.wram()[0x30] >= 38);
    }
}
