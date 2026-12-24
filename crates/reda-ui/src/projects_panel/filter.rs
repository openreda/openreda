//! What Filter Project finds: the trimmed text, anywhere in a full name, in any case.

use std::ops::Range;

/// The search a query asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filter {
    /// The trimmed query in lower case; empty finds everything and marks nothing.
    needle: String,
}

impl Filter {
    pub fn new(query: &str) -> Filter {
        Filter {
            needle: query.trim().chars().flat_map(lowered).collect(),
        }
    }

    /// Whether it leaves anything out.
    pub fn is_active(&self) -> bool {
        !self.needle.is_empty()
    }

    /// Where `name` matches, as byte ranges of it: `None` when it does not, and no ranges
    /// when nothing is searched for.
    pub fn find(&self, name: &str) -> Option<Vec<Range<usize>>> {
        if !self.is_active() {
            return Some(Vec::new());
        }
        // Lower case may be longer or shorter than the name, so each of its bytes keeps
        // the character it came from.
        let (mut lower, mut from) = (String::new(), Vec::new());
        for (at, c) in name.char_indices() {
            for l in lowered(c) {
                lower.push(l);
                from.extend(std::iter::repeat_n(at..at + c.len_utf8(), l.len_utf8()));
            }
        }
        let found: Vec<Range<usize>> = (lower.match_indices(&self.needle))
            .map(|(at, text)| from[at].start..from[at + text.len() - 1].end)
            .collect();
        (!found.is_empty()).then_some(found)
    }
}

/// `c` in lower case. The query and the names both go character by character: a whole
/// word's lower case ends a Greek one in ς where a character alone gives σ, so those two
/// count as one letter.
fn lowered(c: char) -> impl Iterator<Item = char> {
    (c.to_lowercase()).map(|l| if l == 'ς' { 'σ' } else { l })
}
