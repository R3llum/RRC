//! Short names for what every front end builds all the time. All values here are 32 bits wide.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::dfg::DataFlowGraph;
use cranelift_codegen::ir::{InstBuilder, InstructionData, Opcode, Type, Value, types};
use cranelift_frontend::FunctionBuilder;

pub trait Ops<'a> {
    fn builder(&mut self) -> &mut FunctionBuilder<'a>;

    fn number(&mut self, value: u32) -> Value {
        self.builder().ins().iconst(types::I32, i64::from(value))
    }

    /// The value, if it is one from `number`. What follows from it is then a number too: Cranelift does not
    /// look for that.
    fn known(&mut self, value: Value) -> Option<u32> {
        known(&self.builder().func.dfg, value)
    }

    /// The bits that can be set in a value, as far as the last instructions before it tell.
    fn bits(&mut self, value: Value) -> u32 {
        bits(&self.builder().func.dfg, value, 4)
    }

    fn and(&mut self, value: Value, mask: u32) -> Value {
        if let Some(number) = self.known(value) {
            return self.number(number & mask);
        }
        if self.bits(value) & !mask == 0 {
            return value;
        }
        self.builder().ins().band_imm_u(value, i64::from(mask))
    }

    fn plus(&mut self, value: Value, more: i32) -> Value {
        if more == 0 {
            return value;
        }
        if let Some(number) = self.known(value) {
            return self.number(number.wrapping_add_signed(more));
        }
        if let Some((value, number)) = self.sum_with_number(value) {
            return self.plus(value, number.cast_signed().wrapping_add(more));
        }
        self.builder().ins().iadd_imm_s(value, i64::from(more))
    }

    fn left(&mut self, value: Value, bits: u32) -> Value {
        if bits == 0 {
            return value;
        }
        if let Some(number) = self.known(value) {
            return self.number(number << bits);
        }
        self.builder().ins().ishl_imm_u(value, i64::from(bits))
    }

    fn right(&mut self, value: Value, bits: u32) -> Value {
        if let Some(number) = self.known(value) {
            return self.number(number >> bits);
        }
        self.builder().ins().ushr_imm_u(value, i64::from(bits))
    }

    /// Takes a sum of a value and a number apart.
    fn sum_with_number(&mut self, value: Value) -> Option<(Value, u32)> {
        with_number(&self.builder().func.dfg, value, Opcode::Iadd)
    }

    /// Takes `and` of a value and a number apart.
    fn masked_with_number(&mut self, value: Value) -> Option<(Value, u32)> {
        with_number(&self.builder().func.dfg, value, Opcode::Band)
    }

    /// The same as `plus` and `and`. Without a need for the upper bits of the value, the instruction that made
    /// them 0 can go away.
    fn step(&mut self, value: Value, more: i32, mask: u32) -> Value {
        let longer = self.masked_with_number(value);
        let longer = longer.filter(|&(_, bits)| bits & mask == mask);
        let value = self.plus(longer.map_or(value, |(longer, _)| longer), more);
        self.and(value, mask)
    }

    /// A multiple of a value. The usual ones do not need a multiplication, which takes longer.
    fn times(&mut self, value: Value, count: u32) -> Value {
        if count.is_power_of_two() {
            return self.left(value, count.ilog2());
        }
        if count.is_multiple_of(3) && (count / 3).is_power_of_two() {
            let double = self.left(value, 1);
            let three = self.sum(value, double);
            return self.left(three, (count / 3).ilog2());
        }
        self.builder().ins().imul_imm_u(value, i64::from(count))
    }

    /// The sum of two values.
    fn sum(&mut self, one: Value, other: Value) -> Value {
        if let Some(number) = self.known(one) {
            return self.plus(other, number.cast_signed());
        }
        if let Some(number) = self.known(other) {
            return self.plus(one, number.cast_signed());
        }
        self.builder().ins().iadd(one, other)
    }

    /// 1 when the comparison holds, otherwise 0.
    fn is(&mut self, condition: IntCC, value: Value, other: u32) -> Value {
        self.builder()
            .ins()
            .icmp_imm_u(condition, value, i64::from(other))
    }

    fn widen(&mut self, value: Value, to: Type) -> Value {
        self.builder().ins().uextend(to, value)
    }
}

fn known(graph: &DataFlowGraph, value: Value) -> Option<u32> {
    let from = graph.value_def(value).inst()?;
    if let InstructionData::UnaryImm { imm, .. } = graph.insts[from] {
        return u32::try_from(imm.bits()).ok();
    }
    None
}

/// Takes an instruction apart that has a number behind its value.
fn with_number(graph: &DataFlowGraph, value: Value, opcode: Opcode) -> Option<(Value, u32)> {
    let from = graph.value_def(value).inst()?;
    let is_right = graph.insts[from].opcode() == opcode;
    match *graph.inst_args(from) {
        [one, other] if is_right => Some((one, known(graph, other)?)),
        _ => None,
    }
}

/// Looks at no more than `depth` instructions behind each other.
fn bits(graph: &DataFlowGraph, value: Value, depth: u32) -> u32 {
    const ALL: u32 = u32::MAX;
    if graph.value_type(value) == types::I8 {
        return 0xff;
    }
    let from = graph.value_def(value).inst();
    let Some(from) = from.filter(|_| depth > 0) else {
        return ALL;
    };
    let bits = |value| bits(graph, value, depth - 1);
    let opcode = graph.insts[from].opcode();
    match *graph.inst_args(from) {
        [] => known(graph, value).unwrap_or(ALL),
        [_] if opcode == Opcode::Uload8 => 0xff,
        [_] if opcode == Opcode::Uload16 => 0xffff,
        [one] if opcode == Opcode::Uextend => bits(one),
        [one, other] if opcode == Opcode::Band => bits(one) & bits(other),
        [one, other] if opcode == Opcode::Bor || opcode == Opcode::Bxor => bits(one) | bits(other),
        [one, other] if opcode == Opcode::Ishl => known(graph, other)
            .and_then(|distance| bits(one).checked_shl(distance))
            .unwrap_or(ALL),
        [one, other] if opcode == Opcode::Ushr => known(graph, other)
            .and_then(|distance| bits(one).checked_shr(distance))
            .unwrap_or(ALL),
        _ => ALL,
    }
}
