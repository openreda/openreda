//! A memo of forward solves, so a view that asks for the same figures every frame, such as
//! the Stackup editor's Z0 column, solves each structure once.

use std::collections::HashMap;
use std::sync::Mutex;

use crate::solve::{Solution, solve};
use crate::structure::{Invalid, Side, Structure, Tracks};
use crate::target::{Dimension, Solved, solve_dimension_within};

/// How many structures the memo holds before it starts again.
const CAPACITY: usize = 1024;

type Memo = HashMap<Vec<u64>, Result<Solution, Invalid>>;

static MEMO: Mutex<Option<Memo>> = Mutex::new(None);

type Searches = HashMap<Vec<u64>, Result<Solved, Invalid>>;

static SEARCHES: Mutex<Option<Searches>> = Mutex::new(None);

/// [`solve`], remembered: a structure solved before returns the same result without a
/// solve.
pub fn solve_cached(st: &Structure) -> Result<Solution, Invalid> {
    let key = key(st);
    if let Some(found) = MEMO
        .lock()
        .ok()
        .and_then(|memo| memo.as_ref()?.get(&key).copied())
    {
        return found;
    }
    let result = solve(st);
    if let Ok(mut memo) = MEMO.lock() {
        let memo = memo.get_or_insert_with(HashMap::new);
        if memo.len() >= CAPACITY {
            memo.clear();
        }
        memo.insert(key, result);
    }
    result
}

/// [`solve_dimension_within`], remembered, so an Impedance Profile row whose structure
/// and target have not changed since its last solve costs no solve.
pub fn solve_dimension_cached(
    st: &Structure,
    dimension: Dimension,
    target: f64,
    (min, max): (f64, f64),
) -> Result<Solved, Invalid> {
    let mut key = key(st);
    key.extend([
        dimension as u64,
        target.to_bits(),
        min.to_bits(),
        max.to_bits(),
    ]);
    if let Some(found) = SEARCHES
        .lock()
        .ok()
        .and_then(|memo| memo.as_ref()?.get(&key).copied())
    {
        return found;
    }
    let result = solve_dimension_within(st, dimension, target, (min, max));
    if let Ok(mut memo) = SEARCHES.lock() {
        let memo = memo.get_or_insert_with(HashMap::new);
        if memo.len() >= CAPACITY {
            memo.clear();
        }
        memo.insert(key, result);
    }
    result
}

/// Every number in `st`, exactly, with a tag before each optional or variable part.
fn key(st: &Structure) -> Vec<u64> {
    let mut k = Vec::with_capacity(24);
    match st.tracks {
        Tracks::Single { width } => k.extend([0, width.to_bits()]),
        Tracks::Pair { width, gap } => k.extend([1, width.to_bits(), gap.to_bits()]),
    }
    k.extend([
        st.thickness.to_bits(),
        st.etch.factor.to_bits(),
        u64::from(st.etch.inverted),
        st.finish.to_bits(),
    ]);
    match st.mask {
        Some(m) => k.extend([
            1,
            m.thickness.to_bits(),
            m.over_copper.to_bits(),
            m.dk.to_bits(),
        ]),
        None => k.push(0),
    }
    match st.coplanar {
        Some(gap) => k.extend([1, gap.to_bits()]),
        None => k.push(0),
    }
    let mut side = |s: &Side| {
        k.extend([u64::from(s.reference), s.sheets.len() as u64]);
        for sheet in &s.sheets {
            k.extend([sheet.thickness.to_bits(), sheet.dk.to_bits()]);
        }
    };
    side(&st.below);
    side(&st.above);
    k
}
