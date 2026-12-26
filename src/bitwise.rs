//! Flag/bit helpers dispatched on `u32` (32-bit) vs `u64` (64-bit) values,
//! mirroring .NET's `Bitwise` utility. The other ports dispatch on
//! number-vs-bigint; Rust uses these generic forms over [`BitInt`].

/// An unsigned integer usable with the bitwise helpers.
pub trait BitInt: Copy {
    /// Zero.
    const ZERO: Self;
    /// All bits set.
    const ALL: Self;
    /// One bit at `position` (wrapping at the type width).
    fn bit(position: u32) -> Self;
    /// Bitwise AND.
    fn band(&self, other: Self) -> Self;
    /// Bitwise OR.
    fn bor(&self, other: Self) -> Self;
    /// Bitwise AND-NOT.
    fn bandnot(&self, other: Self) -> Self;
    /// Left shift.
    fn shl(&self, amount: u32) -> Self;
    /// Logical right shift.
    fn shr(&self, amount: u32) -> Self;
    /// Mask with the low `count` bits set.
    fn mask(count: u32) -> Self;
    /// Whether any bit is set.
    fn any(&self) -> bool;
    /// Whether all bits are clear.
    fn is_zero(&self) -> bool;
}

impl BitInt for u32 {
    const ZERO: u32 = 0;
    const ALL: u32 = u32::MAX;
    fn bit(position: u32) -> u32 {
        1u32.wrapping_shl(position)
    }
    fn band(&self, other: u32) -> u32 {
        *self & other
    }
    fn bor(&self, other: u32) -> u32 {
        *self | other
    }
    fn bandnot(&self, other: u32) -> u32 {
        *self & !other
    }
    fn shl(&self, amount: u32) -> u32 {
        self.wrapping_shl(amount)
    }
    fn shr(&self, amount: u32) -> u32 {
        self.wrapping_shr(amount)
    }
    fn mask(count: u32) -> u32 {
        if count >= 32 {
            u32::MAX
        } else {
            (1u32 << count) - 1
        }
    }
    fn any(&self) -> bool {
        *self != 0
    }
    fn is_zero(&self) -> bool {
        *self == 0
    }
}

impl BitInt for u64 {
    const ZERO: u64 = 0;
    const ALL: u64 = u64::MAX;
    fn bit(position: u32) -> u64 {
        1u64.wrapping_shl(position)
    }
    fn band(&self, other: u64) -> u64 {
        *self & other
    }
    fn bor(&self, other: u64) -> u64 {
        *self | other
    }
    fn bandnot(&self, other: u64) -> u64 {
        *self & !other
    }
    fn shl(&self, amount: u32) -> u64 {
        self.wrapping_shl(amount)
    }
    fn shr(&self, amount: u32) -> u64 {
        self.wrapping_shr(amount)
    }
    fn mask(count: u32) -> u64 {
        if count >= 64 {
            u64::MAX
        } else {
            (1u64 << count) - 1
        }
    }
    fn any(&self) -> bool {
        *self != 0
    }
    fn is_zero(&self) -> bool {
        *self == 0
    }
}

/// Clears the bit at `position`.
pub fn clear_bit<T: BitInt>(value: T, position: u32) -> T {
    value.bandnot(T::bit(position))
}

/// Sets the bit at `position`.
pub fn set_bit<T: BitInt>(value: T, position: u32) -> T {
    value.bor(T::bit(position))
}

/// True when the bit at `position` is set.
pub fn is_bit_set<T: BitInt>(value: T, position: u32) -> bool {
    value.band(T::bit(position)).any()
}

/// Extracts `amount` bits starting at `position`.
pub fn extract_value<T: BitInt>(value: T, position: u32, amount: u32) -> T {
    value.shr(position).band(T::mask(amount))
}

/// Inserts `field` (masked to its width by callers' amounts in other ports;
/// here `field` replaces the bits at `position` keeping value's other bits)
/// — mirrors .NET `InsertValue(value, position, field)` where the field width
/// is the value type's full remaining width semantics of the other ports:
/// `field` is shifted in and OR-ed after clearing a field-width window equal
/// to the type width minus position. In practice callers pass pre-masked
/// fields; this helper clears `amount`-style windows via `insert_value_masked`.
pub fn insert_value<T: BitInt>(value: T, position: u32, field: T) -> T {
    value.bor(field.shl(position))
}

/// Inserts `field` at `position`, clearing the `amount`-bit window first.
pub fn insert_value_masked<T: BitInt>(value: T, position: u32, amount: u32, field: T) -> T {
    let window = T::mask(amount).shl(position);
    value.bandnot(window).bor(field.band(T::mask(amount)).shl(position))
}

/// True when all bits of `flag` are present in `value`.
pub fn has_flag<T: BitInt>(value: T, flag: T) -> bool {
    flag.bandnot(value).is_zero()
}

/// Sets all bits of `flag`.
pub fn set_flag<T: BitInt>(value: T, flag: T) -> T {
    value.bor(flag)
}

/// Clears all bits of `flag`.
pub fn clear_flag<T: BitInt>(value: T, flag: T) -> T {
    value.bandnot(flag)
}

/// True when none of `flag`'s bits are present.
pub fn has_no_flag<T: BitInt>(value: T, flag: T) -> bool {
    value.band(flag).is_zero()
}
