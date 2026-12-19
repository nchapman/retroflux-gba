pub fn cartridge() -> [u8; 0xc4] {
    // Continuously copy the first SRAM byte to the second.
    let mut rom = [0; 0xc4];
    for (word, instruction) in rom.as_chunks_mut::<4>().0.iter_mut().zip([
        0xe3a0_040e_u32, // mov r0, #0x0e000000
        0xe5d0_1000,     // ldrb r1, [r0]
        0xe5c0_1001,     // strb r1, [r0, #1]
        0xeaff_fffc,     // b back to ldrb
    ]) {
        word.copy_from_slice(&instruction.to_le_bytes());
    }
    rom
}
