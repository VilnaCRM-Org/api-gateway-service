use super::halves;

#[test]
fn a_small_key_is_all_in_the_low_half() {
    assert_eq!(halves(7_005), (0, 7_005));
}

#[test]
fn a_key_above_32_bits_splits_into_its_high_and_low_halves() {
    assert_eq!(halves((3_i64 << 32) | 9), (3, 9));
}

#[test]
fn a_negative_key_shows_its_unsigned_halves() {
    assert_eq!(halves(-1), (4_294_967_295, 4_294_967_295));
}
