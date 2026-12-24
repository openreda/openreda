//! How deep one solid goes into another.

use std::collections::BinaryHeap;

use super::Free;
use super::measure::{Bit, Open, Parts, Probe};
use super::placed::Affine;
use crate::brep::curve::{V, add, distance, length, times};
use crate::rigid::cross;

/// A place in the material of something.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Deep {
    pub at: V,
    /// How far it is from the surface, in nm.
    pub depth: f64,
}

/// A place whose side is known, and with it that of everything nearer to it than `far`.
#[derive(Clone, Copy)]
struct Sided {
    at: V,
    far: f64,
    inside: bool,
}

/// A part of a surface that may go deeper than what was found.
struct Lead<'a> {
    bit: Bit<'a>,
    /// Whether its own middle was looked at.
    is_known: bool,
    sided: Option<Sided>,
}

impl Free {
    /// The deepest place found of this solid's surface, brought by `at` into the coordinates
    /// of `other`, in the material of `other`; `None` when none is over `least` nm deep. A
    /// place that is given is surely there. Up to `places` places are looked at, those that
    /// may be deepest first, so one that is hard to find may be missed.
    pub fn deepest_in<'a>(
        &'a self,
        at: &'a Affine,
        other: &Free,
        least: f64,
        places: usize,
    ) -> Option<Deep> {
        let parts = Parts::new(self);
        let probe = Probe::new(other);
        let [low, high] = other.span;
        // No deeper than half the thinnest way through the box around it.
        let thin = (0..3)
            .map(|i| high[i] - low[i])
            .fold(f64::INFINITY, f64::min)
            / 2.0;
        let mut best: Option<Deep> = None;
        let mut heap = BinaryHeap::new();
        // Each part first by the box alone, and by the solid itself once it leads.
        let wait = |bits: Vec<Bit<'a>>, sided: Option<Sided>, heap: &mut BinaryHeap<_>| {
            for bit in bits {
                let bit = bit.placed(Some(at));
                let side = (0..3)
                    .map(|i| (bit.at[i] - low[i]).min(high[i] - bit.at[i]))
                    .fold(f64::INFINITY, f64::min);
                let rank = (side + bit.radius()).min(thin);
                if rank > least {
                    let is_known = false;
                    let of = Lead {
                        bit,
                        is_known,
                        sided,
                    };
                    heap.push(Open { rank, of });
                }
            }
        };
        wait(parts.all(), None, &mut heap);
        let mut looked = 0;
        while let Some(Open { rank, of: lead }) = heap.pop() {
            let known = best.map_or(least, |b| b.depth);
            // A twentieth more is no news.
            if rank <= known * 1.05 || looked >= places || parts.is_spent() {
                break;
            }
            let bit = lead.bit;
            if lead.is_known {
                wait(parts.halves(&bit, None), lead.sided, &mut heap);
                continue;
            }
            looked += 1;
            let far = probe.distance(bit.at);
            let same = lead.sided.filter(|s| distance(s.at, bit.at) < s.far);
            // Which side it is on takes longest, and matters only where it could be deepest.
            let inside = match same {
                Some(s) => Some(s.inside),
                None if far > known => other.contains(bit.at),
                None => None,
            };
            if inside == Some(true) && far > known && parts.is_real(&bit) {
                best = Some(Deep {
                    at: bit.at,
                    depth: far,
                });
            }
            let depth = if inside == Some(false) { -far } else { far };
            let sided = inside.map(|inside| Sided {
                at: bit.at,
                far,
                inside,
            });
            heap.push(Open {
                rank: rank.min(depth + bit.radius()),
                of: Lead {
                    bit,
                    is_known: true,
                    sided: sided.or(lead.sided),
                },
            });
        }
        best
    }

    /// How deep a corner of this solid, brought by `at` into the coordinates of `other`, is
    /// in `other`: when no surface goes through another, that tells whether it is in it.
    pub fn corner_in(&self, at: &Affine, other: &Free, least: f64) -> Option<Deep> {
        let at = at.apply(*self.vertices.first()?);
        let depth = other.distance(at);
        (depth > least && other.contains(at) == Some(true)).then_some(Deep { at, depth })
    }

    /// A place just under this solid's surface, brought by `at` into the coordinates of
    /// `other`, that is over `least` nm deep in both: for two whose surfaces are the same.
    pub fn both_under(&self, at: &Affine, other: &Free, least: f64) -> Option<Deep> {
        let parts = Parts::new(self);
        parts.all().iter().take(100).find_map(|bit| {
            let n = cross(bit.ways[0], bit.ways[1]);
            let long = length(n);
            [2.0, -2.0]
                .into_iter()
                .filter(|_| long > 0.0)
                .find_map(|by| {
                    let own = add(bit.at, times(n, by * least / long));
                    let there = at.apply(own);
                    let depth = self.distance(own).min(other.distance(there));
                    let inside = depth > least
                        && self.contains(own) == Some(true)
                        && other.contains(there) == Some(true);
                    inside.then_some(Deep { at: there, depth })
                })
        })
    }

    /// How many parts its surface has before any is cut: how long a look into it takes.
    pub fn size(&self) -> usize {
        Parts::new(self).all().len()
    }
}
