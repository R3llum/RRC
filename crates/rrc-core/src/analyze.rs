//! Finds code that a game may reach, before it does. Section 6 of DESIGN.md.
//!
//! Every compiled region gives leads to others. A wrong one costs only the time to compile it,
//! because nobody ever looks for its key.

use crate::decode::{Jump, Op};
use crate::recomp::graph::{End, LONGEST_BLOCK, Node, Region, Step, end_of, fetch, is_special};
use crate::recomp::key::Key;
use crate::recomp::program::Program;
use crate::recomp::track::Track;

/// The places in the ROM where the game goes on after it has left this region, as far as they can be
/// known.
#[must_use]
pub fn leads(program: &Program, region: &Region) -> Vec<Key> {
    let mut leads: Vec<Key> = Vec::new();
    for node in &region.nodes {
        leads.extend(node.end.followers().into_iter().flatten());
        match node.end {
            End::Next(_) | End::Branch { .. } | End::Repeat { .. } => {}
            End::Call(target) => {
                leads.push(target);
                leads.extend(after_call(node));
            }
            End::Dynamic => leads.extend(after_call(node)),
            End::Leave(at) => leads.extend(after_leaving(program, node, at)),
        }
    }
    leads.sort_unstable_by_key(|key| key.0);
    leads.dedup();
    leads.retain(|key| !region.index.contains_key(key) && !program.is_in_ram(*key));
    leads
}

/// Where a called routine returns to, if it leaves the mode as it was. Most do.
fn after_call(node: &Node) -> Option<Key> {
    let last = node.steps.last()?;
    let is_call = matches!(last.instr.op, Op::Jump(Jump::Jsr | Jump::Jsl));
    is_call.then(|| last.key.at(last.next_pc(), last.key.mode()))
}

/// The first boundary after the instructions that the interpreter runs.
fn after_leaving(program: &Program, node: &Node, mut at: Key) -> Vec<Key> {
    let mut track = Track::default();
    for step in &node.steps {
        track.run(step);
    }
    for _ in node.steps.len()..LONGEST_BLOCK as usize {
        let Some(instr) = fetch(program, at) else {
            break;
        };
        let step = Step { key: at, instr };
        let after = track.run(&step);
        if instr.is_boundary() {
            let end = end_of(&step, after);
            return end.followers().into_iter().flatten().collect();
        }
        at = at.at(step.next_pc(), after.unwrap_or_else(|| at.mode()));
        if is_special(program.view, step.key.mode(), &instr) {
            break;
        }
    }
    vec![at]
}
