//! Texture recipes and their reference evaluator:
//! whole numbers only, so every
//! machine gets the same value at the same point. The 3D view evaluates the same nodes on
//! the GPU and is held to this.

use serde::Deserialize;
use serde_json::Value;

use crate::package::Package;
use crate::resource;

/// One, in the recipe's own numbers.
pub const UNIT: i64 = 1_000_000;
/// The largest whole number a package holds.
const LARGEST: i128 = 9_007_199_254_740_991;

/// Which coordinates a recipe is evaluated in, all in nm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Space {
    /// Along the surface: its chart, and 0.
    Surface,
    /// The solid's own.
    Object,
    /// The solid's own, the first axis along the grain.
    Directional,
}

/// One step of a recipe. A step refers to earlier ones by their place in the list.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "op", rename_all = "camelCase")]
pub enum Node {
    Constant {
        value: i64,
    },
    Axis {
        axis: usize,
    },
    Add {
        a: usize,
        b: usize,
    },
    Multiply {
        a: usize,
        b: usize,
    },
    Mix {
        a: usize,
        b: usize,
        mask: usize,
    },
    Gradient {
        a: usize,
        low: i64,
        high: i64,
    },
    #[serde(rename = "noise1", alias = "grain1")]
    Noise {
        xyz: [usize; 3],
        spacing: [i64; 3],
        seed: u32,
    },
}

/// The steps whose values vary the finish; what none varies stays as the material has it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Outputs {
    pub base: Option<[usize; 3]>,
    pub rough: Option<usize>,
    pub metal: Option<usize>,
    pub mask: Option<usize>,
    pub height: Option<usize>,
}

/// A checked recipe.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Recipe {
    pub space: Space,
    pub origin: [i64; 3],
    /// Its frame's rows, in millionths.
    pub axes: [[i64; 3]; 3],
    pub nodes: Vec<Node>,
    pub outputs: Outputs,
}

/// Why a recipe has no value at a point.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutOfRange {
    pub node: usize,
}

impl Recipe {
    /// The recipe `bytes` holds, or the first thing wrong with it.
    pub fn from_bytes(bytes: &[u8]) -> Result<Recipe, String> {
        let value: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if let Some((_, path, why)) = resource::recipe(bytes, &value).into_iter().next() {
            return Err(format!("{path}: {why}"));
        }
        serde_json::from_value(value).map_err(|e| e.to_string())
    }

    /// Every node's value at `point` (nm, in the recipe's space), in order.
    pub fn evaluate(&self, point: [i64; 3]) -> Result<Vec<i64>, OutOfRange> {
        let from: [i128; 3] =
            std::array::from_fn(|i| i128::from(point[i]) - i128::from(self.origin[i]));
        let at = |axis: usize| {
            let row = self.axes[axis];
            let sum: i128 = (0..3).map(|i| i128::from(row[i]) * from[i]).sum();
            rounded(sum, UNIT.into())
        };
        let unit = i128::from(UNIT);
        let mut out: Vec<i64> = Vec::with_capacity(self.nodes.len());
        for (node, step) in self.nodes.iter().enumerate() {
            let read = |i: usize| i128::from(out[i]);
            let value = match step {
                Node::Constant { value } => i128::from(*value),
                Node::Axis { axis } => at(*axis),
                Node::Add { a, b } => read(*a) + read(*b),
                Node::Multiply { a, b } => rounded(read(*a) * read(*b), unit),
                Node::Mix { a, b, mask } => mix(read(*a), read(*b), read(*mask)),
                Node::Gradient { a, low, high } => {
                    let (low, high) = (i128::from(*low), i128::from(*high));
                    rounded((read(*a) - low) * unit, high - low).clamp(0, unit)
                }
                Node::Noise { xyz, spacing, seed } => noise(xyz.map(read), spacing, *seed),
            };
            if value.abs() > LARGEST {
                return Err(OutOfRange { node });
            }
            out.push(value as i64);
        }
        Ok(out)
    }
}

/// `a / b` to the nearest whole number, a half to the even one; `b` is above zero.
fn rounded(a: i128, b: i128) -> i128 {
    let (whole, rest) = (a.div_euclid(b), a.rem_euclid(b));
    match (2 * rest).cmp(&b) {
        std::cmp::Ordering::Less => whole,
        std::cmp::Ordering::Greater => whole + 1,
        std::cmp::Ordering::Equal => whole + whole.rem_euclid(2),
    }
}

fn mix(a: i128, b: i128, mask: i128) -> i128 {
    let unit = i128::from(UNIT);
    a + rounded((b - a) * mask.clamp(0, unit), unit)
}

/// Value noise: the hashes at the eight corners of the lattice cell, joined smoothly.
fn noise(at: [i128; 3], spacing: &[i64; 3], seed: u32) -> i128 {
    let unit = i128::from(UNIT);
    let cell: [i128; 3] = std::array::from_fn(|i| at[i].div_euclid(spacing[i].into()));
    let weight: [i128; 3] = std::array::from_fn(|i| {
        let spacing = i128::from(spacing[i]);
        let t = rounded(at[i].rem_euclid(spacing) * unit, spacing);
        rounded(t * t * (3 * unit - 2 * t), unit * unit)
    });
    let corner = |k: usize| {
        let mut hash = seed;
        for (i, cell) in cell.iter().enumerate() {
            hash ^= (cell + (k >> i & 1) as i128) as u32;
            hash = hash.wrapping_mul(16_777_619);
        }
        hash = (hash ^ hash >> 16).wrapping_mul(2_246_822_519);
        hash ^= hash >> 13;
        rounded(i128::from(hash) * unit, u32::MAX.into())
    };
    let along = |k: usize| mix(corner(k), corner(k + 1), weight[0]);
    let across = |k: usize| mix(along(k), along(k + 2), weight[1]);
    mix(across(0), across(4), weight[2])
}

impl Package {
    /// The recipe with the digest `resource`; `None` for a picture or one that isn't there.
    pub fn recipe(&self, resource: &str) -> Option<Recipe> {
        let listed = (self.manifest.resources.iter()).find(|r| r.hash == resource)?;
        let bytes = self.files.resources.get(resource)?;
        (listed.mime == resource::RECIPE).then(|| Recipe::from_bytes(bytes).ok())?
    }

    /// The bytes of the picture with the digest `resource`.
    pub fn picture(&self, resource: &str) -> Option<&[u8]> {
        let listed = (self.manifest.resources.iter()).find(|r| r.hash == resource)?;
        let bytes = self.files.resources.get(resource)?;
        (listed.mime == resource::PNG).then_some(bytes)
    }
}
