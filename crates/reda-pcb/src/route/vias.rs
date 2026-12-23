//! Ranked Via choices for a route changing physical Layer. A 32-Layer board can
//! offer over a billion distinct stacks, so only counts and individual choices
//! are stored. Table order breaks ties within the same amount of excess span.
use super::{Copper, Obstacles, Proposal, Request, Shape, Step};
use reda_model::{LayerSpan, PcbDocument, Uuid, geom::Point};

/// The single Via or stack the Track Tool offers first for a route on `net` changing from
/// Layer `from` to Layer `to`, as Via Type UUIDs in top-to-bottom order; `None` when no
/// Via Type the Net may use joins them.
pub fn first_via(pcb: &PcbDocument, net: Option<Uuid>, from: Uuid, to: Uuid) -> Option<Vec<Uuid>> {
    ViaCandidates::between(pcb, net, from, to).get(0)
}

/// [`first_via`] for Tracks of several `nets` that change Layer together with one Via Type.
pub fn first_shared_via(
    pcb: &PcbDocument,
    nets: &[Uuid],
    from: Uuid,
    to: Uuid,
) -> Option<Vec<Uuid>> {
    ViaCandidates::shared(pcb, nets, from, to).get(0)
}

#[derive(Clone, Debug)]
struct Edge {
    id: Uuid,
    start: usize,
    end: usize,
}

/// Choices with the same first Via and the same final physical Layer.
#[derive(Clone, Debug)]
struct Group {
    first: usize,
    end: usize,
    count: usize,
}

#[derive(Clone, Debug, Default)]
pub struct ViaCandidates {
    edges: Vec<Edge>,
    /// Outgoing edges in Via types table order, indexed by physical Layer.
    outgoing: Vec<Vec<usize>>,
    /// Number of paths from an inner join to each possible final Layer.
    paths: Vec<Vec<usize>>,
    groups: Vec<Group>,
    len: usize,
}

impl ViaCandidates {
    /// Uses the Net's resolved permissions and normalizes the requested Layer pair.
    /// A saved choice has the same type IDs and rank in either routing direction.
    pub fn between(pcb: &PcbDocument, net: Option<Uuid>, from: Uuid, to: Uuid) -> Self {
        Self::of(pcb, from, to, |kind| {
            crate::rules::via_type_allowed(pcb, net, kind)
        })
    }

    /// The choices every one of `nets` may use: a pair's two Vias and a Bundle's are of one
    /// type.
    pub fn shared(pcb: &PcbDocument, nets: &[Uuid], from: Uuid, to: Uuid) -> Self {
        Self::of(pcb, from, to, |kind| {
            (nets.iter()).all(|&net| crate::rules::via_type_allowed(pcb, Some(net), kind))
        })
    }

    fn of(pcb: &PcbDocument, from: Uuid, to: Uuid, allowed: impl Fn(Uuid) -> bool) -> Self {
        let position = |id| pcb.copper_number(id).map(|n| n - 1);
        let (Some(a), Some(b)) = (position(from), position(to)) else {
            return Self::default();
        };
        if a == b {
            return Self::default();
        }
        let edges = pcb
            .stackup()
            .via_types
            .iter()
            .filter(|t| allowed(t.uuid))
            .filter_map(|t| {
                let (a, b) = (position(t.from)?, position(t.to)?);
                (!t.micro || a.abs_diff(b) <= 2).then_some(Edge {
                    id: t.uuid,
                    start: a.min(b),
                    end: a.max(b),
                })
            })
            .collect();
        Self::build(edges, pcb.copper_layers().count(), a.min(b), a.max(b))
    }

    fn build(edges: Vec<Edge>, layers: usize, low: usize, high: usize) -> Self {
        let mut outgoing = vec![Vec::new(); layers];
        for (index, edge) in edges.iter().enumerate() {
            outgoing[edge.start].push(index);
        }
        // End at the first Via that reaches the destination. Each inner join advances
        // the route and has already been counted when visiting shallower positions.
        let mut paths = vec![vec![0; layers]; layers];
        for (end, row) in paths.iter_mut().enumerate().skip(high) {
            row[end] = 1;
        }
        for start in (low + 1..high).rev() {
            let (prefix, following) = paths.split_at_mut(start + 1);
            let row = &mut prefix[start];
            for &edge in &outgoing[start] {
                let next = &following[edges[edge].end - start - 1];
                for (total, ways) in row[high..].iter_mut().zip(&next[high..]) {
                    *total += ways;
                }
            }
        }
        let mut groups = Vec::new();
        for (first, edge) in edges.iter().enumerate() {
            if edge.start > low || edge.end <= low {
                continue;
            }
            for (end, &count) in paths[edge.end].iter().enumerate().skip(high) {
                if count != 0 {
                    groups.push(Group { first, end, count });
                }
            }
        }
        groups.sort_by_key(|g| {
            let first = &edges[g.first];
            let excess = (low - first.start) + (g.end - high);
            (excess, first.end != g.end, g.first)
        });
        let len = groups.iter().map(|g| g.count).sum();
        Self {
            edges,
            outgoing,
            paths,
            groups,
            len,
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The `index`th single Via or stack, in canonical top-to-bottom order. Each
    /// type keeps its own drilling direction independently of this ordering.
    pub fn get(&self, mut index: usize) -> Option<Vec<Uuid>> {
        let group = self.groups.iter().find(|g| {
            if index < g.count {
                true
            } else {
                index -= g.count;
                false
            }
        })?;
        let mut edge = &self.edges[group.first];
        let mut ids = vec![edge.id];
        while edge.end != group.end {
            edge = self.outgoing[edge.end].iter().find_map(|&i| {
                let next = &self.edges[i];
                let count = self.paths[next.end][group.end];
                if index < count {
                    Some(next)
                } else {
                    index -= count;
                    None
                }
            })?;
            ids.push(edge.id);
        }
        Some(ids)
    }

    /// Restore an editor-state choice after type reorder, edits or permission changes.
    pub fn index_of(&self, ids: &[Uuid]) -> Option<usize> {
        let first = *ids.first()?;
        let last = *ids.last()?;
        let end = self.edges.iter().find(|e| e.id == last)?.end;
        let mut index = 0;
        let group = self.groups.iter().find(|g| {
            if self.edges[g.first].id == first && g.end == end {
                true
            } else {
                index += g.count;
                false
            }
        })?;
        let mut at = self.edges[group.first].end;
        for &id in &ids[1..] {
            let next = self.outgoing[at].iter().find_map(|&i| {
                let edge = &self.edges[i];
                let count = self.paths[edge.end][end];
                if edge.id == id && count != 0 {
                    Some(edge)
                } else {
                    index += count;
                    None
                }
            })?;
            at = next.end;
        }
        (at == end).then_some(index)
    }
}

/// Check only lands that the next Track's endpoints could bring back. Restrict
/// the geometry to the restored Layer: the rest of the stack was already checked.
pub(super) fn restored_lands(
    copper: &Copper,
    pcb: &PcbDocument,
    r: &Request,
    steps: &[Step],
    ends: &[(Uuid, Point)],
    path: &[Point],
) -> Vec<(Shape, Obstacles)> {
    let mut out = Vec::new();
    if steps.is_empty() || r.net.is_none() || path.len() < 2 {
        return out;
    }
    let ahead = Shape::chain(path, 0);
    for step in steps {
        let Step::Via(at, members) = step else {
            continue;
        };
        for &member in members {
            if member.unused_layers.is_keep() || !pcb.span_layers(member.span).contains(&r.layer) {
                continue;
            }
            let diameter = member.diameter.on(member.span, r.layer);
            let land = Shape::disc(*at, diameter);
            if !ahead.touches(&land)
                || copper
                    .propose_via(pcb, *at, r.net, member, ends)
                    .has_land(r.layer)
            {
                continue;
            }
            let restored = Proposal::Via {
                at: *at,
                span: LayerSpan {
                    from: r.layer,
                    to: r.layer,
                },
                net: r.net,
                diameter: diameter.into(),
                hole: member.hole,
                omitted: Vec::new(),
            };
            let hits = Obstacles {
                copper: copper.clearance(pcb, &restored, &[]),
                keepouts: crate::keepout::keepouts_hit(pcb, &restored),
                edges: super::edges_hit(pcb, &restored),
            };
            if !hits.is_empty() {
                out.push((land, hits));
            }
        }
    }
    out
}
