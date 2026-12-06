//! `--items` playlist selection (spec §7.1).

use std::str::FromStr;

use crate::error::InvalidValue;

const EXPECTED: &str = "expected comma-separated N, N-M or N- with 1 ≤ N ≤ M";

/// Selected 1-based positions in a collection.
///
/// Ranges are kept as given; `contains` answers membership, so overlapping
/// ranges select each position once and callers keep collection order by
/// walking positions in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRanges {
    ranges: Vec<PositionRange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PositionRange {
    first: u32,
    /// `None` means "to the end of the collection".
    last: Option<u32>,
}

impl ItemRanges {
    pub fn contains(&self, position: u32) -> bool {
        self.ranges
            .iter()
            .any(|range| position >= range.first && range.last.is_none_or(|last| position <= last))
    }
}

impl FromStr for ItemRanges {
    type Err = InvalidValue;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidValue::new("--items", text, EXPECTED);
        let mut ranges = Vec::new();
        for piece in text.split(',') {
            let piece = piece.trim();
            let range = match piece.split_once('-') {
                None => {
                    let position = parse_position(piece).ok_or_else(invalid)?;
                    PositionRange {
                        first: position,
                        last: Some(position),
                    }
                }
                Some((first, "")) => PositionRange {
                    first: parse_position(first).ok_or_else(invalid)?,
                    last: None,
                },
                Some((first, last)) => {
                    let first = parse_position(first).ok_or_else(invalid)?;
                    let last = parse_position(last).ok_or_else(invalid)?;
                    if first > last {
                        return Err(invalid());
                    }
                    PositionRange {
                        first,
                        last: Some(last),
                    }
                }
            };
            ranges.push(range);
        }
        Ok(Self { ranges })
    }
}

/// A positive integer written with ASCII digits only (no sign, no spaces).
fn parse_position(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    text.parse::<u32>().ok().filter(|&position| position >= 1)
}

#[cfg(test)]
mod tests {
    use super::ItemRanges;

    fn ranges(text: &str) -> ItemRanges {
        text.parse().unwrap()
    }

    #[test]
    fn single_positions_closed_and_open_ranges() {
        let selection = ranges("1-5,8,12-");
        assert!(selection.contains(1));
        assert!(selection.contains(5));
        assert!(!selection.contains(6));
        assert!(selection.contains(8));
        assert!(!selection.contains(11));
        assert!(selection.contains(12));
        assert!(selection.contains(9_999));
    }

    #[test]
    fn overlapping_ranges_are_allowed() {
        let selection = ranges("1-4,3-6");
        assert!((1..=6).all(|position| selection.contains(position)));
    }

    #[test]
    fn rejects_invalid_forms() {
        for text in ["", "0", "5-2", "-3", "a", "1-2-3", "1,,2", "+1"] {
            assert!(text.parse::<ItemRanges>().is_err(), "accepted {text:?}");
        }
    }
}
