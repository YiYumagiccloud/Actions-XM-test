//! Tells from the contents of a texture that it has no holes: that every pixel is fully solid.

/// Contents in one of the formats the game has textures in (numbers of DXGI). Says no when it can't tell.
pub fn is_solid(format: u32, data: &[u8]) -> bool {
    let all = |size: usize, solid: fn(&[u8]) -> bool| !data.is_empty() && data.len() % size == 0 && data.chunks_exact(size).all(solid);
    match format {
        70..=72 => all(8, bc1),
        73..=75 => all(16, |b| b[..8].iter().all(|a| *a == 0xFF)),
        76..=78 => all(16, |b| b[0] == 0xFF && (b[1] == 0xFF || b[2..8].iter().all(|i| *i == 0))),
        97..=99 => all(16, bc7),
        // Four bytes per pixel with the fourth for holes.
        27..=29 | 87 | 90 | 91 => all(4, |p| p[3] == 0xFF),
        _ => false,
    }
}

/// How many rows of data there are for that many rows of pixels.
pub fn rows(format: u32, height: u32) -> u32 {
    if matches!(format, 70..=84 | 94..=99) { height.div_ceil(4) } else { height }
}

/// Two colours and two bits per pixel. When the first colour is the smaller one, 3 means a hole.
fn bc1(b: &[u8]) -> bool {
    let (first, second) = (u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]]));
    let pixels = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    first > second || pixels & pixels >> 1 & 0x5555_5555 == 0
}

/// Eight kinds of blocks. The first four have no holes, and two more are read: with one pair of values for all pixels.
fn bc7(b: &[u8]) -> bool {
    let bits = u128::from_le_bytes(b.try_into().unwrap_or_default());
    let field = |at: u32, count: u32| bits >> at & ((1 << count) - 1);
    match b[0].trailing_zeros() {
        0..=3 => true,
        // The two bits at 6 say which channel has changed places with the one for holes.
        5 => field(6, 2) == 0 && field(50, 16) == 0xFFFF,
        6 => field(49, 16) == 0xFFFF,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{is_solid, rows};

    #[test]
    fn small_blocks() {
        // White on both sides, all pixels the first colour.
        assert!(is_solid(71, &[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0]));
        // The first colour is larger: 3 is a colour in between.
        assert!(is_solid(72, &[0xFF, 0xFF, 0, 0, 0xFF, 0xFF, 0xFF, 0xFF]));
        // The first colour is smaller: 3 is a hole, 1 and 2 aren't.
        assert!(!is_solid(71, &[0, 0, 0xFF, 0xFF, 0b1100, 0, 0, 0]));
        assert!(is_solid(71, &[0, 0, 0xFF, 0xFF, 0b0110, 0, 0, 0]));
        // One hole in the second block.
        assert!(!is_solid(71, &[1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xC0]));
    }

    #[test]
    fn large_blocks() {
        let mut b = [0xFFu8; 16];
        assert!(is_solid(74, &b));
        b[7] = 0xF0;
        assert!(!is_solid(74, &b));
        let mut b = [0u8; 16];
        b[0] = 0xFF;
        assert!(is_solid(77, &b), "every pixel has the first value");
        b[4] = 1;
        assert!(!is_solid(77, &b));
        b[1] = 0xFF;
        assert!(is_solid(77, &b), "both values are solid");
    }

    #[test]
    fn blocks_of_eight_kinds() {
        let mut b = [0u8; 16];
        b[0] = 0b1000;
        assert!(is_solid(98, &b), "the fourth kind has no holes");
        b[0] = 0b1_0000;
        assert!(!is_solid(98, &b), "the fifth isn't read");
        let six = |alpha: u128| (1u128 << 6 | alpha << 49).to_le_bytes();
        assert!(is_solid(99, &six(0xFFFF)));
        assert!(!is_solid(99, &six(0xFFFE)));
        let five = |rotation: u128, alpha: u128| (1u128 << 5 | rotation << 6 | alpha << 50).to_le_bytes();
        assert!(is_solid(98, &five(0, 0xFFFF)));
        assert!(!is_solid(98, &five(1, 0xFFFF)));
        assert!(!is_solid(98, &five(0, 0xFEFF)));
        assert!(!is_solid(98, &[0; 16]), "no kind at all");
    }

    #[test]
    fn plain_pixels_and_the_rest() {
        assert!(is_solid(28, &[0, 0, 0, 0xFF, 9, 9, 9, 0xFF]));
        assert!(!is_solid(87, &[0, 0, 0, 0xFF, 9, 9, 9, 0xFE]));
        assert!(!is_solid(28, &[]));
        assert!(!is_solid(28, &[0, 0, 0, 0xFF, 1]), "not whole pixels");
        assert!(!is_solid(10, &[0xFF; 8]), "unknown format");
        assert_eq!([rows(71, 16), rows(71, 1), rows(98, 6), rows(28, 6)], [4, 1, 2, 6]);
    }
}
