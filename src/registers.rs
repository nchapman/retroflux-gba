//! Scoped, candidate-only register observations. Not part of machine state.

use retroflux_trace::registers::{self, Capture};
pub use retroflux_trace::registers::{Access, Register};

/// Addresses with at least one observation, in numeric order.
pub type Rows = registers::Rows<u32>;

thread_local! {
    static OBSERVATIONS: Capture = const { Capture::new() };
}

/// Observe synchronous bus accesses on this thread for the duration of `run`.
/// Run just one machine inside the closure; calls outside it are not counted.
///
/// # Panics
/// Panics if captures are nested on the same thread.
pub fn capture<T>(run: impl FnOnce() -> T) -> (T, Rows) {
    OBSERVATIONS.with(|capture| capture.run(run))
}

pub(crate) fn read(address: u32, value: u8) {
    OBSERVATIONS.with(|capture| capture.read(address, value));
}

pub(crate) fn write(address: u32, value: u8) {
    OBSERVATIONS.with(|capture| capture.write(address, value));
}
