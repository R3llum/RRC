//! The pieces of code that all regions share: the way in, the way out, and finding a region.

use super::backend::{Backend, Target};
use super::cpu::memory::{flags, small};
use super::key::{COUNT_SHIFT, KEY_SHIFT, Key};
use super::program::Run;
use crate::bus::memory::{Ahead, Frame, Layout};
use crate::cache::table::{EMPTY, Entry, INDEX_BITS, SPREAD};
use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{
    AbiParam, Block, BlockCall, ExtFuncData, ExternalName, FuncRef, Function, InstBuilder,
    JumpTableData, Signature, Type, Value, types,
};
use cranelift_codegen::isa::{CallConv, TargetFrontendConfig};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use std::mem::offset_of;

/// Names of the shared pieces. No key is as large as these.
pub const LEAVE: Target = u64::MAX;
pub const DISPATCH: Target = u64::MAX - 1;

/// Names of the pieces for a place in work RAM, which can hold different code at different times:
/// one version of its code, the check for that version, and what comes after the last check.
#[must_use]
pub const fn version(key: Key, number: u8) -> Target {
    key.0 | (number as u64 + 1) << 56
}

#[must_use]
pub const fn check_of(key: Key, number: u8) -> Target {
    version(key, number) | 1 << 60
}

#[must_use]
pub const fn none_of(key: Key) -> Target {
    key.0 | 1 << 61
}

/// A place in compiled code, for the table: the address of a region, and above it the number of the node
/// where it has to begin. The first node has number 0.
#[must_use]
pub const fn way_in(address: u64, node: u16) -> u64 {
    address | (node as u64) << NODE_SHIFT
}

/// Addresses are shorter than this on both kinds of processor. In the status for a region the number is
/// here too. Branches to a region leave it 0.
const NODE_SHIFT: u32 = 48;

/// Refers to other compiled code, which is always near enough for a direct branch.
pub fn import(b: &mut FunctionBuilder, target: Target) -> FuncRef {
    let signature = b.import_signature(Backend::region_signature());
    let name = b
        .func
        .declare_imported_user_function(Backend::name_of(target));
    b.import_function(ExtFuncData {
        name: ExternalName::User(name),
        signature,
        colocated: true,
        patchable: false,
    })
}

/// Builds a function whose entry block holds its parameters.
fn build(
    config: TargetFrontendConfig,
    signature: Signature,
    fill: impl FnOnce(&mut FunctionBuilder, Block),
) -> Function {
    let mut function = Backend::new_function(signature);
    let mut context = FunctionBuilderContext::new();
    let mut b = FunctionBuilder::new(&mut function, &mut context);
    let entry = b.create_block();
    b.append_block_params_for_function_params(entry);
    b.switch_to_block(entry);
    fill(&mut b, entry);
    b.seal_all_blocks();
    b.finalize(config);
    function
}

/// Where shared code finds things, from the base register.
#[derive(Clone, Copy)]
pub struct Places {
    /// The registers in the order in which regions pass them on.
    pub fields: [(Type, i32); 6],
    /// The address of the table that `dispatch` searches.
    pub table: i32,
    /// What `leave` needs to know when it goes on, if it ever does.
    pub ahead: Option<i32>,
}

/// Where a field of the frame of the main CPU is.
fn in_frame(field: usize) -> i32 {
    let offset = small(offset_of!(Layout, frame) + field) - small(offset_of!(Layout, wram));
    i32::try_from(offset).unwrap_or_default()
}

/// The places for the main CPU.
#[must_use]
pub fn main_places() -> Places {
    Places {
        fields: [
            (types::I32, in_frame(offset_of!(Frame, left))),
            (types::I32, in_frame(offset_of!(Frame, a))),
            (types::I32, in_frame(offset_of!(Frame, x))),
            (types::I32, in_frame(offset_of!(Frame, y))),
            (types::I32, in_frame(offset_of!(Frame, s))),
            (types::I64, in_frame(offset_of!(Frame, status))),
        ],
        table: in_frame(offset_of!(Frame, table)),
        ahead: None,
    }
}

/// The places for the CPU of an SA-1. The frame is at the same place in both kinds of memory.
#[must_use]
pub fn sa1_places() -> Places {
    Places {
        ahead: Some(in_frame(offset_of!(Frame, ahead))),
        ..main_places()
    }
}

/// Puts the registers in the frame and returns to Rust.
fn leave_with(b: &mut FunctionBuilder, places: &Places, values: &[Value]) {
    let base = b.ins().get_pinned_reg(types::I64);
    for (&value, (_, offset)) in values.iter().zip(places.fields) {
        b.ins().store(flags(), value, base, offset);
    }
    b.ins().return_(&[]);
}

/// The way back to Rust. The status says where the interpreter goes on.
#[must_use]
pub fn leave(config: TargetFrontendConfig, places: &Places) -> Function {
    build(config, Backend::region_signature(), |b, entry| {
        let values = b.block_params(entry).to_vec();
        if let Some(ahead) = places.ahead {
            go_ahead(b, places, ahead, &values);
        }
        leave_with(b, places, &values);
    })
}

/// Goes on at a boundary where the time is up, as long as `Ahead` allows it. The next stop is then right
/// after this boundary, so that it comes here again after each node.
fn go_ahead(b: &mut FunctionBuilder, places: &Places, ahead: i32, values: &[Value]) {
    let at = |field| ahead + i32::try_from(field).unwrap_or_default();
    let base = b.ins().get_pinned_reg(types::I64);
    let rest_at = at(offset_of!(Ahead, rest));
    let rest = b.ins().load(types::I32, flags(), base, rest_at);
    let (left, status) = (values[0], values[5]);
    let after = b.ins().iadd(rest, left);
    let rest = b.ins().iadd_imm_s(after, -1);
    let (perhaps, on, out) = (b.create_block(), b.create_block(), b.create_block());
    let has_rest = b.ins().icmp_imm_s(IntCC::SignedGreaterThanOrEqual, rest, 0);
    let is_up = b.ins().icmp_imm_s(IntCC::SignedLessThanOrEqual, left, 0);
    let both = b.ins().band(has_rest, is_up);
    b.ins().brif(both, perhaps, &[], out, &[]);

    b.switch_to_block(perhaps);
    let mut differs = b.ins().ushr_imm_u(status, i64::from(COUNT_SHIFT));
    for index in 0..2 {
        let place = at(offset_of!(Ahead, places) + 4 * index);
        let place = b.ins().uload32(flags(), base, place);
        let place = b.ins().iadd(base, place);
        let there = b.ins().uload8(types::I64, flags(), place, 0);
        let value = at(offset_of!(Ahead, values) + index);
        let value = b.ins().uload8(types::I64, flags(), base, value);
        let change = b.ins().bxor(there, value);
        differs = b.ins().bor(differs, change);
    }
    b.ins().brif(differs, out, &[], on, &[]);

    b.switch_to_block(on);
    b.ins().store(flags(), rest, base, rest_at);
    let mut on = values.to_vec();
    on[0] = b.ins().iconst(types::I32, 1);
    search(b, places, &mut on);
    b.switch_to_block(out);
}

/// Stands in for a region that is not compiled: leaves at its place.
#[must_use]
pub fn missing(config: TargetFrontendConfig, places: &Places, key: Key) -> Function {
    build(config, Backend::region_signature(), |b, entry| {
        let mut values = b.block_params(entry).to_vec();
        let place = key.status(0).cast_signed();
        values[5] = b.ins().bor_imm_u(values[5], place);
        leave_with(b, places, &values);
    })
}

/// Goes to a node inside a region.
#[must_use]
pub fn door(config: TargetFrontendConfig, region: Target, node: u16) -> Function {
    build(config, Backend::region_signature(), |b, entry| {
        let mut values = b.block_params(entry).to_vec();
        let node = i64::from(node) << NODE_SHIFT;
        values[5] = b.ins().bor_imm_u(values[5], node);
        let region = import(b, region);
        b.ins().return_call(region, &values);
    })
}

/// The start of a region: goes to the first of `nodes`, or to the one that the status says.
pub fn choose(b: &mut FunctionBuilder, status: Value, nodes: &[Block]) {
    let node = b.ins().ushr_imm_u(status, i64::from(NODE_SHIFT));
    let inside = b.create_block();
    b.set_cold_block(inside);
    b.ins().brif(node, inside, &[], nodes[0], &[]);
    b.switch_to_block(inside);
    let node = b.ins().ireduce(types::I32, node);
    let mut call = |&node: &Block| BlockCall::new(node, [], &mut b.func.dfg.value_lists);
    let default = call(&nodes[0]);
    let calls: Vec<BlockCall> = nodes.iter().map(call).collect();
    let table = b.create_jump_table(JumpTableData::new(default, &calls));
    b.ins().br_table(node, table);
}

/// Splits what `way_in` made: gives the address, and the status for the region. Only the flags stay in it.
fn go_in(b: &mut FunctionBuilder, code: Value, status: Value) -> (Value, Value) {
    let address = b.ins().band_imm_u(code, (1 << NODE_SHIFT) - 1);
    let node = b.ins().bxor(code, address);
    let status = b.ins().band_imm_u(status, (1 << KEY_SHIFT) - 1);
    (address, b.ins().bor(status, node))
}

/// Goes on at `code` if these bytes are in work RAM, otherwise at `other`.
#[must_use]
pub fn guard(config: TargetFrontendConfig, runs: &[Run], code: Target, other: Target) -> Function {
    build(config, Backend::region_signature(), |b, entry| {
        let values = b.block_params(entry).to_vec();
        let base = b.ins().get_pinned_reg(types::I64);
        let differs = b.create_block();
        b.set_cold_block(differs);
        for run in runs {
            let mut offset = run.start.cast_signed();
            let mut rest = run.bytes.as_slice();
            while !rest.is_empty() {
                // The largest power of two that is left, but at most 8 bytes at a time.
                let size = 1 << rest.len().min(8).ilog2();
                let (now, later) = rest.split_at(size);
                rest = later;
                check(b, (base, offset), now, differs);
                offset += i32::try_from(size).unwrap_or_default();
            }
        }
        let next = import(b, code);
        b.ins().return_call(next, &values);
        b.switch_to_block(differs);
        let next = import(b, other);
        b.ins().return_call(next, &values);
    })
}

/// Goes to `differs` unless `bytes`, at most 8, are at this place.
fn check(b: &mut FunctionBuilder, place: (Value, i32), bytes: &[u8], differs: Block) {
    let mut whole = [0; 8];
    whole[..bytes.len()].copy_from_slice(bytes);
    let expected = i64::from_le_bytes(whole);
    let (base, offset) = place;
    let there = match bytes.len() {
        8 => b.ins().load(types::I64, flags(), base, offset),
        4 => b.ins().uload32(flags(), base, offset),
        2 => b.ins().uload16(types::I64, flags(), base, offset),
        _ => b.ins().uload8(types::I64, flags(), base, offset),
    };
    let same = b.create_block();
    let other = b.ins().icmp_imm_s(IntCC::NotEqual, there, expected);
    b.ins().brif(other, differs, &[], same, &[]);
    b.switch_to_block(same);
}

/// Finds the region for the key in the status and goes there, or leaves.
#[must_use]
pub fn dispatch(config: TargetFrontendConfig, places: &Places) -> Function {
    build(config, Backend::region_signature(), |b, entry| {
        let mut values = b.block_params(entry).to_vec();
        search(b, places, &mut values);
    })
}

/// What `dispatch` does. `values` are the registers.
fn search(b: &mut FunctionBuilder, places: &Places, values: &mut [Value]) {
    let base = b.ins().get_pinned_reg(types::I64);
    let table = b.ins().load(types::I64, flags(), base, places.table);
    let key = b.ins().ushr_imm_u(values[5], i64::from(KEY_SHIFT));
    let hash = b.ins().imul_imm_u(key, SPREAD.cast_signed());
    let index = b.ins().ushr_imm_u(hash, i64::from(64 - INDEX_BITS));
    const { assert!(size_of::<Entry>().is_power_of_two()) };
    let offset = b
        .ins()
        .ishl_imm_u(index, i64::from(size_of::<Entry>().trailing_zeros()));
    let first = b.ins().iadd(table, offset);

    let (look, other, found, gone) = (
        b.create_block(),
        b.create_block(),
        b.create_block(),
        b.create_block(),
    );
    b.append_block_param(look, types::I64);
    b.ins().jump(look, &[first.into()]);
    b.switch_to_block(look);
    let slot = b.block_params(look)[0];
    let there = field(b, slot, offset_of!(Entry, key));
    let same = b.ins().icmp(IntCC::Equal, there, key);
    b.ins().brif(same, found, &[], other, &[]);

    b.switch_to_block(found);
    let code = field(b, slot, offset_of!(Entry, code));
    let signature = b.import_signature(Backend::region_signature());
    let (address, status) = go_in(b, code, values[5]);
    let whole = std::mem::replace(&mut values[5], status);
    b.ins().return_call_indirect(signature, address, values);
    values[5] = whole;

    b.switch_to_block(other);
    let empty = b.ins().icmp_imm_s(IntCC::Equal, there, EMPTY.cast_signed());
    let next = b.ins().iadd_imm_u(slot, small(size_of::<Entry>()));
    b.ins().brif(empty, gone, &[], look, &[next.into()]);

    b.switch_to_block(gone);
    leave_with(b, places, values);
}

fn field(b: &mut FunctionBuilder, slot: Value, offset: usize) -> Value {
    let offset = i32::try_from(offset).unwrap_or_default();
    b.ins().load(types::I64, flags(), slot, offset)
}

/// Called from Rust with the base register and the code to run: an address, or with `has_doors` what
/// `way_in` gives. The registers are in the frame, in
/// these places from the base register.
#[must_use]
pub fn enter(config: TargetFrontendConfig, fields: [(Type, i32); 6], has_doors: bool) -> Function {
    let mut signature = Signature::new(CallConv::SystemV);
    signature.params = vec![AbiParam::new(types::I64); 2];
    build(config, signature, |b, entry| {
        let params = b.block_params(entry).to_vec();
        let before = b.ins().get_pinned_reg(types::I64);
        b.ins().set_pinned_reg(params[0]);
        let mut values =
            fields.map(|(size, offset)| b.ins().load(size, flags(), params[0], offset));
        let region = b.import_signature(Backend::region_signature());
        let mut address = params[1];
        if has_doors {
            (address, values[5]) = go_in(b, address, values[5]);
        }
        b.ins().call_indirect(region, address, &values);
        b.ins().set_pinned_reg(before);
        b.ins().return_(&[]);
    })
}
