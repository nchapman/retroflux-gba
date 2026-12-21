//! Exercise the generated ABI directly: a generic libretro loader can't
//! assume an arbitrary core is safe to keep running after a failed restore.
#![allow(unsafe_code, reason = "Call this crate's generated C entry points")]

use retroflux_libretro_export::sys;
use std::{ffi::c_void, ptr};

#[path = "../../tests/probes/sram.rs"]
mod sram;

// SAFETY: signatures match the sys bindings checked by export_core!.
unsafe extern "C" {
    fn retro_set_environment(cb: sys::retro_environment_t);
    fn retro_set_input_poll(cb: sys::retro_input_poll_t);
    fn retro_set_input_state(cb: sys::retro_input_state_t);
    fn retro_set_video_refresh(cb: sys::retro_video_refresh_t);
    fn retro_set_audio_sample_batch(cb: sys::retro_audio_sample_batch_t);
    fn retro_init();
    fn retro_load_game(game: *const sys::retro_game_info) -> bool;
    fn retro_get_memory_size(id: u32) -> usize;
    fn retro_get_memory_data(id: u32) -> *mut c_void;
    fn retro_serialize_size() -> usize;
    fn retro_serialize(data: *mut c_void, len: usize) -> bool;
    fn retro_unserialize(data: *const c_void, len: usize) -> bool;
    fn retro_run();
    fn retro_unload_game();
    fn retro_deinit();
}

extern "C" fn environment(cmd: u32, _: *mut c_void) -> bool {
    cmd == sys::RETRO_ENVIRONMENT_SET_PIXEL_FORMAT
}

extern "C" fn poll() {}
extern "C" fn input(_: u32, _: u32, _: u32, _: u32) -> i16 {
    0
}
extern "C" fn video(_: *const c_void, _: u32, _: u32, _: usize) {}
extern "C" fn audio(_: *const i16, frames: usize) -> usize {
    frames
}

#[test]
fn rejected_snapshot_keeps_serialization_gameplay_and_persistence_live() {
    let mut rom = sram::cartridge();
    rom[64..75].copy_from_slice(b"SIIRTC_V001");
    let game = sys::retro_game_info {
        path: ptr::null(),
        data: rom.as_ptr().cast(),
        size: rom.len(),
        meta: ptr::null(),
    };
    // SAFETY: single synchronous session with static callback and live ROM.
    // State buffers are disjoint; access checked memory only between calls.
    unsafe {
        retro_set_environment(Some(environment));
        retro_set_input_poll(Some(poll));
        retro_set_input_state(Some(input));
        retro_set_video_refresh(Some(video));
        retro_set_audio_sample_batch(Some(audio));
        retro_init();
        assert!(retro_load_game(&game));
        let capture = || {
            let mut state = vec![0u8; retro_serialize_size()];
            assert!(retro_serialize(state.as_mut_ptr().cast(), state.len()));
            state
        };
        let memory = |id, size| {
            assert_eq!(retro_get_memory_size(id), size);
            let data = retro_get_memory_data(id).cast::<u8>();
            assert!(!data.is_null());
            data
        };
        let ram = || memory(sys::RETRO_MEMORY_SAVE_RAM, 128 * 1024).cast::<[u8; 2]>();
        let clock = || *memory(sys::RETRO_MEMORY_RTC, 12).cast::<[u8; 12]>();
        retro_run();
        let before = capture();
        let rtc = clock();
        *ram() = [42, 0];
        let mut bad = before.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert!(!retro_unserialize(bad.as_ptr().cast(), bad.len()));
        assert!(capture() == before);
        assert_eq!(*ram(), [42, 0]);
        assert_eq!(clock(), rtc);
        retro_run();
        assert_eq!(*ram(), [42, 42]); // Only the running guest copies SRAM.
        assert_ne!(clock(), rtc);
        assert!(capture() != before);
        retro_unload_game();
        retro_deinit();
    }
}
