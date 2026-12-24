//! How the parts of a `brep` refer to each other, before any of its shapes are looked
//! at: every number resolves once, each loop closes, each edge joins two faces that run
//! along it opposite ways, the faces round each vertex make one fan, and each shell is
//! in one piece. This holds for every kind of surface.

use std::collections::{BTreeMap, BTreeSet};

use super::Flaw;
use crate::geometry::{Brep, Edge, EdgeUse};
use crate::issue::Code;

/// Sets that are joined two at a time.
struct Joined(Vec<usize>);

impl Joined {
    fn new(count: usize) -> Joined {
        Joined((0..count).collect())
    }

    fn root(&mut self, mut i: usize) -> usize {
        while self.0[i] != i {
            self.0[i] = self.0[self.0[i]];
            i = self.0[i];
        }
        i
    }

    fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.root(a), self.root(b));
        self.0[a] = b;
    }
}

/// What is wrong with the references of `b`.
pub(crate) fn check(b: &Brep) -> Vec<Flaw> {
    let flaws = numbers(b);
    if flaws.is_empty() { shape(b) } else { flaws }
}

/// Every number is there once, and each edge is used as often as it must be.
fn numbers(b: &Brep) -> Vec<Flaw> {
    let mut flaws = Vec::new();
    let mut wrong = |at: String, why: &str| {
        flaws.push(Flaw::new(Code::GeometryTopology, at, why));
    };
    let mut vertices = BTreeSet::new();
    for (i, v) in b.vertices.iter().enumerate() {
        if !vertices.insert(v.0) {
            wrong(format!("/vertices/{i}/0"), "another vertex has this number");
        }
    }
    let mut uses: BTreeMap<i64, usize> = BTreeMap::new();
    let mut ends = BTreeSet::new();
    for (i, e) in b.edges.iter().enumerate() {
        if uses.insert(e.id, 0).is_some() {
            wrong(format!("/edges/{i}/0"), "another edge has this number");
        }
        let [a, z] = e.vertices;
        ends.extend([a.abs(), z.abs()]);
        // One start and one end, in the order written.
        if (a > 0) == (z > 0) {
            wrong(
                format!("/edges/{i}/1"),
                "an edge needs one start and one end",
            );
        }
        if [a, z].iter().any(|v| !vertices.contains(&v.abs())) {
            wrong(format!("/edges/{i}/1"), "there is no such vertex");
        }
        if e.curve.is_none() && a.abs() != z.abs() {
            wrong(
                format!("/edges/{i}/3"),
                "an edge without a curve must stay at one vertex",
            );
        }
        let [from, to] = [0, 1].map(|k| e.interval.0[k].f64());
        if from >= to {
            wrong(format!("/edges/{i}/2"), "the interval doesn't increase");
        }
    }
    for (i, v) in b.vertices.iter().enumerate() {
        if !ends.contains(&v.0) {
            wrong(format!("/vertices/{i}"), "no edge ends at this vertex");
        }
    }
    for (at, edge) in uses_of(b) {
        match uses.get_mut(&edge.0.abs()) {
            Some(count) => *count += 1,
            None => wrong(format!("{at}/0"), "there is no such edge"),
        }
    }
    for (i, e) in b.edges.iter().enumerate() {
        // A side collapsed to a vertex borders one face only. One without a curve that goes
        // from one vertex to another is told of above, and not again for its two faces.
        let collapsed = e.curve.is_none() && e.vertices[0].abs() == e.vertices[1].abs();
        let wanted = if collapsed { 1 } else { 2 };
        if uses.get(&e.id) != Some(&wanted) {
            wrong(
                format!("/edges/{i}"),
                "the shell is open or doubled at this edge",
            );
        }
    }
    flaws
}

/// Every use of an edge, and the pointer to it.
fn uses_of(b: &Brep) -> impl Iterator<Item = (String, &EdgeUse)> {
    b.shells.iter().enumerate().flat_map(|(s, shell)| {
        shell.1.iter().enumerate().flat_map(move |(f, face)| {
            face.loops.iter().enumerate().flat_map(move |(l, list)| {
                (list.iter().enumerate())
                    .map(move |(u, edge)| (format!("/shells/{s}/1/{f}/3/{l}/{u}"), edge))
            })
        })
    })
}

/// The index of an edge's start vertex, then its end.
pub(crate) fn ends(e: &Edge, vertices: &BTreeMap<i64, usize>) -> [usize; 2] {
    let [a, z] = e.vertices;
    let (start, end) = if a > 0 { (a, z) } else { (z, a) };
    [start, end].map(|v| vertices[&v.abs()])
}

/// The index of each vertex by its number.
pub(crate) fn vertex_numbers(b: &Brep) -> BTreeMap<i64, usize> {
    b.vertices
        .iter()
        .enumerate()
        .map(|(i, v)| (v.0, i))
        .collect()
}

/// The index of each edge by its number.
pub(crate) fn edge_numbers(b: &Brep) -> BTreeMap<i64, usize> {
    b.edges.iter().enumerate().map(|(i, e)| (e.id, i)).collect()
}

/// Loops that close, edges that pair, vertices with one fan and shells in one piece.
fn shape(b: &Brep) -> Vec<Flaw> {
    let mut flaws = Vec::new();
    let mut wrong = |at: String, why: &str| {
        flaws.push(Flaw::new(Code::GeometryTopology, at, why));
    };
    let (vertices, edges) = (vertex_numbers(b), edge_numbers(b));
    let ends: Vec<[usize; 2]> = b.edges.iter().map(|e| ends(e, &vertices)).collect();
    // An edge's two ends as places in the fans; one place where the edge is a point.
    let place = |edge: usize, end: usize| match b.edges[edge].curve {
        Some(_) => 2 * edge + end,
        None => 2 * edge,
    };
    let mut fans = Joined::new(2 * b.edges.len());
    let faces: usize = b.shells.iter().map(|s| s.1.len()).sum();
    let mut pieces = Joined::new(faces);
    // For each edge: which face used it, in which shell, and which way round.
    let mut seen: Vec<Option<(usize, usize, i64)>> = vec![None; b.edges.len()];
    let mut first_of_shell = Vec::new();
    let mut number = 0;
    for (s, shell) in b.shells.iter().enumerate() {
        first_of_shell.push(number);
        for (f, face) in shell.1.iter().enumerate() {
            let way = i64::from(shell.0) * i64::from(face.sign);
            for (l, list) in face.loops.iter().enumerate() {
                for (u, used) in list.iter().enumerate() {
                    let at = format!("/shells/{s}/1/{f}/3/{l}/{u}");
                    let next = &list[(u + 1) % list.len()];
                    let [here, there] = [used, next].map(|e| edges[&e.0.abs()]);
                    // Where this use arrives, and where the next one leaves from.
                    let arrives = usize::from(used.0 > 0);
                    let leaves = usize::from(next.0 < 0);
                    if ends[here][arrives] != ends[there][leaves] {
                        wrong(at.clone(), "the next edge starts at another vertex");
                    }
                    fans.join(place(here, arrives), place(there, leaves));
                    match seen[here] {
                        None => seen[here] = Some((number, s, way * used.0.signum())),
                        Some((other, in_shell, before)) => {
                            if before == way * used.0.signum() {
                                wrong(at.clone(), "both faces run along this edge the same way");
                            }
                            if in_shell != s {
                                wrong(at, "the edge joins two shells");
                            }
                            pieces.join(other, number);
                        }
                    }
                }
            }
            number += 1;
        }
    }
    for (s, shell) in b.shells.iter().enumerate() {
        let first = first_of_shell[s];
        let whole = pieces.root(first);
        if (first..first + shell.1.len()).any(|f| pieces.root(f) != whole) {
            wrong(format!("/shells/{s}"), "the shell is in several pieces");
        }
    }
    let mut fan_at: Vec<Option<usize>> = vec![None; b.vertices.len()];
    let mut split = BTreeSet::new();
    for (edge, at) in ends.iter().enumerate() {
        for (end, vertex) in at.iter().enumerate() {
            let fan = fans.root(place(edge, end));
            if *fan_at[*vertex].get_or_insert(fan) != fan {
                split.insert(*vertex);
            }
        }
    }
    for vertex in split {
        wrong(
            format!("/vertices/{vertex}"),
            "the faces here touch at a point only",
        );
    }
    flaws
}
