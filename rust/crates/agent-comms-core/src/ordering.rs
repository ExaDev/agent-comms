//! UTF-16 code-unit ordering matching JavaScript `<`/`>` string comparisons and ASCII-folded display names.

use std::cmp::Ordering;

/// Compares two UTF-16 code-unit slices lexicographically, returning `-1`, `0`, or `1`.
#[must_use]
pub fn compare_code_units_utf16(a: &[u16], b: &[u16]) -> i8 {
    match a.cmp(b) {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }
}

/// Compares two Rust UTF-8 strings by their UTF-16 code units, matching JavaScript's `<` and `>`.
#[must_use]
pub fn compare_code_units(a: &str, b: &str) -> i8 {
    let left: Vec<u16> = a.encode_utf16().collect();
    let right: Vec<u16> = b.encode_utf16().collect();
    compare_code_units_utf16(&left, &right)
}

fn fold_ascii_upper_utf16(units: &[u16]) -> Vec<u16> {
    units
        .iter()
        .map(|&unit| {
            if (0x0041..=0x005A).contains(&unit) {
                unit + 32
            } else {
                unit
            }
        })
        .collect()
}

/// Compares display names in UTF-16: ASCII uppercase folded first, ties broken by unfolded code units.
#[must_use]
pub fn compare_display_names_utf16(a: &[u16], b: &[u16]) -> i8 {
    let folded_a = fold_ascii_upper_utf16(a);
    let folded_b = fold_ascii_upper_utf16(b);
    let primary = compare_code_units_utf16(&folded_a, &folded_b);
    if primary != 0 {
        primary
    } else {
        compare_code_units_utf16(a, b)
    }
}

/// Compares two UTF-8 display names with ASCII case folding and unfolded tie-breaking.
#[must_use]
pub fn compare_display_names(a: &str, b: &str) -> i8 {
    let left: Vec<u16> = a.encode_utf16().collect();
    let right: Vec<u16> = b.encode_utf16().collect();
    compare_display_names_utf16(&left, &right)
}
