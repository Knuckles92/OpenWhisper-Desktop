//! QR codes for invite links: ISO/IEC 18004 byte mode, versions 1 to 10.
//!
//! Makes the same codes as `services/remote_asr/qr.py`, as SVG.

use std::fmt::Write as _;

const MAX_VERSION: usize = 10;

/// How much damage a code survives. `Low` holds more text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Medium,
    Low,
}

/// Blocks of a version: error-correction codewords per block, then the count and data size of
/// its two groups of blocks.
type Blocks = (usize, [(usize, usize); 2]);

const LOW: [Blocks; MAX_VERSION] = [
    (7, [(1, 19), (0, 0)]),
    (10, [(1, 34), (0, 0)]),
    (15, [(1, 55), (0, 0)]),
    (20, [(1, 80), (0, 0)]),
    (26, [(1, 108), (0, 0)]),
    (18, [(2, 68), (0, 0)]),
    (20, [(2, 78), (0, 0)]),
    (24, [(2, 97), (0, 0)]),
    (30, [(2, 116), (0, 0)]),
    (18, [(2, 68), (2, 69)]),
];
const MEDIUM: [Blocks; MAX_VERSION] = [
    (10, [(1, 16), (0, 0)]),
    (16, [(1, 28), (0, 0)]),
    (26, [(1, 44), (0, 0)]),
    (18, [(2, 32), (0, 0)]),
    (24, [(2, 43), (0, 0)]),
    (16, [(4, 27), (0, 0)]),
    (18, [(4, 31), (0, 0)]),
    (22, [(2, 38), (2, 39)]),
    (22, [(3, 36), (2, 37)]),
    (26, [(4, 43), (1, 44)]),
];
const ALIGNMENT: [&[usize]; MAX_VERSION] = [
    &[],
    &[6, 18],
    &[6, 22],
    &[6, 26],
    &[6, 30],
    &[6, 34],
    &[6, 22, 38],
    &[6, 24, 42],
    &[6, 26, 46],
    &[6, 28, 50],
];

/// Dark squares by row and column.
type Grid = Vec<Vec<bool>>;

fn blocks(version: usize, level: Level) -> Blocks {
    match level {
        Level::Low => LOW[version - 1],
        Level::Medium => MEDIUM[version - 1],
    }
}

fn capacity(version: usize, level: Level) -> usize {
    blocks(version, level)
        .1
        .iter()
        .map(|(n, size)| n * size)
        .sum()
}

fn count_bits(version: usize) -> usize {
    if version <= 9 { 8 } else { 16 }
}

fn multiply(a: u8, b: u8) -> u8 {
    let (mut a, mut b, mut product) = (a, b, 0);
    while b > 0 {
        if b & 1 == 1 {
            product ^= a;
        }
        let carry = a & 0x80 != 0;
        a <<= 1;
        if carry {
            a ^= 0x1D;
        }
        b >>= 1;
    }
    product
}

/// Reed-Solomon codewords for one block.
fn correction(data: &[u8], count: usize) -> Vec<u8> {
    let mut generator = vec![1u8];
    let mut root = 1;
    for _ in 0..count {
        let mut next = vec![0; generator.len() + 1];
        for (at, value) in generator.iter().enumerate() {
            next[at] ^= value;
            next[at + 1] ^= multiply(*value, root);
        }
        generator = next;
        root = multiply(root, 2);
    }
    let mut rest = vec![0u8; count];
    for byte in data {
        let factor = byte ^ rest.remove(0);
        rest.push(0);
        for (value, by) in rest.iter_mut().zip(&generator[1..]) {
            *value ^= multiply(*by, factor);
        }
    }
    rest
}

fn data_codewords(text: &[u8], version: usize, level: Level) -> Vec<u8> {
    let total = capacity(version, level);
    let mut bits: Vec<bool> = Vec::with_capacity(total * 8);
    let mut push = |value: usize, width: usize| {
        bits.extend((0..width).rev().map(|shift| value >> shift & 1 == 1));
    };
    push(0b0100, 4);
    push(text.len(), count_bits(version));
    for byte in text {
        push(usize::from(*byte), 8);
    }
    let end = (bits.len() + 4).min(total * 8).next_multiple_of(8);
    bits.resize(end, false);
    let mut words: Vec<u8> = bits
        .chunks(8)
        .map(|byte| byte.iter().fold(0, |all, bit| all << 1 | u8::from(*bit)))
        .collect();
    let padding = [0xEC, 0x11].into_iter().cycle();
    words.extend(padding.take(total - words.len()).collect::<Vec<u8>>());
    words
}

fn interleaved(data: &[u8], version: usize, level: Level) -> Vec<u8> {
    let (count, groups) = blocks(version, level);
    let mut rest = data;
    let mut parts: Vec<(&[u8], Vec<u8>)> = Vec::new();
    for (blocks, size) in groups {
        for _ in 0..blocks {
            let (block, after) = rest.split_at(size);
            parts.push((block, correction(block, count)));
            rest = after;
        }
    }
    let longest = parts
        .iter()
        .map(|(block, _)| block.len())
        .max()
        .unwrap_or(0);
    let mut words: Vec<u8> = (0..longest)
        .flat_map(|at| {
            parts
                .iter()
                .filter_map(move |(block, _)| block.get(at).copied())
        })
        .collect();
    words.extend((0..count).flat_map(|at| parts.iter().map(move |(_, fix)| fix[at])));
    words
}

/// The fixed patterns of a version, and which squares they take.
fn frame(version: usize) -> (Grid, Grid) {
    let size = 17 + 4 * version;
    let mut dark = vec![vec![false; size]; size];
    let mut taken = vec![vec![false; size]; size];
    let mut set = |row: usize, column: usize, on: bool| {
        if row < size && column < size {
            dark[row][column] = on;
            taken[row][column] = true;
        }
    };
    for (top, left) in [(0, 0), (0, size - 7), (size - 7, 0)] {
        for down in 0..9 {
            for across in 0..9 {
                // Starts one square outside the pattern, for its light border.
                let (Some(row), Some(column)) =
                    ((top + down).checked_sub(1), (left + across).checked_sub(1))
                else {
                    continue;
                };
                let inside = (1..=7).contains(&down) && (1..=7).contains(&across);
                let ring = down.abs_diff(4).max(across.abs_diff(4));
                set(row, column, inside && ring != 2);
            }
        }
    }
    let centers = ALIGNMENT[version - 1];
    for &row in centers {
        for &column in centers {
            let corner = (row <= 8 && column <= 8)
                || (row <= 8 && column >= size - 9)
                || (row >= size - 9 && column <= 8);
            if corner {
                continue;
            }
            for down in 0..5usize {
                for across in 0..5usize {
                    let ring = down.abs_diff(2).max(across.abs_diff(2));
                    set(row + down - 2, column + across - 2, ring != 1);
                }
            }
        }
    }
    for at in 8..size - 8 {
        set(6, at, at % 2 == 0);
        set(at, 6, at % 2 == 0);
    }
    for at in 0..9 {
        if at != 6 {
            set(8, at, false);
            set(at, 8, false);
        }
    }
    for at in size - 8..size {
        set(8, at, false);
        set(at, 8, false);
    }
    set(4 * version + 9, 8, true);
    if version >= 7 {
        let bits = check_bits(version, 12, 0x1F25);
        for at in 0..18 {
            let on = bits >> at & 1 == 1;
            set(size - 11 + at % 3, at / 3, on);
            set(at / 3, size - 11 + at % 3, on);
        }
    }
    (dark, taken)
}

/// `value` followed by `width` check bits.
fn check_bits(value: usize, width: usize, polynomial: usize) -> usize {
    let mut rest = value << width;
    let mut shift = usize::BITS as usize - 1;
    while shift >= width {
        if rest >> shift & 1 == 1 {
            rest ^= polynomial << (shift - width);
        }
        shift -= 1;
    }
    value << width | rest
}

fn write_format(dark: &mut Grid, level: Level, mask: usize) {
    let size = dark.len();
    let level = usize::from(level == Level::Low);
    let bits = check_bits(level << 3 | mask, 10, 0x537) ^ 0x5412;
    let corner = (0..=8).filter(|row| *row != 6).map(|row| (row, 8)).chain(
        (0..8)
            .rev()
            .filter(|column| *column != 6)
            .map(|column| (8, column)),
    );
    let edges = (0..8)
        .map(|at| (8, size - 1 - at))
        .chain((0..7).map(|at| (size - 7 + at, 8)));
    for squares in [corner.collect::<Vec<_>>(), edges.collect()] {
        for (at, (row, column)) in squares.into_iter().enumerate() {
            dark[row][column] = bits >> at & 1 == 1;
        }
    }
}

fn place(dark: &mut Grid, taken: &Grid, words: &[u8]) {
    let size = dark.len();
    let mut bits = words
        .iter()
        .flat_map(|word| (0..8).rev().map(move |shift| word >> shift & 1 == 1));
    // Two columns at a time, right to left, turning at each end. Column 6 is a fixed pattern.
    let pairs = (0..size)
        .rev()
        .filter(|column| *column != 6)
        .collect::<Vec<_>>();
    for (turn, pair) in pairs.chunks(2).enumerate() {
        for step in 0..size {
            let row = if turn % 2 == 0 { size - 1 - step } else { step };
            for column in pair {
                if !taken[row][*column] {
                    dark[row][*column] = bits.next().unwrap_or(false);
                }
            }
        }
    }
}

fn flips(mask: usize, row: usize, column: usize) -> bool {
    let (sum, product) = (row + column, row * column);
    match mask {
        0 => sum % 2 == 0,
        1 => row.is_multiple_of(2),
        2 => column.is_multiple_of(3),
        3 => sum % 3 == 0,
        4 => (row / 2 + column / 3).is_multiple_of(2),
        5 => product % 2 + product % 3 == 0,
        6 => (product % 2 + product % 3) % 2 == 0,
        _ => (sum % 2 + product % 3) % 2 == 0,
    }
}

/// How hard a code is to read: long runs, blocks, shapes like the corners, and imbalance.
fn penalty(dark: &Grid) -> usize {
    const CORNER: [bool; 11] = [
        true, false, true, true, true, false, true, false, false, false, false,
    ];
    let size = dark.len();
    let columns: Grid = (0..size)
        .map(|column| dark.iter().map(|row| row[column]).collect())
        .collect();
    let mut score = 0;
    for line in dark.iter().chain(&columns) {
        score += line
            .chunk_by(|a, b| a == b)
            .filter(|run| run.len() >= 5)
            .map(|run| run.len() - 2)
            .sum::<usize>();
        score += 40
            * line
                .windows(11)
                .filter(|w| **w == CORNER || w.iter().rev().eq(CORNER.iter()))
                .count();
    }
    for (above, below) in dark.iter().zip(&dark[1..]) {
        for at in 0..size - 1 {
            let first = above[at];
            if above[at + 1] == first && below[at] == first && below[at + 1] == first {
                score += 3;
            }
        }
    }
    let total = size * size;
    let filled = dark.iter().flatten().filter(|on| **on).count();
    score + (filled * 100).abs_diff(total * 50) / (total * 5) * 10
}

fn encode(text: &[u8], level: Level) -> Option<Grid> {
    let version = (1..=MAX_VERSION)
        .find(|v| 4 + count_bits(*v) + text.len() * 8 <= capacity(*v, level) * 8)?;
    let words = interleaved(&data_codewords(text, version, level), version, level);
    let (mut base, taken) = frame(version);
    place(&mut base, &taken, &words);
    (0..8)
        .map(|mask| {
            let mut dark = base.clone();
            for (row, line) in dark.iter_mut().enumerate() {
                for (column, on) in line.iter_mut().enumerate() {
                    *on ^= !taken[row][column] && flips(mask, row, column);
                }
            }
            write_format(&mut dark, level, mask);
            dark
        })
        .min_by_key(penalty)
}

/// `text` as a QR code in SVG, or `None` when it is too long for one (271 bytes).
#[must_use]
pub fn svg(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let dark =
        encode(text.as_bytes(), Level::Medium).or_else(|| encode(text.as_bytes(), Level::Low))?;
    // Readers need the light border.
    let side = dark.len() + 8;
    let mut path = String::new();
    for (row, line) in dark.iter().enumerate() {
        let mut at = 0;
        for run in line.chunk_by(|a, b| a == b) {
            if run[0] {
                let _ = write!(
                    path,
                    "M{} {}h{}v1h-{}z",
                    at + 4,
                    row + 4,
                    run.len(),
                    run.len()
                );
            }
            at += run.len();
        }
    }
    Some(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {side} {side}" shape-rendering="crispEdges"><rect width="{side}" height="{side}" fill="#ffffff"/><path d="{path}" fill="#0f172a"/></svg>"##
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    /// Codes made by Python OpenWhisper's `encode_qr_matrix`, one line of 0 and 1 per row.
    #[test]
    fn codes_match_python_openwhisper() {
        let link = "openwhisper://pair?host=192.168.1.20&port=47821&code=123456&fp=";
        for (text, level, size, expected) in [
            ("hello", Level::Medium, 21, "52a7aa67e7296ede"),
            (
                "http://192.168.1.20:47822/join/abc",
                Level::Medium,
                29,
                "679730ce07066fab",
            ),
            (
                "LINKABABABABABABABAB",
                Level::Medium,
                37,
                "80d45b5b06c51d94",
            ),
            (
                "LINK0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F0F",
                Level::Medium,
                49,
                "517901615ad0b770",
            ),
            (
                "LINKC3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3C3&name=Studio%20PC",
                Level::Low,
                45,
                "aeaa22346c46bf36",
            ),
            (
                "LINK9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9Axxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
                Level::Medium,
                53,
                "1e502560e7d6a80c",
            ),
            (
                "LINK9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9Axxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
                Level::Medium,
                57,
                "1727c95f970bc85a",
            ),
            (
                "LINK9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9A9Axxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
                Level::Low,
                57,
                "075adc918f25da98",
            ),
            (
                "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
                Level::Low,
                57,
                "767e9d8aee1b5c22",
            ),
        ] {
            let text = text.replace("LINK", link);
            let grid = encode(text.as_bytes(), level).unwrap();
            assert_eq!(grid.len(), size, "{text}");
            let rows: Vec<String> = grid
                .iter()
                .map(|row| row.iter().map(|on| if *on { '1' } else { '0' }).collect())
                .collect();
            let digest = Sha256::digest(rows.join("\n"));
            assert_eq!(
                crate::wire::hex_encode_lower(&digest)[..16],
                *expected,
                "{text}"
            );
        }
    }

    #[test]
    fn long_links_drop_to_the_roomier_level_and_then_refuse() {
        assert!(svg(&"a".repeat(213)).is_some());
        assert!(svg(&"a".repeat(271)).is_some());
        assert!(svg(&"a".repeat(272)).is_none());
        assert!(svg("").is_none());
    }
}
