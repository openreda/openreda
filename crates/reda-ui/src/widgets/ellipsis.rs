//! Shortening a name to the room it has: one ellipsis in the middle, so that names which
//! start alike still differ at their ends.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation as _;

/// The longest file name extension that is kept whole.
const EXTENSION_MAX: usize = 8;

/// A name cut in the middle: its first `head` bytes, an ellipsis, and what follows byte
/// `tail`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cut {
    pub head: usize,
    pub tail: usize,
}

impl Cut {
    const ELLIPSIS: &'static str = "…";

    /// The shortened name.
    pub fn text(&self, full: &str) -> String {
        format!(
            "{}{}{}",
            &full[..self.head],
            Self::ELLIPSIS,
            &full[self.tail..]
        )
    }

    /// Where `range` of the full name lands in the shortened one: up to one piece at each
    /// side of the ellipsis.
    pub fn visible(&self, full: &str, range: &Range<usize>) -> Vec<Range<usize>> {
        let shift = |at: usize| at - self.tail + self.head + Self::ELLIPSIS.len();
        let head = range.start.min(self.head)..range.end.min(self.head);
        let tail = range.start.max(self.tail)..range.end.max(self.tail).min(full.len());
        [head, shift(tail.start)..shift(tail.end)]
            .into_iter()
            .filter(|r| !r.is_empty())
            .collect()
    }
}

/// Cuts `full` to the longest form that `fits`: whole grapheme clusters at both ends (the
/// start gets the odd one), no space beside the ellipsis, and a file name's extension
/// whole where there is room for it. A separator that would start the end ("· USB-C") goes
/// too. `None` when the full name fits.
///
/// `fits` is asked with `None` for the full name.
pub fn middle(full: &str, fits: impl Fn(Option<Cut>) -> bool) -> Option<Cut> {
    if fits(None) {
        return None;
    }
    let clusters: Vec<(usize, &str)> = full.grapheme_indices(true).collect();
    let count = clusters.len();
    let start = |i: usize| clusters.get(i).map_or(full.len(), |(at, _)| *at);
    let extension = extension(full).map(|at| clusters.iter().filter(|(i, _)| *i >= at).count());
    let cut = |kept: usize| {
        let half = kept / 2;
        let after = match extension {
            Some(length) if kept > length => half.max(length),
            _ => half,
        };
        let (head, tail) = (start(kept - after), start(count - after));
        Cut {
            head: full[..head].trim_end().len(),
            tail: full.len() - after_separator(&full[tail..]).len(),
        }
    };
    let (mut low, mut high) = (0, count.saturating_sub(1));
    while low < high {
        let kept = (low + high).div_ceil(2);
        if fits(Some(cut(kept))) {
            low = kept;
        } else {
            high = kept - 1;
        }
    }
    Some(cut(low))
}

/// `end` without the space, and the lone sign between spaces, that it starts with.
fn after_separator(end: &str) -> &str {
    let end = end.trim_start();
    let mut chars = end.chars();
    match (chars.next(), chars.next()) {
        (Some(sign), Some(' ')) if !sign.is_alphanumeric() => chars.as_str().trim_start(),
        _ => end,
    }
}

/// Where the extension of a file name starts, its dot included.
fn extension(name: &str) -> Option<usize> {
    let dot = name.rfind('.').filter(|at| *at > 0)?;
    let letters = &name[dot + 1..];
    let plain = letters.chars().all(|c| c.is_ascii_alphanumeric());
    let named = letters.chars().any(|c| c.is_ascii_alphabetic());
    (plain && named && letters.len() <= EXTENSION_MAX).then_some(dot)
}
