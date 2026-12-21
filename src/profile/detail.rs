//! Optional ARM data-processing detail. The three distributions partition
//! the same ALU entries, not all Data instructions (which include e.g. MUL).
use super::record;
use crate::arm::a32;

const OPERANDS: [&str; 5] = [
    "dist.cpu.arm.operand.literal",
    "dist.cpu.arm.operand.rotated",
    "dist.cpu.arm.operand.plain",
    "dist.cpu.arm.operand.fixed_shift",
    "dist.cpu.arm.operand.register_shift",
];
const FLAGS: [&str; 2] = ["dist.cpu.arm.flags.keep", "dist.cpu.arm.flags.set"];

#[derive(Default)]
pub(super) struct Counts {
    alu: [u64; a32::ALU.len()],
    operands: [u64; OPERANDS.len()],
    flags: [u64; FLAGS.len()],
}

impl Counts {
    pub(super) fn series(self) -> impl Iterator<Item = (&'static str, u64)> {
        a32::ALU
            .into_iter()
            .zip(self.alu)
            .chain(OPERANDS.into_iter().zip(self.operands))
            .chain(FLAGS.into_iter().zip(self.flags))
    }
}

pub(crate) fn alu(index: usize) {
    record(|counts| counts.detail.alu[index] += 1);
}

pub(crate) fn operand(opcode: u32, flags: bool) {
    // Classify the encoding, not the dynamic result. LSR #0 means #32,
    // and a register-specified zero still charges an internal cycle.
    let index = if opcode & 0x0200_0000 != 0 {
        usize::from(opcode & 0xf00 != 0)
    } else if opcode & 0x10 != 0 {
        4
    } else if opcode & 0xfe0 != 0 {
        3
    } else {
        2
    };
    record(|counts| {
        counts.detail.operands[index] += 1;
        counts.detail.flags[usize::from(flags)] += 1;
    });
}
