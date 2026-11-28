//! PoB2 rounding primitives (README §5.2 rounding points). Every function mirrors the Lua helper
//! of the same name in `Modules/Common.lua` and uses the same operation order, so results are
//! bit-identical. `10^dec` goes through `libm::pow` (one portable implementation, README §5.4).

/// `round(val, dec)`: `floor(val * 10^dec + 0.5) / 10^dec`.
// @spec README#5.2, CAP-03#5
pub fn round(val: f64, dec: u32) -> f64 {
    let p = pow10(dec);
    libm::floor(val * p + 0.5) / p
}

/// `round(val)`: `floor(val + 0.5)`.
// @spec README#5.2
pub fn round0(val: f64) -> f64 {
    libm::floor(val + 0.5)
}

/// `floor(val, dec)` to `dec` decimals (PoB `floor`): `floor(val * 10^dec) / 10^dec`.
// @spec README#5.2, CAP-03#5
pub fn floor_to(val: f64, dec: u32) -> f64 {
    let p = pow10(dec);
    libm::floor(val * p) / p
}

/// `roundSymmetric(val)`: half away from zero.
// @spec README#5.2, CAP-03#5
pub fn round_symmetric(val: f64) -> f64 {
    if val >= 0.0 {
        libm::floor(val + 0.5)
    } else {
        libm::ceil(val - 0.5)
    }
}

/// `math.modf(x)` integral part (truncation toward zero).
// @spec README#5.2, CAP-03#5
pub fn trunc(val: f64) -> f64 {
    libm::trunc(val)
}

/// `10 ^ dec` as Lua computes it (`pow(10, dec)`).
// @spec README#5.4
pub fn pow10(dec: u32) -> f64 {
    libm::pow(10.0, dec as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    // @spec README#5.2, README#5.4, CAP-03#5
    #[test]
    fn rounding_matches_pob_helpers() {
        assert_eq!(round(1.005, 2), 1.0); // 1.005 * 100 = 100.49999999999999
        assert_eq!(round(1.2345, 2), 1.23);
        assert_eq!(round(-1.235, 2), -1.24); // LuaJIT: -1.235 * 100 = -123.50000000000001 -> floor(-123.000…01) = -124
        assert_eq!(round0(2.5), 3.0);
        assert_eq!(round0(-2.5), -2.0);
        assert_eq!(round_symmetric(-2.5), -3.0);
        assert_eq!(round_symmetric(2.5), 3.0);
        assert_eq!(floor_to(0.129, 2), 0.12);
        assert_eq!(trunc(-3.7), -3.0);
        assert_eq!(pow10(3), 1000.0);
    }
}
