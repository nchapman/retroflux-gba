//! The firmware's affine services: rotation and scale parameters for
//! backgrounds and objects, in the reference's single-precision arithmetic.

use crate::arm::Cpu;
use crate::gba::{System, bus::ServiceBus as Bus};

/// The matrix a service produces from one parameter block: the scaled
/// rotation and, for backgrounds, the reference point it maps to.
struct Matrix {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
}

impl Matrix {
    /// Scale (sx, sy) applied after a rotation by the top eight bits of a
    /// 16-bit angle (a full turn is 0x10000).
    fn new(angle: u16, sx: f32, sy: f32) -> Self {
        let radians = ((angle >> 8) as f32 / 128.0) as f64 * std::f64::consts::PI;
        let (cos, sin) = ((radians as f32).cos(), (radians as f32).sin());
        Self {
            a: cos * sx,
            b: -(sin * sx),
            c: sin * sy,
            d: cos * sy,
        }
    }

    /// Where the point (cx, cy) of the rotated space lands relative to the
    /// origin (ox, oy).
    fn reference(&self, origin: (f32, f32), center: (f32, f32)) -> (f32, f32) {
        let (x, y) = (
            self.a.mul_add(center.0, self.b * center.1),
            self.c.mul_add(center.0, self.d * center.1),
        );
        (origin.0 - x, origin.1 - y)
    }

    /// The entries as 8.8 fixed point: truncated, saturated at 32 bits and
    /// reduced to sixteen, as the routine's conversion does.
    fn fixed(&self) -> [u16; 4] {
        [self.a, self.b, self.c, self.d].map(|entry| (entry * 256.0) as i32 as u16)
    }
}

/// A reference point in 8.8 fixed point, truncated to 32 bits.
fn fixed32(value: f32) -> u32 {
    (value * 256.0) as i32 as u32
}

/// BgAffineSet: r2 parameter blocks of twenty bytes at r0 (origin, canvas
/// center, scale, angle) become sixteen-byte matrices at r1.
pub(crate) fn background(cpu: &mut Cpu, sys: &mut System) {
    // Bound synchronous firmware work before any guest memory is written.
    let Ok(count) = u16::try_from(cpu.r[2]) else {
        return;
    };
    let (mut source, mut dest) = (cpu.r[0], cpu.r[1]);
    let mut bus = Bus::new(cpu, sys);
    for _ in 0..count {
        let origin = (
            bus.load32(source) as i32 as f32 / 256.0,
            bus.load32(source.wrapping_add(4)) as i32 as f32 / 256.0,
        );
        let center = (
            bus.load16(source.wrapping_add(8)) as i16 as f32,
            bus.load16(source.wrapping_add(10)) as i16 as f32,
        );
        let scale = (
            bus.load16(source.wrapping_add(12)) as i16 as f32 / 256.0,
            bus.load16(source.wrapping_add(14)) as i16 as f32 / 256.0,
        );
        let matrix = Matrix::new(bus.load16(source.wrapping_add(16)), scale.0, scale.1);
        source = source.wrapping_add(20);
        let (rx, ry) = matrix.reference(origin, center);
        for (i, entry) in matrix.fixed().into_iter().enumerate() {
            bus.store16(dest.wrapping_add(2 * i as u32), entry);
        }
        bus.store32(dest.wrapping_add(8), fixed32(rx));
        bus.store32(dest.wrapping_add(12), fixed32(ry));
        dest = dest.wrapping_add(16);
    }
}

/// ObjAffineSet: r2 parameter blocks of eight bytes at r0 (scale and angle)
/// become matrices at r1 whose entries are `r3` bytes apart.
pub(crate) fn object(cpu: &mut Cpu, sys: &mut System) {
    let Ok(count) = u16::try_from(cpu.r[2]) else {
        return;
    };
    let (mut source, mut dest, stride) = (cpu.r[0], cpu.r[1], cpu.r[3]);
    let mut bus = Bus::new(cpu, sys);
    for _ in 0..count {
        let scale = (
            bus.load16(source) as i16 as f32 / 256.0,
            bus.load16(source.wrapping_add(2)) as i16 as f32 / 256.0,
        );
        let matrix = Matrix::new(bus.load16(source.wrapping_add(4)), scale.0, scale.1);
        source = source.wrapping_add(8);
        for entry in matrix.fixed() {
            bus.store16(dest, entry);
            dest = dest.wrapping_add(stride);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_batches_do_not_start_a_partial_affine_transfer() {
        for service in [background, object] {
            let mut gba = crate::gba::Gba::new(vec![0; 512]);
            gba.cpu.r[..4].copy_from_slice(&[0x0800_0000, 0x0200_0000, 0x1_0000, 2]);
            gba.sys.mem.ewram[0] = 42;
            service(&mut gba.cpu, &mut gba.sys);
            assert_eq!(gba.sys.mem.ewram[0], 42);
        }
    }

    #[test]
    fn negative_object_stride_writes_backwards() {
        let mut gba = crate::gba::Gba::new(vec![0, 1, 0, 2, 0, 0, 0, 0]);
        gba.cpu.r[..4].copy_from_slice(&[0x0800_0000, 0x0200_0006, 1, (-2i32) as u32]);
        object(&mut gba.cpu, &mut gba.sys);
        assert_eq!(&gba.sys.mem.ewram[..8], &[0, 2, 0, 0, 0, 0, 0, 1]);
    }

    #[test]
    fn a_quarter_turn_swaps_the_axes() {
        let matrix = Matrix::new(0x4000, 1.0, 1.0);
        assert_eq!(matrix.fixed(), [0, 0xFF00, 0x0100, 0]);
        assert_eq!(Matrix::new(0, 2.5, 0.5).fixed(), [0x0280, 0, 0, 0x0080]);
    }

    #[test]
    fn the_reference_point_is_the_origin_minus_the_mapped_center() {
        let matrix = Matrix::new(0, 1.0, 1.0);
        let (rx, ry) = matrix.reference((24.0, 24.0), (16.0, -8.0));
        assert_eq!((fixed32(rx), fixed32(ry)), (8 * 256, 32 * 256));
        let (rx, _) = matrix.reference((0.0, 0.0), (16.0, 0.0));
        assert_eq!((rx * 256.0) as i32, -4096);
        assert_eq!(fixed32(3.5), 0x380);
        assert_eq!(fixed32(-1.0), 0xffff_ff00);
    }
}
