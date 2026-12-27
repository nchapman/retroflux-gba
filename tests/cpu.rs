//! Instruction behavior on hand-assembled sequences: each test builds a
//! cartridge whose entry branches to code at 0x080000C0, steps the machine and
//! checks registers, flags or memory.

use native_retroflux_gba::arm::{
    self, FLAG_C, FLAG_N, FLAG_V, FLAG_Z, MODE_SYSTEM, MODE_UNDEFINED, PSR_I,
};
use native_retroflux_gba::gba::{Gba, io};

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

#[test]
fn arm_mul_stops_early_for_sign_extended_multipliers() {
    let elapsed = |rs| {
        let mut gba = rom(&words(&[0xE002_0190, 0xE022_3190])); // mul, mla
        step(&mut gba, 1);
        gba.cpu.r[1] = rs;
        let start = gba.cpu.cycles;
        step(&mut gba, 1);
        let mul = gba.cpu.cycles - start;
        step(&mut gba, 1);
        (mul, gba.cpu.cycles - start - mul)
    };
    let (mul, mla) = elapsed(1);
    assert_eq!(elapsed(u32::MAX), (mul, mla));
    assert_eq!(mla, mul + 1);
    assert_eq!(elapsed(0x0100_0000), (mul + 3, mla + 3));
}

#[test]
fn long_multiply_accumulation_costs_one_more_internal_cycle() {
    for signed in [0, 1 << 22] {
        // [U/S]MULL r2,r3,r0,r1; [U/S]MLAL r2,r3,r0,r1
        let mut gba = rom(&words(&[0xe083_2190 | signed, 0xe0a3_2190 | signed]));
        gba.cpu.r[0] = 7;
        gba.cpu.r[1] = 0xffff_fc9a;
        step(&mut gba, 1);
        let start = gba.cpu.cycles;
        step(&mut gba, 1);
        let product = gba.cpu.cycles;
        step(&mut gba, 1);
        assert_eq!(gba.cpu.cycles - product, product - start + 1);
    }
}

#[test]
fn long_multiply_times_the_input_even_when_rs_is_a_destination() {
    let elapsed = |opcode| {
        let mut gba = rom(&words(&[opcode]));
        step(&mut gba, 1);
        gba.cpu.r[0] = 1;
        gba.cpu.r[1] = 0x1_0000;
        let start = gba.cpu.cycles;
        step(&mut gba, 1);
        gba.cpu.cycles - start
    };
    // SMULL r2,r1,r0,r1 clears r1, but still uses a three-byte multiplier.
    assert_eq!(elapsed(0xe0c1_2190), elapsed(0xe0c3_2190));
}

fn flags(gba: &Gba) -> u32 {
    gba.cpu.cpsr & (FLAG_N | FLAG_Z | FLAG_C | FLAG_V)
}

#[test]
fn arm_compare_negative_sets_addition_flags_without_writing_a_result() {
    for (value, expected) in [
        (-129, FLAG_N),
        (-128, FLAG_Z | FLAG_C),
        (-127, FLAG_C),
        (i32::MAX, FLAG_N | FLAG_V),
    ] {
        let mut gba = rom(&words(&[0xE370_0080])); // cmn r0, #128
        gba.cpu.r[0] = value as u32;
        step(&mut gba, 2);
        assert_eq!(flags(&gba), expected, "operand {value}");
        assert_eq!(gba.cpu.r[0], value as u32);
    }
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
fn thumb_vram_fetch_advances_one_halfword_at_a_time() {
    let mut gba = rom(&words(&[0xe12f_ff10])); // bx r0
    gba.cpu.r[0] = 0x0600_e001;
    gba.sys.mem.vram[0xe000..0xe008].copy_from_slice(&halfwords(&[0x2101, 0x3102, 0x3104, 0x3108]));
    step(&mut gba, 6);
    assert_eq!(gba.cpu.r[1], 15);
}

#[test]
fn arm_vram_fetch_uses_the_object_bank_and_its_mirror() {
    for address in [0x0601_0000, 0x0601_8000] {
        let mut gba = rom(&words(&[0xe12f_ff10]));
        gba.cpu.r[0] = address;
        gba.sys.mem.vram[0x10000..0x10004].copy_from_slice(&0xe3a0_102au32.to_le_bytes());
        step(&mut gba, 3);
        assert_eq!(gba.cpu.r[1], 42);
    }
}

#[test]
fn thumb_game_pak_prefetch_drives_both_open_bus_halfwords() {
    // ldrh r0, [r1, #2]; ldr r2, [r1]; movs r3, #42; movs r4, #17
    let mut gba = thumb_rom(&[], &[0x8848, 0x680A, 0x232A, 0x2411]);
    gba.cpu.r[1] = 0x1000_0000;
    step(&mut gba, 4);
    assert_eq!(gba.cpu.r[0], 0x232A);
    step(&mut gba, 1);
    assert_eq!(gba.cpu.r[2], 0x2411_2411);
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
fn thumb_push_and_pop_cover_every_listed_register() {
    // mov sp, #0x03000000 (ARM); movs r0-r7 = 0x10..0x80; push {r0-r3, lr};
    // push {r4-r7, lr}; push {r5-r7}; movs r0-r7 = 0; pop {r5-r7}; pop {r4-r7};
    // add sp, #4; pop {r0-r3}; add sp, #4
    let set: Vec<u16> = (0..8)
        .map(|i| 0x2000 | (i as u16) << 8 | (0x10 * (i as u16 + 1)))
        .collect();
    let clear: Vec<u16> = (0..8).map(|i| 0x2000 | (i as u16) << 8).collect();
    let mut code = set;
    code.extend_from_slice(&[0xB50F, 0xB5F0, 0xB4E0]);
    code.extend_from_slice(&clear);
    code.extend_from_slice(&[0xBCE0, 0xBCF0, 0xB001, 0xBC0F, 0xB001]);
    let mut gba = thumb_rom(&[0xE3A0_D403], &code);
    step(&mut gba, 4 + code.len());
    let r = &gba.cpu.r;
    for (i, &value) in r[..8].iter().enumerate() {
        assert_eq!(value, 0x10 * (i as u32 + 1), "r{i}");
    }
    assert_eq!(r[13], 0x0300_0000);
}

#[test]
fn thumb_three_bit_add_and_subtract_use_the_right_operands() {
    // movs r0, #0x30; movs r2, #5; adds r1, r0, #7; subs r3, r1, r2;
    // subs r4, r2, #6 (borrow)
    let mut gba = thumb_rom(&[], &[0x2030, 0x2205, 0x1DC1, 0x1A8B, 0x1F94]);
    step(&mut gba, 8);
    let r = &gba.cpu.r;
    assert_eq!((r[1], r[3], r[4]), (0x37, 0x32, 0xFFFF_FFFF));
    assert_eq!(flags(&gba), FLAG_N);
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

#[test]
fn thumb_conditional_branch_tests_flags() {
    // movs r0, #1; cmp r0, #1; bne over `movs r1, #0xAA`; movs r2, #0x55
    let mut gba = thumb_rom(&[], &[0x2001, 0x2801, 0xD100, 0x21AA, 0x2255, 0xE7FE]);
    step(&mut gba, 8);
    assert_eq!((gba.cpu.r[1], gba.cpu.r[2]), (0xAA, 0x55));
    // cmp r0, #2 leaves Z clear: the same branch is taken.
    let mut gba = thumb_rom(&[], &[0x2001, 0x2802, 0xD100, 0x21AA, 0x2255, 0xE7FE]);
    step(&mut gba, 8);
    assert_eq!((gba.cpu.r[1], gba.cpu.r[2]), (0, 0x55));
}

#[test]
fn thumb_register_offset_halfword_and_sign_extended_accesses() {
    // ldr r0, [pc, #8]; ldr r2, [pc, #12]; b over the literals 0x02000000 and 4;
    // ldr r1, [pc, #12]; nop; strh r1, [r0, r2]; ldrh r3, [r0, r2];
    // ldrsb r4, [r0, r2]; ldrsh r5, [r0, r2]; spin. Literal 0x805A at the end.
    let mut gba = thumb_rom(
        &[],
        &[
            0x4802, 0x4A03, 0xE006, 0x46C0, 0x0000, 0x0000, 0x0000, 0x0200, 0x0004, 0x0000, 0x4903,
            0x46C0, 0x5281, 0x5A83, 0x5684, 0x5E85, 0xE7FE, 0x46C0, 0x805A, 0x0000,
        ],
    );
    step(&mut gba, 12);
    let r = &gba.cpu.r;
    assert_eq!(gba.sys.mem.ewram[4..6], [0x5A, 0x80]);
    assert_eq!((r[1], r[3]), (0x805A, 0x805A));
    assert_eq!((r[4], r[5]), (0x5A, 0xFFFF_805A));
}

#[test]
fn thumb_undefined_opcodes_trap() {
    // 0xE800 is in the undefined range above the unconditional branches.
    let mut gba = thumb_rom(&[], &[0xE800]);
    step(&mut gba, 4);
    let cpu = &gba.cpu;
    assert_eq!(cpu.mode(), MODE_UNDEFINED);
    assert_eq!(cpu.r[14], ENTRY + 10);
    assert_eq!(cpu.r[15], 0x08);
    assert_ne!(cpu.cpsr & PSR_I, 0);
}

#[test]
fn byte_and_halfword_stores_both_reach_interrupt_control() {
    // mov r1, #0x04000000; mov r0, #1; mov r2, #0x208; strb r0, [r1, r2];
    // strh r0, [r1, r2]
    let mut gba = rom(&words(&[
        0xE3A0_1301,
        0xE3A0_0001,
        0xE3A0_2F82,
        0xE7C1_0002,
        0xE181_00B2,
    ]));
    step(&mut gba, 5);
    assert_eq!(gba.sys.reg(io::IME), 1);
    gba.cpu.r[0] = 0;
    step(&mut gba, 1);
    assert_eq!(gba.sys.reg(io::IME), 0);
}

#[test]
fn irq_return_restores_the_interrupted_mode_bank() {
    // Nops, with a `bx lr` handler reached through the IWRAM vector: the
    // firmware's `subs pc, lr, #4` must bring back the System SP and LR.
    let mut code = vec![0xE1A0_0000; 32];
    code[16] = 0xE12F_FF1E;
    let mut gba = rom(&words(&code));
    gba.sys.mem.iwram[0x7FFC..0x8000].copy_from_slice(&(ENTRY + 0x40).to_le_bytes());
    gba.cpu.r[13] = 0x0300_7E00;
    gba.cpu.r[14] = 0x0800_0123;
    step(&mut gba, 3);
    let interrupted = gba.cpu.r[15];
    gba.cpu.raise_irq(&mut gba.sys);
    for _ in 0..20 {
        step(&mut gba, 1);
        if gba.cpu.r[15] == interrupted && gba.cpu.mode() == MODE_SYSTEM {
            break;
        }
    }
    let cpu = &gba.cpu;
    assert_eq!(cpu.mode(), MODE_SYSTEM);
    assert_eq!(cpu.r[15], interrupted);
    assert_eq!(cpu.r[13], 0x0300_7E00);
    assert_eq!(cpu.r[14], 0x0800_0123);
    assert_eq!(cpu.cpsr, MODE_SYSTEM | FLAG_C);
}

#[test]
fn stable_thumb_ram_poll_waits_for_irq_without_overshooting_timer_events() {
    // ldrh r1,[r2]; ands r1,r3; cmp r1,#0; beq loop
    let mut gba = thumb_rom(&[], &[0x8811, 0x4019, 0x2900, 0xd0fb]);
    gba.cpu.r[3] = 1;
    gba.cpu.r[2] = 0x0300_0100;
    gba.sys.set_reg(io::IE, 1);
    gba.sys.set_reg(io::IME, 1);
    gba.sys.set_reg(io::DISPSTAT, 8);
    step(&mut gba, 3 + 4);
    assert!(!gba.cpu.halted);
    step(&mut gba, 4);
    assert!(gba.cpu.halted);
    assert_eq!(gba.cpu.r[15], ENTRY + 10);
}

#[test]
fn ram_poll_stays_awake_without_a_vblank_irq_source() {
    let mut gba = thumb_rom(&[], &[0x8811, 0x4019, 0x2900, 0xd0fb]);
    gba.cpu.r[2] = 0x0300_0100;
    gba.cpu.r[3] = 1;
    gba.sys.set_reg(io::IE, 1);
    gba.sys.set_reg(io::IME, 1);
    step(&mut gba, 3 + 4 * 3);
    assert!(!gba.cpu.halted);
}

#[test]
fn odd_halfword_load_rotates_into_the_high_byte_but_signed_load_extends() {
    // ldrh r1,[r2]; ldrsh r3,[r2,r4]
    let mut gba = thumb_rom(&[], &[0x8811, 0x5f13]);
    gba.cpu.r[2] = 0x0300_0001;
    gba.cpu.r[4] = 0;
    gba.sys.mem.iwram[..2].copy_from_slice(&[0x3b, 0x9c]);
    step(&mut gba, 5);
    assert_eq!(gba.cpu.r[1], 0x3b00_009c);
    assert_eq!(gba.cpu.r[3], 0xffff_ff9c);
}

#[test]
fn agb_print_control_is_halfword_only_and_write_protected() {
    let mut gba = rom(&[]);
    let (sys, cpu) = (&mut gba.sys, &mut gba.cpu);
    let put = 0x09fe_20fe;
    let protect = 0x09fe_2ffe;
    assert_eq!(sys.read16(cpu, put), 0);
    assert_eq!(sys.read8(cpu, put), 0x7f);
    assert_eq!(sys.read32(cpu, put - 2), 0x107f_107e);
    sys.write16(cpu, protect, 0x20);
    assert_eq!(sys.read16(cpu, protect), 0x20);
    sys.write16(cpu, put, 3);
    sys.write16(cpu, protect, 0);
    sys.write16(cpu, put, 4);
    assert_eq!(sys.read16(cpu, put), 3);
}

#[test]
fn cartridge_byte_and_halfword_stores_do_not_pay_rom_read_waits() {
    let mut gba = rom(&words(&[0xE1A0_0000]));
    for address in [0x0800_00c0, 0x09fe_2ffe, 0x0a00_0000, 0x0c00_0000] {
        let mut cycles = 0;
        gba.sys.store8(&mut gba.cpu, address, 0x20, &mut cycles);
        assert_eq!(cycles, 1);
        gba.sys.store16(&mut gba.cpu, address, 0x20, &mut cycles);
        assert_eq!(cycles, 2);
    }
}

#[test]
fn ram_poll_stays_awake_when_dma_can_change_the_flag() {
    let mut gba = thumb_rom(&[], &[0x8811, 0x4019, 0x2900, 0xd0fb]);
    gba.cpu.r[2] = 0x0300_0100;
    gba.cpu.r[3] = 1;
    gba.sys.set_reg(io::IE, 1);
    gba.sys.set_reg(io::IME, 1);
    gba.sys.set_reg(io::DISPSTAT, 8);
    gba.sys.write32(&mut gba.cpu, 0x0400_00d8, 0x0300_0100);
    gba.sys.write32(&mut gba.cpu, 0x0400_00dc, 0x9000_0001);
    step(&mut gba, 3 + 4 * 3);
    assert!(!gba.cpu.halted);
}

#[test]
fn thumb_poll_keeps_running_for_external_memory_io_and_changing_registers() {
    for (address, op) in [
        (0x0200_0100, 0x1c00),
        (0x0400_0006, 0x1c00),
        (0x0300_0100, 0x3301),
    ] {
        // Read EWRAM or VCOUNT, or increment r3 before testing a RAM flag.
        let mut gba = thumb_rom(&[], &[0x8811, op, 0x4019, 0x2900, 0xd0fa]);
        gba.cpu.r[2] = address;
        gba.sys.set_reg(io::IE, 1);
        gba.sys.set_reg(io::IME, 1);
        gba.sys.set_reg(io::DISPSTAT, 8);
        step(&mut gba, 3 + 5 * 4);
        assert!(!gba.cpu.halted);
    }
}

fn compare_run(fast: &mut Gba, slow: &mut Gba, duration: i64) {
    for gba in [&mut *fast, &mut *slow] {
        gba.cpu.next_event = gba.cpu.cycles + duration;
    }
    arm::run(&mut fast.cpu, &mut fast.sys);
    while slow.cpu.cycles < slow.cpu.next_event {
        arm::step(&mut slow.cpu, &mut slow.sys);
    }
    assert_eq!(fast.cpu.cycles, slow.cpu.cycles);
    assert_eq!(fast.cpu.r, slow.cpu.r);
    assert_eq!(fast.cpu.cpsr, slow.cpu.cpsr);
    assert_eq!(fast.cpu.prefetch, slow.cpu.prefetch);
    assert_eq!(fast.sys.last_prefetched_pc, slow.sys.last_prefetched_pc);
}

#[test]
fn thumb_ram_wait_matches_single_steps_at_every_deadline() {
    // ldrb r0,[r1]; cmp r0,#0; beq next; adds r4,#1;
    // next: ldrh r2,[r3]; mov r10,r10; cmp r2,#0; beq start
    let code = [
        0x7808, 0x2800, 0xd000, 0x3401, 0x881a, 0x46d2, 0x2a00, 0xd0f7, 0xe7fe,
    ];
    let machine = || {
        let mut gba = thumb_rom(&[], &code);
        step(&mut gba, 3);
        gba.cpu.r[1] = 0x0300_0100;
        gba.cpu.r[3] = 0x0200_0100;
        gba.sys.mem.prefetch = true;
        gba
    };
    let mut fast = machine();
    let mut slow = machine();
    for duration in 120..320 {
        // Change RAM only between runs, first changing the loop body and
        // finally ending the wait. No state may carry across a device event.
        for gba in [&mut fast, &mut slow] {
            gba.sys.mem.iwram[0x100] = u8::from(duration > 260);
            gba.sys.mem.ewram[0x100] = u8::from(duration == 319);
        }
        compare_run(&mut fast, &mut slow, duration);
    }
    assert_ne!(fast.cpu.r[4], 0);
}

#[test]
fn thumb_waits_resample_display_between_events_and_timers_within_one() {
    // ldrh r0,[r1]; ands r0,r2; beq start; movs r3,#1; b .
    let program = [0x8808, 0x4010, 0xd0fc, 0x2301, 0xe7fe];
    for (register, mask) in [(io::DISPSTAT, 2), (io::VCOUNT, 1), (io::TM0CNT_LO, 256)] {
        let mut gba = thumb_rom(&[], &program);
        step(&mut gba, 3);
        gba.cpu.r[1] = 0x0400_0000 + register;
        gba.cpu.r[2] = mask;
        gba.cpu.r[3] = 0;
        gba.sys.set_reg(register, 0);
        if register == io::TM0CNT_LO {
            gba.sys.timer_write_control(0, 0x80, &gba.cpu);
        }
        gba.cpu.next_event = gba.cpu.cycles + 500;
        arm::run(&mut gba.cpu, &mut gba.sys);
        if register != io::TM0CNT_LO {
            assert_eq!(gba.cpu.r[3], 0);
            gba.sys.set_reg(register, mask as u16);
            gba.cpu.next_event += 500;
            arm::run(&mut gba.cpu, &mut gba.sys);
        }
        assert_eq!(gba.cpu.r[3], 1, "register {register:#x}");
    }
}

#[test]
fn all_predicates_follow_nzcv() {
    let mut cpu = arm::Cpu::new();
    for flags in 0..16 {
        cpu.cpsr = (flags << 28) | MODE_SYSTEM;
        let n = cpu.cpsr & FLAG_N != 0;
        let z = cpu.cpsr & FLAG_Z != 0;
        let c = cpu.cpsr & FLAG_C != 0;
        let v = cpu.cpsr & FLAG_V != 0;
        let positive = [z, c, n, v, c && !z, n == v, !z && n == v];
        for (pair, expected) in positive.into_iter().enumerate() {
            let code = 2 * pair as u8;
            assert_eq!(cpu.condition(code), expected);
            assert_eq!(cpu.condition(code + 1), !expected);
        }
        // The decoders handle these encodings outside the predicate test.
        assert!(!cpu.condition(14));
        assert!(!cpu.condition(15));
        assert!(!cpu.condition(u8::MAX));
    }
}

#[test]
fn run_stops_at_exchange_then_fetches_thumb_words_across_iwram_mirror() {
    let mut gba = rom(&words(&[0xE12F_FF10])); // bx r0
    gba.cpu.r[0] = 0x0300_7FFD;
    gba.sys.mem.iwram[0x7FFC..].copy_from_slice(&halfwords(&[0x2101, 0x3102]));
    gba.sys.mem.iwram[..6].copy_from_slice(&halfwords(&[0x3104, 0x3108, 0x3110]));
    gba.cpu.next_event = 100;
    arm::run(&mut gba.cpu, &mut gba.sys);
    assert!(gba.cpu.thumb());
    assert_eq!(gba.cpu.r[1], 0);
    assert_eq!(gba.cpu.prefetch, [0x3102_2101, 0x3104_3102]);

    let deadline = gba.cpu.cycles + 2;
    gba.cpu.next_event = deadline;
    arm::run(&mut gba.cpu, &mut gba.sys);
    assert_eq!(gba.cpu.cycles, deadline);
    assert_eq!(gba.cpu.r[1], 3);
    assert_eq!(gba.cpu.prefetch, [0x3108_3104, 0x3110_3108]);
}

#[test]
fn iwram_sequential_fetch_stays_latched_until_a_rom_refill() {
    let machine = || {
        let mut gba = rom(&words(&[0xe3a0_3004, 0xeaff_fffe])); // mov r3,#4; b .
        gba.sys.mem.iwram[0x7ff8..].copy_from_slice(&words(&[
            0xe3b0_0000, // movs r0,#0
            0x13a0_0001, // movne r0,#1 (failed predicate)
        ]));
        gba.sys.mem.iwram[..12].copy_from_slice(&words(&[
            0xe3a0_1002, // mov r1,#2
            0xe281_2001, // add r2,r1,#1
            0xe1a0_f00e, // mov pc,lr
        ]));
        gba.cpu.jump(&mut gba.sys, 0x03ff_fff8);
        gba.cpu.r[14] = ENTRY;
        gba
    };
    let mut fast = machine();
    let mut slow = machine();
    compare_run(&mut fast, &mut slow, 4);
    assert_eq!(fast.cpu.active_region, 3);
    assert_eq!(fast.cpu.r[15], 0x0400_000c);
    assert_eq!(&fast.cpu.r[..3], &[0, 2, 3]);
    compare_run(&mut fast, &mut slow, 32);
    assert_eq!(fast.cpu.active_region, 8);
    assert_eq!(fast.cpu.r[3], 4);
}

#[test]
fn iwram_link_and_refill_match_steps_across_the_ram_mirror() {
    // BL from 0x7ff0 to 0x7ffc, then execute the second slot across the mirror.
    // MOV pc,lr returns to the skipped ADD, followed by a branch back to BL.
    let machine = || {
        let mut gba = rom(&[]);
        gba.sys.mem.iwram[0x7ff0..].copy_from_slice(&words(&[
            0xeb00_0001,
            0xe280_0001,
            0xeaff_fffc,
            0xe281_1001,
        ]));
        gba.sys.mem.iwram[..4].copy_from_slice(&0xe1a0_f00e_u32.to_le_bytes());
        gba.cpu.jump(&mut gba.sys, 0x0300_7ff0);
        gba
    };
    let mut fast = machine();
    let mut slow = machine();
    for duration in 1..40 {
        compare_run(&mut fast, &mut slow, duration);
    }
    assert_eq!(fast.cpu.r[14], 0x0300_7ff4);
    assert!(fast.cpu.r[0] > 0);
}

#[test]
fn arm_countdowns_match_steps_at_partial_iterations_and_exit() {
    // subs r2,r2,#imm; bhi/bne start; b .
    for (branch, immediate, initial) in [
        (0x8aff_fffd, 3, 101),
        (0x1aff_fffd, 0xf01, 128),     // rotated immediate: 4
        (0x1aff_fffd, 3, 2),           // underflow, then a long nonzero countdown
        (0x8aff_fffd, 1, 0x8000_0005), // signed overflow
        (0x1aff_fffd, 0, 1),
    ] {
        let code = words(&[0xe252_2000 | immediate, branch, 0xeaff_fffe]);
        for entry in [ENTRY, 0x0300_0000] {
            let machine = || {
                let mut gba = rom(&code);
                gba.sys.mem.iwram[..code.len()].copy_from_slice(&code);
                gba.cpu.jump(&mut gba.sys, entry);
                gba.cpu.r[2] = initial;
                gba
            };
            let mut fast = machine();
            let mut slow = machine();
            for duration in 1..80 {
                compare_run(&mut fast, &mut slow, duration);
            }
        }
    }
}

#[test]
fn thumb_poll_with_subroutine_matches_steps_across_stack_and_flag_changes() {
    // bl read; ldrh r1,[r2]; cmp r1,#0; beq start; b .
    // read: push {lr}; ldr r3,=flag; ldrb r3,[r3]; pop {r0}; bx r0
    let code = [
        0xf000, 0xf804, 0x8811, 0x2900, 0xd0fa, 0xe7fe, 0xb500, 0x4b02, 0x781b, 0xbc01, 0x4700, 0,
        0x0100, 0x0300,
    ];
    let machine = || {
        let mut gba = thumb_rom(&[], &code);
        step(&mut gba, 3);
        gba.cpu.r[2] = 0x0200_0100;
        gba.sys.mem.prefetch = true;
        gba
    };
    let mut fast = machine();
    let mut slow = machine();
    for duration in 180..300 {
        for gba in [&mut fast, &mut slow] {
            gba.sys.mem.iwram[0x100] = u8::from(duration > 235);
            gba.sys.mem.ewram[0x100] = u8::from(duration == 299);
            if duration == 250 {
                gba.sys.mem.iwram[0x7efc] = 0;
            }
        }
        compare_run(&mut fast, &mut slow, duration);
        assert_eq!(fast.sys.mem.iwram, slow.sys.mem.iwram);
    }
    assert_eq!(fast.cpu.r[1], 1);
    assert_eq!(fast.cpu.r[3], 1);
}

#[test]
fn thumb_wait_through_branch_trampoline_matches_each_deadline() {
    // b test; nop; test: ldr r1,=flag; ldrh r0,[r1]; cmp r0,#0;
    // bne done; b start; done: b .
    let code = [
        0xe000, 0x46c0, 0x4902, 0x8808, 0x2800, 0xd100, 0xe7f8, 0xe7fe, 0x0100, 0x0300,
    ];
    let machine = || {
        let mut gba = thumb_rom(&[], &code);
        step(&mut gba, 3);
        gba.sys.mem.prefetch = true;
        gba
    };
    let mut fast = machine();
    let mut slow = machine();
    for duration in 1..300 {
        for gba in [&mut fast, &mut slow] {
            gba.sys.mem.iwram[0x100] = u8::from(duration == 299);
        }
        compare_run(&mut fast, &mut slow, duration);
    }
    assert_eq!(fast.cpu.r[0], 1);
}

#[test]
fn iwram_arithmetic_matches_steps_at_multiply_and_pipeline_boundaries() {
    // MUL, ADD with barrel shift, MUL, BIC, ADC with RRX, read PC,
    // flag-setting SUB, predicated ADD and branch back.
    let code = words(&[
        0xe002_0190,
        0xe083_3442,
        0xe004_0392,
        0xe3c4_48ff,
        0xe0a5_5064,
        0xe08f_6005,
        0xe251_1001,
        0x1080_0001,
        0xeaff_fff6,
    ]);
    let machine = || {
        let mut gba = rom(&[]);
        gba.sys.mem.iwram[..code.len()].copy_from_slice(&code);
        gba.cpu.jump(&mut gba.sys, 0x0300_0000);
        gba.cpu.r[0] = 0xfeed_1234;
        gba.cpu.r[1] = 0x101;
        gba
    };
    let mut fast = machine();
    let mut slow = machine();
    for duration in 1..160 {
        for gba in [&mut fast, &mut slow] {
            // Alter backing RAM between events without replacing queued opcodes.
            gba.sys.mem.iwram[4] ^= 1;
        }
        compare_run(&mut fast, &mut slow, duration);
    }
}

#[test]
fn iwram_multiply_pc_operands_match_steps_at_entry_and_mid_burst() {
    // The scalar decoder ignores a multiply to PC, but reads of PC must
    // still see the current pipeline position, including inside a burst.
    let code = words(&[
        0xe00f_0190, // mul pc,r0,r1
        0xe002_019f, // mul r2,pc,r1
        0xe00f_0291, // mul pc,r1,r2
        0xe003_0f91, // mul r3,r1,pc
        0xeaff_fffe, // b .
    ]);
    let machine = || {
        let mut gba = rom(&[]);
        gba.sys.mem.iwram[..code.len()].copy_from_slice(&code);
        gba.cpu.jump(&mut gba.sys, 0x0300_0000);
        gba.cpu.r[0] = 0x1000_0000;
        gba.cpu.r[1] = 3;
        gba
    };
    for duration in 1..=12 {
        compare_run(&mut machine(), &mut machine(), duration);
    }
}

#[test]
fn iwram_predicates_and_transfers_match_steps_at_every_deadline() {
    // Place the MUL and flag update just before a mirror boundary. STRH
    // overwrites the immediate of an ADD already in the fetch queue.
    let code = words(&[
        0xe002_0190, // mul r2,r0,r1
        0xe1b0_30a2, // movs r3,r2,lsr #1
        0x8a00_0000, // bhi store
        0x00d4_50d1, // ldrsbeq r5,[r4],#1
        0xe1c6_20b0, // store: strh r2,[r6]
        0xe1d4_70f0, // ldrsh r7,[r4]
        0xe288_8003, // add r8,r8,#3
        0xe09f_9007, // adds r9,pc,r7
        0x31c4_90b2, // strhcc r9,[r4,#2]
        0xe10f_a000, // mrs r10,cpsr
        0xeaff_fffe, // b .
    ]);
    let mut fast = rom(&[]);
    let mut slow = rom(&[]);
    // BHI taken, LDRSB executed and LDRSB skipped are distinct paths.
    for factor in [3, 1, 0x1234_5678] {
        for duration in 1..40 {
            for gba in [&mut fast, &mut slow] {
                gba.sys.mem.iwram[0x7ff8..].copy_from_slice(&code[..8]);
                gba.sys.mem.iwram[..code.len() - 8].copy_from_slice(&code[8..]);
                gba.sys.mem.ewram[..4].copy_from_slice(&[0xc0, 0x80, 0, 0]);
                gba.cpu.jump(&mut gba.sys, 0x0300_7ff8);
                gba.cpu.r[0] = 1;
                gba.cpu.r[1] = factor;
                gba.cpu.r[4] = 0x0200_0000;
                gba.cpu.r[6] = 0x0300_0010;
                gba.cpu.r[8] = 0;
            }
            compare_run(&mut fast, &mut slow, duration);
            assert_eq!(fast.sys.mem.iwram, slow.sys.mem.iwram);
            assert_eq!(fast.sys.mem.ewram, slow.sys.mem.ewram);
        }
        assert_eq!(fast.cpu.r[8], 3);
    }
}

#[test]
fn iwram_word_and_byte_transfers_preserve_queued_code_and_writeback() {
    // STR replaces the word fetched during that instruction. The queued ADD
    // must still run, while a later unaligned LDR sees the replacement.
    let code = words(&[
        0xe480_1004, // str r1,[r0],#4
        0xe550_2004, // ldrb r2,[r0,#-4]
        0xe283_3001, // add r3,r3,#1
        0xe730_4005, // ldr r4,[r0,-r5]!
        0xe7c6_2105, // strb r2,[r6,r5,lsl #2]
        0xeaff_fffe, // b .
    ]);
    let machine = || {
        let mut gba = rom(&[]);
        gba.sys.mem.iwram[..code.len()].copy_from_slice(&code);
        gba.cpu.jump(&mut gba.sys, 0x0300_0000);
        gba.cpu.r[0] = 0x0300_0008;
        gba.cpu.r[1] = 0xe283_3007;
        gba.cpu.r[5] = 3;
        gba.cpu.r[6] = 0x0200_0000;
        gba
    };
    let mut fast = machine();
    let mut slow = machine();
    for _ in 0..5 {
        compare_run(&mut fast, &mut slow, 1);
    }
    assert_eq!(fast.cpu.r[3], 1);
    assert_eq!(fast.cpu.r[4], 0x07e2_8330);
    assert_eq!(fast.sys.mem.ewram[12], 7);
    assert_eq!(fast.sys.mem.ewram, slow.sys.mem.ewram);
}

#[test]
fn iwram_mul_to_pc_matches_the_decoders_ignored_write() {
    // MUL encodes its destination in bits 19:16. The interpreter ignores
    // r15 there, without charging a multiply stall or refilling the queue.
    for op in [0xe00f_0190, 0x100f_0190] {
        let machine = || {
            let mut gba = rom(&[0; 32]);
            gba.sys.mem.iwram[..8].copy_from_slice(&words(&[op, 0xe3a0_2042]));
            gba.cpu.jump(&mut gba.sys, 0x0300_0000);
            gba.cpu.cpsr &= !FLAG_Z;
            gba.cpu.r[0] = ENTRY;
            gba.cpu.r[1] = 1;
            gba
        };
        let (mut fast, mut slow) = (machine(), machine());
        compare_run(&mut fast, &mut slow, 2);
        assert_eq!(fast.cpu.r[2], 0x42);
        assert_eq!(fast.cpu.r[15], 0x0300_000c);
    }
}

#[test]
fn iwram_predicated_alu_and_bank_switches_match_steps_through_rom_return() {
    let code = words(&[
        0xe10f_4000, // mrs r4,cpsr
        0xe321_f092, // msr cpsr_c,#0x92 (IRQ)
        0xe92d_4011, // push {r0,r4,lr}
        0xe210_1001, // ands r1,r0,#1
        0x028f_2004, // addeq r2,pc,#4
        0x1080_200f, // addne r2,r0,pc
        0x0382_3401, // orreq r3,r2,#0x01000000
        0x13c2_3401, // bicne r3,r2,#0x01000000
        0x03a0_0080, // moveq r0,#0x80
        0x1a00_0000, // bne pop
        0xe1a0_5013, // mov r5,r3,lsl r0
        0xe8bd_4011, // pop {r0,r4,lr}
        0xe121_f004, // msr cpsr_c,r4 (System)
        0xe12f_ff1e, // bx lr
    ]);
    let machine = || {
        let mut gba = rom(&words(&[0xeaff_fffe]));
        gba.sys.mem.iwram[..code.len()].copy_from_slice(&code);
        gba.cpu.jump(&mut gba.sys, 0x0300_0000);
        gba.cpu.r[14] = ENTRY;
        gba
    };
    let mut fast = machine();
    let mut slow = machine();
    let start = fast.cpu.clone();
    for input in [0, 1] {
        for duration in 1..50 {
            for gba in [&mut fast, &mut slow] {
                gba.cpu = start.clone();
                gba.cpu.r[0] = input;
            }
            compare_run(&mut fast, &mut slow, duration);
            assert_eq!(fast.cpu.spsr, slow.cpu.spsr);
            assert_eq!(fast.cpu.active_region, slow.cpu.active_region);
            assert_eq!(fast.sys.mem.iwram, slow.sys.mem.iwram);
        }
        assert_eq!(fast.cpu.active_region, 8);
        assert_eq!(fast.cpu.privilege_mode(), MODE_SYSTEM);
    }
}

#[test]
fn vram_byte_stores_replicate_across_bg_halfwords_but_leave_objects_alone() {
    let mut gba = rom(&[]);
    for (mode, end) in [(0, 0x10000), (4, 0x14000)] {
        gba.sys.set_reg(io::DISPCNT, mode);
        let address = 0x0600_0000 + end as u32;
        gba.sys.write8(&mut gba.cpu, address - 2, 0x12);
        assert_eq!(&gba.sys.mem.vram[end - 2..end], &[0x12; 2]);
        gba.sys.write8(&mut gba.cpu, address - 1, 0x34);
        gba.sys.write8(&mut gba.cpu, address, 0x56);
        assert_eq!(&gba.sys.mem.vram[end - 2..end + 2], &[0x34, 0x34, 0, 0]);
    }
}

#[test]
fn firmware_copy_waits_for_contended_vram_before_advancing_again() {
    let machine = || {
        let mut gba = rom(&[]);
        gba.sys.mem.iwram[..32].fill(0x55);
        gba.sys.video.should_stall = true;
        gba.sys.set_reg(0, 0x0c02); // both affine backgrounds enabled
        gba.cpu.jump(&mut gba.sys, 0x29c); // taken BLT in CpuSet
        gba.cpu.cpsr |= arm::FLAG_N;
        gba.cpu.r[12] = 0x0300_0000;
        gba.cpu.r[5] = 0x0600_0000;
        gba.cpu.r[4] = 0x0600_0020;
        gba
    };
    let mut fast = machine();
    compare_run(&mut fast, &mut machine(), 64);
    assert_eq!(fast.cpu.r[5], 0x0600_0002);
    assert_eq!(&fast.sys.mem.vram[..4], &[0x55, 0x55, 0, 0]);
}

#[test]
fn iwram_stack_matches_incrementing_transfers_with_cartridge_prefetch() {
    use native_retroflux_gba::gba::Block;
    for sp in [0x0300_0103, 0x0300_8008, 0x0300_0004] {
        let (mut stack, mut linear) = (rom(&[0; 32]), rom(&[0; 32]));
        for gba in [&mut stack, &mut linear] {
            gba.sys.mem.prefetch = true;
            for i in 0..15 {
                gba.cpu.r[i] = 0x1234_0000 + i as u32;
            }
        }
        // The two addressing modes visit the same words in the same order.
        let list = 0x500f;
        let base = sp - 24;
        for (mode, addr, end, other, start) in [
            (Block::PUSH, sp, base, Block::STM, base),
            (Block::POP, base, sp, Block::LDM_IB, base - 4),
        ] {
            let (mut a, mut b) = (0, 0);
            if mode.load {
                stack.cpu.r[..15].fill(0);
                linear.cpu.r[..15].fill(0);
            }
            assert_eq!(
                stack
                    .sys
                    .transfer_block(&mut stack.cpu, addr, list, mode, &mut a),
                end
            );
            linear
                .sys
                .transfer_block(&mut linear.cpu, start, list, other, &mut b);
            assert_eq!(a, b);
            assert_eq!(stack.sys.last_prefetched_pc, linear.sys.last_prefetched_pc);
            assert_eq!(stack.sys.mem.iwram, linear.sys.mem.iwram);
            assert_eq!(stack.sys.mem.ewram, linear.sys.mem.ewram);
            assert_eq!(stack.cpu.r, linear.cpu.r);
        }
    }
}

#[test]
fn contiguous_blocks_match_sparse_transfers_across_mirrors() {
    use native_retroflux_gba::gba::Block;
    for address in [
        0x0200_0001,
        0x0300_0010,
        0x0300_7ff4,
        0x0600_1000,
        0x0601_7ff8,
        ENTRY,
    ] {
        let mut dense = rom(&[0x55; 32]);
        let mut sparse = rom(&[0x55; 32]);
        for mode in [Block::STM, Block::LDM] {
            let transfer = |gba: &mut Gba, list, first, stride| {
                for i in 0..8 {
                    gba.cpu.r[first + stride * i] =
                        if mode.load { 0 } else { 0xabcd_0123 + i as u32 };
                }
                let mut cycles = 0;
                let end = gba
                    .sys
                    .transfer_block(&mut gba.cpu, address, list, mode, &mut cycles);
                let regs: [u32; 8] = std::array::from_fn(|i| gba.cpu.r[first + stride * i]);
                (end, cycles, regs)
            };
            assert_eq!(
                transfer(&mut dense, 0x07f8, 3, 1),
                transfer(&mut sparse, 0x5555, 0, 2)
            );
            assert_eq!(dense.sys.mem.ewram, sparse.sys.mem.ewram);
            assert_eq!(dense.sys.mem.iwram, sparse.sys.mem.iwram);
            assert_eq!(dense.sys.mem.vram, sparse.sys.mem.vram);
        }
    }
}

#[test]
fn block_store_of_pc_wraps_the_pipeline_offset() {
    use native_retroflux_gba::gba::Block;
    for list in [0, 1 << arm::PC] {
        let mut gba = rom(&[]);
        gba.cpu.r[arm::PC] = 0xffff_fffc;
        gba.sys
            .transfer_block(&mut gba.cpu, 0x0300_0000, list, Block::STM, &mut 0);
        assert_eq!(gba.sys.read32(&gba.cpu, 0x0300_0000), 0);
    }
}

#[test]
fn unmapped_branch_does_not_reuse_a_large_cartridge_wait_table() {
    // 0xff is also the invalid-window sentinel. With a large image the
    // low 25 bits of the target can be a valid ROM offset, but not a PC.
    let mut gba = Gba::new(vec![0; 0x0100_0004]);
    gba.cpu.jump(&mut gba.sys, 0x1000_0000);
    gba.cpu.jump(&mut gba.sys, 0xff00_0000);
    assert_eq!(gba.sys.code_waits(&gba.cpu), (0, 0));
    assert_eq!(gba.sys.region_nonseq32(gba.cpu.active_region), 0);
}
