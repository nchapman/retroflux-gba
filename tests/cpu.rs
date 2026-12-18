//! Instruction behavior on hand-assembled sequences: each test builds a
//! cartridge whose entry branches to code at 0x080000C0, steps the machine and
//! checks registers, flags or memory.

use native_retroflux_gba::arm::{self, FLAG_C, FLAG_N, FLAG_V, FLAG_Z, MODE_UNDEFINED, PSR_I};
use native_retroflux_gba::gba::Gba;

const ENTRY: u32 = 0x0800_00C0;

/// Cartridge (power-of-two sized, as real ones are) with `code` (ARM words
/// or Thumb halfwords) at the entry offset.
fn rom(code: &[u8]) -> Gba {
    let mut image = vec![0u8; (0xC0 + code.len()).next_power_of_two()];
    image[..4].copy_from_slice(&0xEA00_002E_u32.to_le_bytes());
    image[0xC0..0xC0 + code.len()].copy_from_slice(code);
    Gba::new(image)
}

fn words(code: &[u32]) -> Vec<u8> {
    code.iter().flat_map(|w| w.to_le_bytes()).collect()
}

fn halfwords(code: &[u16]) -> Vec<u8> {
    code.iter().flat_map(|h| h.to_le_bytes()).collect()
}

/// Enter Thumb code placed right after the ARM `prefix` (a whole number of
/// words): `add r0, pc, #imm; bx r0` leads into `code`.
fn thumb_rom(prefix: &[u32], code: &[u16]) -> Gba {
    let entry = ENTRY + 4 * (prefix.len() + 2) as u32;
    let lead = ENTRY + 4 * prefix.len() as u32;
    let add_pc = lead + 8;
    let add = 0xE28F_0000 | (entry - add_pc) | 1;
    let mut bytes = words(prefix);
    bytes.extend(words(&[add, 0xE12F_FF10]));
    bytes.extend(halfwords(code));
    rom(&bytes)
}

fn step(gba: &mut Gba, count: usize) {
    for _ in 0..count {
        arm::step(&mut gba.cpu, &mut gba.sys);
    }
}

fn flags(gba: &Gba) -> u32 {
    gba.cpu.cpsr & (FLAG_N | FLAG_Z | FLAG_C | FLAG_V)
}

#[test]
fn arm_compare_sets_carry_and_overflow() {
    // mov r0, #0x80000000; cmp r0, #1 (overflow, no borrow); cmp r0, r0;
    // cmp r0, #0 (negative, no overflow)
    let mut gba = rom(&words(&[
        0xE3A0_0102,
        0xE350_0001,
        0xE150_0000,
        0xE350_0000,
    ]));
    step(&mut gba, 3);
    assert_eq!(flags(&gba), FLAG_C | FLAG_V);
    step(&mut gba, 1);
    assert_eq!(flags(&gba), FLAG_Z | FLAG_C);
    step(&mut gba, 1);
    assert_eq!(flags(&gba), FLAG_N | FLAG_C);
}

#[test]
fn arm_test_instructions_take_the_shifter_carry() {
    // mov r0, #0x80000000; tst r0, r0 lsl 1 (zero, carry set);
    // teq r0, #0 (negative, carry unchanged)
    let mut gba = rom(&words(&[0xE3A0_0102, 0xE110_0080, 0xE330_0000]));
    step(&mut gba, 3);
    assert_eq!(flags(&gba), FLAG_Z | FLAG_C);
    step(&mut gba, 1);
    assert_eq!(flags(&gba), FLAG_N | FLAG_C);
}

#[test]
fn thumb_push_pop_and_stack_adjustments() {
    // mov sp, #0x03000000 (ARM); movs r0, #0x11; movs r1, #0x22; push {r0, r1};
    // pop {r2, r3}; add sp, #16; sub sp, #8
    let mut gba = thumb_rom(
        &[0xE3A0_D403],
        &[0x2011, 0x2122, 0xB403, 0xBC0C, 0xB004, 0xB082],
    );
    step(&mut gba, 10);
    let r = &gba.cpu.r;
    assert_eq!((r[2], r[3]), (0x11, 0x22));
    assert_eq!(r[13], 0x0300_0008);
}

#[test]
fn thumb_lsr_by_zero_is_a_32_bit_shift() {
    // movs r0, #1; lsls r0, r0, #31; lsrs r1, r0, #0
    let mut gba = thumb_rom(&[], &[0x2001, 0x07C0, 0x0801]);
    step(&mut gba, 6);
    assert_eq!(gba.cpu.r[1], 0);
    assert_eq!(flags(&gba), FLAG_Z | FLAG_C);
}

#[test]
fn thumb_extends_and_reverses() {
    // movs r0, #0xF0; lsls r0, r0, #8; adds r0, #0x0F; sxth r1, r0; uxth r2, r0;
    // sxtb r3, r0; uxtb r4, r0; rev r5, r0; rev16 r6, r0; revsh r7, r0
    let mut gba = thumb_rom(
        &[],
        &[
            0x20F0, 0x0200, 0x300F, 0xB201, 0xB282, 0xB243, 0xB2C4, 0xBA05, 0xBA46, 0xBAC7,
        ],
    );
    step(&mut gba, 13);
    let r = &gba.cpu.r;
    assert_eq!(r[0], 0xF00F);
    assert_eq!((r[1], r[2], r[3], r[4]), (0xFFFF_F00F, 0xF00F, 0x0F, 0x0F));
    assert_eq!((r[5], r[6], r[7]), (0x0FF0_0000, 0x0FF0, 0x0FF0));
}

#[test]
fn jumping_to_an_unmapped_region_does_not_crash() {
    // mov pc, #0x10000000
    let mut gba = rom(&words(&[0xE3A0_F410]));
    step(&mut gba, 6);
    assert_eq!(gba.cpu.r[15], 0x1000_0014);
    assert_eq!(gba.cpu.active_region, 0xFF);
}

#[test]
fn thumb_branch_offsets_reach_their_targets() {
    // b over two nops to `movs r0, #1`; then spin.
    let mut gba = thumb_rom(&[], &[0xE001, 0x46C0, 0x46C0, 0x2001, 0xE7FE]);
    step(&mut gba, 5);
    assert_eq!(gba.cpu.r[0], 1);
}

#[test]
fn arm_register_shifts_multiplies_and_byte_swap() {
    // mov r0, #0x80000000; mov r1, #1; mov r2, #2; movs r3, r0, lsr r1;
    // mul r4, r1, r2; mla r5, r1, r2, r0; mov r6, #0x03000000; str r0, [r6];
    // swpb r7, r1, [r6]; ldr r8, [r6]
    let mut gba = rom(&words(&[
        0xE3A0_0102,
        0xE3A0_1001,
        0xE3A0_2002,
        0xE1B0_3130,
        0xE004_0291,
        0xE025_0291,
        0xE3A0_6403,
        0xE586_0000,
        0xE146_7091,
        0xE596_8000,
    ]));
    step(&mut gba, 11);
    let r = &gba.cpu.r;
    assert_eq!(r[3], 0x4000_0000);
    assert_eq!((r[4], r[5]), (2, 0x8000_0002));
    assert_eq!((r[7], r[8]), (0, 0x8000_0001));
}

#[test]
fn arm_undefined_instruction_traps_at_the_vector() {
    // mov r0, #1; 0xE1100090 (an undefined test-space encoding); mov r0, #2
    let mut gba = rom(&words(&[0xE3A0_0001, 0xE110_0090, 0xE3A0_0002]));
    step(&mut gba, 2);
    let caller = gba.cpu.cpsr;
    step(&mut gba, 1);
    let cpu = &gba.cpu;
    assert_eq!(cpu.mode(), MODE_UNDEFINED);
    assert_eq!(cpu.r[14], ENTRY + 8);
    assert_eq!(cpu.r[15], 0x08);
    assert_ne!(cpu.cpsr & PSR_I, 0);
    assert_eq!(cpu.spsr, caller);
    step(&mut gba, 1);
    assert_eq!(gba.cpu.r[0], 1);
}

#[test]
fn thumb_long_branch_links_and_lands() {
    // bl over two nops to `movs r0, #1`; lr points after the call.
    let mut gba = thumb_rom(&[], &[0xF000, 0xF801, 0x46C0, 0x46C0, 0x2001, 0xE7FE]);
    step(&mut gba, 7);
    assert_eq!(gba.cpu.r[0], 1);
    assert_eq!(gba.cpu.r[14], ENTRY + 13);
}
