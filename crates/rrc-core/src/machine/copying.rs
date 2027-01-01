//! Tests loops that copy or fill memory, which compiled code runs in one call. See `recomp::repeat`.

use super::tests::{compare, game};
use crate::player::Player;

/// Again and again: loops with their own registers and widths. After each one comes `INC $30`, and something that
/// shows X and Y.
#[test]
fn neon_loops_that_copy_or_fill_do_the_same() {
    let mut player = Player::new(3);
    for _ in 0..100 {
        // SEI, CLC, XCE, SEP #$20, LDA #$7E, PHA, PLB
        let mut program = vec![0x78, 0x18, 0xfb, 0xe2, 0x20, 0xa9, 0x7e, 0x48, 0xab];
        let start = 0x8000 + program.len();
        for _ in 0..4 {
            add_loop(&mut program, &mut player);
            // STZ $0200,X, LDA $0200,Y, STX $32, STY $34
            program.extend([0xe6, 0x30, 0x9e, 0, 2, 0xb9, 0, 2, 0x86, 0x32, 0x84, 0x34]);
        }
        let [low, high, ..] = start.to_le_bytes();
        program.extend([0x4c, low, high]); // JMP
        let [all, left] = compare(&game(&program), usize::MAX);
        assert!(left < all * 3 / 4);
    }
}

fn add_loop(program: &mut Vec<u8>, player: &mut Player) {
    let (wide_a, wide_index) = (player.below(2) == 0, player.below(4) != 0);
    let narrow = if wide_a { 0 } else { 0x20 } | if wide_index { 0 } else { 0x10 };
    program.extend([0xc2, 0x30, 0xe2, narrow]); // REP, SEP
    let most = if wide_index {
        player.pick(&[0x3000, 0x1_0000])
    } else {
        0x100
    };
    let y = player.below(most);
    add_immediate(program, 0xa9, wide_a, player.below(0x800)); // LDA
    add_immediate(program, 0xa2, wide_index, player.below(most)); // LDX
    add_immediate(program, 0xa0, wide_index, y); // LDY
    if wide_index && player.below(5) == 0 {
        // MVN or MVP to bank $7E, which stays the data bank
        program.extend([
            player.pick(&[0x54, 0x44]),
            0x7e,
            player.pick(&[0, 0x7e, 0x7f]),
        ]);
        return;
    }
    if player.below(2) == 0 {
        // BRA to the next instruction. Without it the first pass does not count to the loop.
        program.extend([0x80, 0]);
    }
    let start = program.len();
    if player.below(3) == 0 {
        add_access(program, player, &[0x9d, 0x99, 0x9f, 0x9e]); // STA, or STZ abs,X
    } else {
        add_access(program, player, &[0xbd, 0xb9, 0xbf, 0xbf]); // LDA abs,X abs,Y long,X
        add_access(program, player, &[0x9d, 0x99, 0x9f, 0x9f]); // STA with the same
    }
    // Mostly as many as the bytes of a pass
    let times = if wide_a == (player.below(8) == 0) {
        1
    } else {
        2
    };
    let moves = player.pick(&[[0xe8, 0xc8], [0xca, 0x88]]); // INX and INY, or DEX and DEY
    program.extend(moves.iter().flat_map(|&op| vec![op; times]));
    let mut branches = [0xd0, 0x10]; // BNE, BPL
    if player.below(2) == 0 {
        add_immediate(program, 0xc0, wide_index, y + player.below(800)); // CPY
        branches = [0xd0, 0x90]; // BNE, BCC
    }
    program.push(player.pick(&branches));
    let [back, ..] = (start.wrapping_sub(program.len() + 1)).to_le_bytes();
    program.push(back);
}

fn add_immediate(program: &mut Vec<u8>, op: u8, wide: bool, value: u32) {
    let [low, high, ..] = value.to_le_bytes();
    program.extend([op, low]);
    if wide {
        program.push(high);
    }
}

/// An instruction with an index. It writes in bank `$7E`, across pages and the end of the bank, and some also read
/// around the ends of the memory in bank 0.
fn add_access(program: &mut Vec<u8>, player: &mut Player, ops: &[u8]) {
    let op = player.pick(ops);
    let mut place = player.pick(&[0x7e_0100, 0x7e_1ff0, 0x7f_1000]);
    if op == 0xbf && player.below(2) == 0 {
        place = player.pick(&[0x1f00, 0x7f00]);
    }
    let [low, high, bank, _] = (place + player.below(0x20)).to_le_bytes();
    program.extend([op, low, high]);
    if op & 0x0f == 0x0f {
        program.push(bank);
    }
}
