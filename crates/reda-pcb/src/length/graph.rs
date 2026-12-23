//! One Net's copper as a graph of centrelines, and the shortest route through it.
//!
//! - **Nodes** are points on a Layer: each Track's ends and the points where other copper
//!   joins it, and each Pad's and Via's centre on every Layer it has copper on.
//! - **Edges** are the pieces of Track between two nodes (their length along the
//!   centreline, an arc's along its curve), a straight line from a Track end inside a Pad
//!   or Via to its centre, and a Via's or plated Pad's height between two of its Layers.
//! - **The shortest route** follows these edges and nothing else where they join the two
//!   ends. Only where no copper joins them does it cross gaps, each between the two nearest
//!   points of two unjoined pieces, as a Ratsnest line would, as Manhattan distance: the
//!   unrouted remainder. It then takes the route with the least left to route, and of those
//!   the shortest, so an unrouted Pad of the Net never makes a shortcut past copper that is
//!   there.
//!
//! A doubled Track or a wiggle inside a Pad is never on the shortest route, so the route
//! removes it.

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

use reda_model::geom::{Nm, Point};
use reda_model::{Track, Uuid};

use super::join::{Centre, dist, f, joins};
use crate::copper::shape::Shape;
use crate::{Copper, Item};

/// How far apart two parameters along a Track may be and still be one point.
pub(super) const SAME_T: f64 = 1e-9;

/// How much longer, in proportion, a straight line to an anchor's centre counts as than the
/// same length of Track, while the shortest route is looked for: where the two are as long,
/// a piece of Track inside a Via, the route runs along the Track, whose Routed Length counts.
/// Far under a nanometre in all.
const OFF_TRACK: f64 = 1e-8;

/// What the graph asks of the board while it is built and walked.
pub(super) trait Costs {
    /// The delay per length of a Track piece on `layer` whose middle is `at`, fs per nm.
    fn track(&self, layer: Uuid, at: Point) -> Option<f64>;
    /// The Layer's default delay per length, fs per nm: what an unrouted stretch uses.
    fn default(&self, layer: Uuid) -> Option<f64>;
    /// The height between two copper Layers of one Via or Pad, nm, and its delay, fs.
    fn span(&self, a: Uuid, b: Uuid) -> Option<(f64, f64)>;
}

/// A Pad or Via of the Net: where its centre is and the Layers it has copper on, in
/// Stackup order.
pub(super) struct Anchor {
    pub item: Item,
    pub at: Point,
    pub layers: Vec<Uuid>,
}

#[derive(Clone, Copy, Debug)]
struct Node {
    at: [f64; 2],
    layer: Uuid,
    /// A point on a Track.
    routed: bool,
}

#[derive(Clone, Copy, Debug)]
struct Edge {
    to: usize,
    length: f64,
    delay: Option<f64>,
    /// The Track the edge runs along.
    track: Option<Uuid>,
    /// The Via or Pad whose height the edge is.
    height: Option<Item>,
}

fn manhattan(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).abs() + (a[1] - b[1]).abs()
}

fn point(p: [f64; 2]) -> Point {
    Point::new(Nm(p[0].round() as i64), Nm(p[1].round() as i64))
}

/// One end of a link while the graph is built.
#[derive(Clone, Copy, Debug)]
enum End {
    /// A point along a Track, by its index and parameter.
    Track(usize, f64),
    /// An anchor's centre on a Layer.
    Anchor(Item, Uuid),
}

struct Piece<'a> {
    track: &'a Track,
    centre: Centre,
    length: f64,
}

/// One Net's copper as a graph.
pub(super) struct Graph {
    nodes: Vec<Node>,
    edges: Vec<Vec<Edge>>,
    /// The connected piece of graph each node is in.
    component: Vec<usize>,
    /// The end of the route in flight that ends on this Net.
    head: Option<[f64; 2]>,
    /// Per node, the nodes of other pieces it is the nearest end of a gap to: for each
    /// two pieces of the graph, the two nodes nearest each other. Worked out on the first
    /// question no copper answers, since it compares every two nodes.
    gaps: OnceCell<Vec<Vec<usize>>>,
    anchors: BTreeMap<Item, Vec<usize>>,
    /// The Tracks with their centreline, by UUID: what [`Route::routed`] adds up.
    tracks: BTreeMap<Uuid, (Uuid, f64, Centre, f64)>,
    /// Anchor copper by item and Layer, to tell what lies inside a Pad.
    shapes: BTreeMap<(Item, Uuid), Shape>,
}

/// The shortest route between two sets of anchors.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Route {
    /// Signal Length, nm: along the centrelines, the straight lines to the anchors'
    /// centres, the heights and the unrouted remainder.
    pub signal: f64,
    /// The delay of all of it, fs; `None` where a speed is unknown.
    pub delay: Option<f64>,
    /// The Tracks as placed that the route runs along, nm, with the doubled Tracks and
    /// those inside its Pads that it removes.
    pub routed: f64,
    /// The unrouted remainder, nm.
    pub unrouted: f64,
    /// The Tracks the route runs along.
    pub tracks: BTreeSet<Uuid>,
    /// The Vias and Pads the route changes Layer through.
    pub heights: BTreeSet<Item>,
}

impl Graph {
    pub(super) fn build(
        copper: &Copper,
        tracks: &[&Track],
        anchors: &[Anchor],
        head: Option<[f64; 2]>,
        costs: &dyn Costs,
    ) -> Graph {
        let pieces: Vec<Piece> = tracks
            .iter()
            .map(|t| Piece {
                track: t,
                centre: Centre::of(&t.geometry),
                length: t.geometry.length(),
            })
            .collect();
        let index: BTreeMap<Uuid, usize> = pieces
            .iter()
            .enumerate()
            .map(|(i, p)| (p.track.uuid, i))
            .collect();
        let mut splits: Vec<Vec<f64>> = vec![vec![0.0, 1.0]; pieces.len()];
        let mut links: Vec<(End, End, f64)> = Vec::new();

        // Track to Track: an end on another Track's copper joins it where it is nearest;
        // straight centrelines that cross join there.
        for (i, a) in pieces.iter().enumerate() {
            for other in copper.contacts(Item::Track { uuid: a.track.uuid }) {
                let Item::Track { uuid } = other else {
                    continue;
                };
                let Some(&j) = index.get(&uuid) else { continue };
                if j <= i || pieces[j].track.layer != a.track.layer {
                    continue;
                }
                let b = &pieces[j];
                let (wa, wb) = (a.track.width.0 as f64, b.track.width.0 as f64);
                for join in joins(&a.centre, wa, &b.centre, wb) {
                    splits[i].push(join.a);
                    splits[j].push(join.b);
                    links.push((End::Track(i, join.a), End::Track(j, join.b), join.length));
                }
            }
        }

        // Track to anchor: a Track end on the anchor's copper joins its centre in a
        // straight line; a Track that runs across the anchor joins it where it passes
        // nearest the centre.
        let mut shapes = BTreeMap::new();
        for anchor in anchors {
            let centre = f(anchor.at);
            let pieces_of: BTreeMap<Uuid, &Shape> =
                copper.item_pieces(anchor.item).into_iter().collect();
            for (layer, shape) in &pieces_of {
                shapes.insert((anchor.item, *layer), (*shape).clone());
            }
            for other in copper.contacts(anchor.item) {
                match other {
                    Item::Track { uuid } => {
                        let Some(&i) = index.get(&uuid) else { continue };
                        let piece = &pieces[i];
                        let layer = piece.track.layer;
                        let Some(shape) = pieces_of.get(&layer) else {
                            continue;
                        };
                        let mut joined = false;
                        for t in [0.0, 1.0] {
                            let p = piece.centre.at(t);
                            if shape.touches(&Shape::disc(point(p), piece.track.width)) {
                                links.push((
                                    End::Track(i, t),
                                    End::Anchor(anchor.item, layer),
                                    dist(p, centre),
                                ));
                                joined = true;
                            }
                        }
                        if !joined {
                            let (s, d) = piece.centre.nearest(centre);
                            splits[i].push(s);
                            links.push((End::Track(i, s), End::Anchor(anchor.item, layer), d));
                        }
                    }
                    other => {
                        let Some(b) = anchors.iter().find(|b| b.item == other) else {
                            continue;
                        };
                        if other < anchor.item {
                            continue;
                        }
                        for layer in anchor.layers.iter().filter(|l| b.layers.contains(l)) {
                            links.push((
                                End::Anchor(anchor.item, *layer),
                                End::Anchor(b.item, *layer),
                                dist(centre, f(b.at)),
                            ));
                        }
                    }
                }
            }
        }

        let mut graph = Graph {
            nodes: Vec::new(),
            edges: Vec::new(),
            component: Vec::new(),
            head,
            gaps: OnceCell::new(),
            anchors: BTreeMap::new(),
            tracks: BTreeMap::new(),
            shapes,
        };
        // The pieces of each Track between its split points.
        let mut params: Vec<Vec<(f64, usize)>> = Vec::with_capacity(pieces.len());
        for (i, piece) in pieces.iter().enumerate() {
            let mut ts = std::mem::take(&mut splits[i]);
            ts.sort_by(f64::total_cmp);
            ts.dedup_by(|a, b| (*a - *b).abs() <= SAME_T);
            let layer = piece.track.layer;
            let nodes: Vec<(f64, usize)> = ts
                .iter()
                .map(|&t| (t, graph.node(piece.centre.at(t), layer, true)))
                .collect();
            for w in nodes.windows(2) {
                let [(t0, a), (t1, b)] = [w[0], w[1]];
                let length = (t1 - t0) * piece.length;
                let middle = point(piece.centre.at((t0 + t1) / 2.0));
                let delay = costs.track(layer, middle).map(|s| s * length);
                graph.edge(a, b, length, delay, Some(piece.track.uuid));
            }
            graph.tracks.insert(
                piece.track.uuid,
                (
                    layer,
                    piece.track.width.0 as f64,
                    piece.centre,
                    piece.length,
                ),
            );
            params.push(nodes);
        }
        // Each anchor's centre on its Layers, joined by its heights.
        for anchor in anchors {
            let nodes: Vec<usize> = anchor
                .layers
                .iter()
                .map(|l| graph.node(f(anchor.at), *l, false))
                .collect();
            for (w, layers) in nodes.windows(2).zip(anchor.layers.windows(2)) {
                if let Some((length, delay)) = costs.span(layers[0], layers[1]) {
                    graph.edge_through(w[0], w[1], length, Some(delay), anchor.item);
                }
            }
            graph.anchors.insert(anchor.item, nodes);
        }
        let resolve = |graph: &Graph, end: End| -> Option<usize> {
            match end {
                End::Track(i, t) => params[i]
                    .iter()
                    .min_by(|a, b| (a.0 - t).abs().total_cmp(&(b.0 - t).abs()))
                    .map(|(_, n)| *n),
                End::Anchor(item, layer) => {
                    let a = anchors.iter().position(|a| a.item == item)?;
                    let k = anchors[a].layers.iter().position(|l| *l == layer)?;
                    graph.anchors.get(&item).map(|nodes| nodes[k])
                }
            }
        };
        for (a, b, length) in links {
            let (Some(x), Some(y)) = (resolve(&graph, a), resolve(&graph, b)) else {
                continue;
            };
            if x == y {
                continue;
            }
            let layer = graph.nodes[x].layer;
            let mid = point([
                (graph.nodes[x].at[0] + graph.nodes[y].at[0]) / 2.0,
                (graph.nodes[x].at[1] + graph.nodes[y].at[1]) / 2.0,
            ]);
            let delay = costs.track(layer, mid).map(|s| s * length);
            graph.edge(x, y, length, delay, None);
        }
        graph.find_components();
        graph
    }

    fn node(&mut self, at: [f64; 2], layer: Uuid, routed: bool) -> usize {
        self.nodes.push(Node { at, layer, routed });
        self.edges.push(Vec::new());
        self.nodes.len() - 1
    }

    fn edge(&mut self, a: usize, b: usize, length: f64, delay: Option<f64>, track: Option<Uuid>) {
        for (x, y) in [(a, b), (b, a)] {
            self.edges[x].push(Edge {
                to: y,
                length,
                delay,
                track,
                height: None,
            });
        }
    }

    /// An edge up or down `item`'s height between two of its Layers.
    fn edge_through(&mut self, a: usize, b: usize, length: f64, delay: Option<f64>, item: Item) {
        for (x, y) in [(a, b), (b, a)] {
            self.edges[x].push(Edge {
                to: y,
                length,
                delay,
                track: None,
                height: Some(item),
            });
        }
    }

    /// Splits the graph into its pieces.
    fn find_components(&mut self) {
        let mut component = vec![usize::MAX; self.nodes.len()];
        let mut count = 0;
        for start in 0..self.nodes.len() {
            if component[start] != usize::MAX {
                continue;
            }
            let mut todo = vec![start];
            component[start] = count;
            while let Some(n) = todo.pop() {
                for e in &self.edges[n] {
                    if component[e.to] == usize::MAX {
                        component[e.to] = count;
                        todo.push(e.to);
                    }
                }
            }
            count += 1;
        }
        self.component = component;
    }

    /// Joins each two pieces of the graph by a gap. With a route's head, a gap from the
    /// piece it ends leaves from the head.
    fn find_gaps(&self) -> Vec<Vec<usize>> {
        let component = &self.component;
        // For each two pieces, the pair of nodes nearest each other (the lowest indices on
        // a tie): where the unrouted remainder is measured, as a Ratsnest line would join
        // them, so the copper routed so far stays on the route.
        let mut nearest: BTreeMap<(usize, usize), (f64, usize, usize)> = BTreeMap::new();
        for u in 0..self.nodes.len() {
            for v in u + 1..self.nodes.len() {
                let (cu, cv) = (component[u], component[v]);
                if cu == cv {
                    continue;
                }
                let d = manhattan(self.nodes[u].at, self.nodes[v].at);
                let key = (cu.min(cv), cu.max(cv));
                let slot = nearest.entry(key).or_insert((f64::INFINITY, u, v));
                if d < slot.0 {
                    *slot = (d, u, v);
                }
            }
        }
        // A route in flight: its piece's gaps leave from its end, the distance left.
        let at_head = self.head.and_then(|h| {
            (0..self.nodes.len())
                .find(|&n| self.nodes[n].routed && manhattan(self.nodes[n].at, h) < 1.0)
        });
        if let Some(h) = at_head {
            let ch = component[h];
            for (v, &cv) in component.iter().enumerate() {
                if cv == ch {
                    continue;
                }
                let key = (ch.min(cv), ch.max(cv));
                let d = manhattan(self.nodes[h].at, self.nodes[v].at);
                let slot = nearest.entry(key).or_insert((f64::INFINITY, h, v));
                let from_head = slot.1 == h || slot.2 == h;
                if !from_head || d < slot.0 {
                    *slot = (d, h.min(v), h.max(v));
                }
            }
        }
        let mut gaps = vec![Vec::new(); self.nodes.len()];
        for (_, u, v) in nearest.into_values() {
            gaps[u].push(v);
            gaps[v].push(u);
        }
        gaps
    }

    /// The shortest route from any of `from` to any of `to`, along copper where copper
    /// joins them. Where none does, the route with the least Manhattan distance left to
    /// route, then the shortest: it crosses each gap between two unjoined pieces between
    /// their two nearest points, at the default speed of the Layer of the routed end
    /// beside it. `None` when either side has no copper here.
    pub(super) fn route(&self, from: &[Item], to: &[Item], costs: &dyn Costs) -> Option<Route> {
        let nodes_of = |items: &[Item]| -> Vec<usize> {
            items
                .iter()
                .filter_map(|i| self.anchors.get(i))
                .flatten()
                .copied()
                .collect()
        };
        let (sources, targets) = (nodes_of(from), nodes_of(to));
        if sources.is_empty() || targets.is_empty() {
            return None;
        }
        let target: BTreeSet<usize> = targets.iter().copied().collect();
        let ends: BTreeSet<usize> = targets.iter().map(|&t| self.component[t]).collect();
        let joined = sources.iter().any(|&s| ends.contains(&self.component[s]));
        let gaps: Option<&Vec<Vec<usize>>> =
            (!joined).then(|| self.gaps.get_or_init(|| self.find_gaps()));
        let n = self.nodes.len();
        // How far each node is: the unrouted part first, then the whole length.
        let further = |a: (f64, f64), b: (f64, f64)| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1));
        const UNREACHED: (f64, f64) = (f64::INFINITY, f64::INFINITY);
        let mut best = vec![UNREACHED; n];
        // How each node was reached: the node before it and the step taken.
        let mut came: Vec<Option<(usize, Step)>> = vec![None; n];
        let mut done = vec![false; n];
        for &s in &sources {
            best[s] = (0.0, 0.0);
        }
        let reached = loop {
            let Some(u) = (0..n)
                .filter(|&i| !done[i] && best[i].1.is_finite())
                .min_by(|&a, &b| further(best[a], best[b]).then(a.cmp(&b)))
            else {
                break None;
            };
            if target.contains(&u) {
                break Some(u);
            }
            done[u] = true;
            for (k, e) in self.edges[u].iter().enumerate() {
                let line = e.track.is_none() && e.height.is_none();
                let more = if line { OFF_TRACK * e.length } else { 0.0 };
                let d = (best[u].0, best[u].1 + e.length + more);
                if further(d, best[e.to]).is_lt() {
                    best[e.to] = d;
                    came[e.to] = Some((u, Step::Edge(k)));
                }
            }
            for &v in gaps.iter().flat_map(|g| &g[u]) {
                let gap = manhattan(self.nodes[u].at, self.nodes[v].at);
                let d = (best[u].0 + gap, best[u].1 + gap);
                if further(d, best[v]).is_lt() {
                    best[v] = d;
                    came[v] = Some((u, Step::Gap));
                }
            }
        }?;
        let mut route = Route {
            delay: Some(0.0),
            ..Route::default()
        };
        let mut used: BTreeSet<Uuid> = BTreeSet::new();
        let mut at = reached;
        while let Some((before, step)) = came[at] {
            let delay = match step {
                Step::Edge(k) => {
                    let e = self.edges[before][k];
                    route.signal += e.length;
                    if let Some(track) = e.track {
                        route.routed += e.length;
                        used.insert(track);
                    }
                    route.heights.extend(e.height);
                    e.delay
                }
                Step::Gap => {
                    let length = manhattan(self.nodes[before].at, self.nodes[at].at);
                    route.signal += length;
                    route.unrouted += length;
                    self.gap_speed(before, at, costs).map(|s| s * length)
                }
            };
            route.delay = route.delay.zip(delay).map(|(a, b)| a + b);
            at = before;
        }
        route.routed += self.removed(&used, from, to);
        route.tracks = used;
        Some(route)
    }

    /// The default speed across a gap between nodes `a` and `b`: the Layer's of the
    /// routed end, or the mean of the two where both or neither are routed.
    fn gap_speed(&self, a: usize, b: usize, costs: &dyn Costs) -> Option<f64> {
        let (na, nb) = (self.nodes[a], self.nodes[b]);
        let ends: Vec<Node> = match (na.routed, nb.routed) {
            (true, false) => vec![na],
            (false, true) => vec![nb],
            _ => vec![na, nb],
        };
        let speeds: Option<Vec<f64>> = ends.iter().map(|n| costs.default(n.layer)).collect();
        speeds.map(|s| s.iter().sum::<f64>() / s.len() as f64)
    }

    /// The length, as placed, of the Tracks the route leaves out but lies over: each Track
    /// it does not run along whose ends and middle all lie on Tracks it runs along (a
    /// doubled Track) or inside one of its end Pads (a wiggle inside a Pad).
    fn removed(&self, used: &BTreeSet<Uuid>, from: &[Item], to: &[Item]) -> f64 {
        let ends: Vec<(&Shape, Uuid)> = from
            .iter()
            .chain(to)
            .flat_map(|item| {
                self.shapes
                    .iter()
                    .filter(move |((i, _), _)| i == item)
                    .map(|((_, layer), shape)| (shape, *layer))
            })
            .collect();
        let mut extra = 0.0;
        for (uuid, (layer, width, centre, length)) in &self.tracks {
            if used.contains(uuid) {
                continue;
            }
            let covered = |p: [f64; 2]| {
                let on_used = used.iter().any(|u| {
                    let (l, w, c, _) = &self.tracks[u];
                    l == layer && c.nearest(p).1 <= (w + width) / 2.0
                });
                on_used
                    || ends
                        .iter()
                        .any(|(shape, l)| l == layer && shape.contains(point(p)))
            };
            if [0.0, 0.5, 1.0].into_iter().all(|t| covered(centre.at(t))) {
                extra += length;
            }
        }
        extra
    }
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Edge(usize),
    Gap,
}
