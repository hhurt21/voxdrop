//! sin, cos and ln as polynomials without branches or calls, so loops over them become SIMD. sin and cos are accurate to a
//! few ulp in float32 for |x| below about 10^4.

/// (sin x, cos x): x reduced by multiples of pi/2 in three parts (Cody and Waite), then the Cephes polynomials on
/// [-pi/4, pi/4] and the quadrant chosen by selects.
#[inline(always)]
pub fn sin_cos(x: f32) -> (f32, f32) {
    let q = (x * std::f32::consts::FRAC_2_PI).round_ties_even();
    let r = x - q * 1.570_312_5 - q * 4.837_513e-4 - q * 7.549_79e-8;
    let r2 = r * r;
    let s = r + r * r2 * (-1.666_665_5e-1 + r2 * (8.332_161e-3 + r2 * -1.951_529_6e-4));
    let c = 1.0 - 0.5 * r2 + r2 * r2 * (4.166_664_6e-2 + r2 * (-1.388_731_6e-3 + r2 * 2.443_315_7e-5));
    let quadrant = q as i32;
    let (sin, cos) = if quadrant & 1 != 0 { (c, s) } else { (s, c) };
    let sin = if quadrant & 2 != 0 { -sin } else { sin };
    let cos = if (quadrant + 1) & 2 != 0 { -cos } else { cos };
    (sin, cos)
}

/// ln x for x > 0 and finite: x split into m · 2^e with m in [√½, √2), then the Cephes polynomial in m - 1.
#[inline(always)]
pub fn ln(x: f32) -> f32 {
    let bits = x.to_bits();
    let mut e = ((bits >> 23) & 0xff) as i32 - 126;
    let mut m = f32::from_bits((bits & 0x007f_ffff) | 0x3f00_0000);
    let small = m < std::f32::consts::FRAC_1_SQRT_2;
    e -= i32::from(small);
    m = if small { m + m - 1.0 } else { m - 1.0 };
    let z = m * m;
    let mut y = 7.037_683_6e-2;
    for c in [-1.151_461e-1, 1.167_699_9e-1, -1.242_014_1e-1, 1.424_932_3e-1, -1.666_805_8e-1, 2.000_071_4e-1, -2.499_999_4e-1,
              3.333_333e-1] {
        y = y * m + c;
    }
    let e = e as f32;
    y = y * m * z + -2.121_944_4e-4 * e - 0.5 * z;
    m + y + 0.693_359_4 * e
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ln_stays_close_to_the_exact_value() {
        let mut worst = 0f64;
        for i in 1..2_000_000u32 {
            let x = i as f32 * 5e-7;
            worst = worst.max((ln(x) as f64 - (x as f64).ln()).abs());
        }
        assert!(worst < 1e-6, "ln off by {worst}");
    }

    #[test]
    fn sin_and_cos_stay_close_to_the_exact_values() {
        let mut worst = [0f64; 2];
        for i in -200_000..200_000 {
            let x = i as f32 * 0.035;
            let (s, c) = sin_cos(x);
            worst[0] = worst[0].max((s as f64 - (x as f64).sin()).abs());
            worst[1] = worst[1].max((c as f64 - (x as f64).cos()).abs());
        }
        assert!(worst[0] < 2e-6 && worst[1] < 2e-6, "sin and cos off by {worst:?}");
    }
}
