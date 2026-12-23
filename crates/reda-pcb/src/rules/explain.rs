//! Explaining the rules: which records apply to an object and why
//! (`pcb.rules.applicable`), and which objects a record or Net Class affects
//! (`pcb.rules.affected`). Both read [`super::resolve`], so they agree with DRC.
//!
//! Copper is explained kind by kind, leaving out `component_height`, which limits
//! Components rather than copper; a Component is explained by that kind alone
//! ([`applicable_components`]), with its height and every limit on it from
//! [`crate::height`].

use reda_model::geom::{Nm, Point};
use reda_model::{
    DesignRule, DrcCheck, PadRef, PcbDocument, RuleField, RuleKind, RuleValue, Severity, Uuid,
};
use schemars::JsonSchema;
use serde::Serialize;

use super::place::Areas;
use super::{resolve_in, resolve_pair_in};

/// The DRC check that reports a kind's limits; `None` for kinds that shape outputs or
/// fills.
pub fn check_of(kind: RuleKind) -> Option<DrcCheck> {
    match kind {
        RuleKind::Clearance => Some(DrcCheck::Clearance),
        RuleKind::TrackWidth => Some(DrcCheck::TrackWidth),
        RuleKind::ViaSize => Some(DrcCheck::ViaSize),
        RuleKind::ViaSpan => Some(DrcCheck::ViaSpan),
        RuleKind::MicroviaSize => Some(DrcCheck::MicroviaSize),
        RuleKind::Teardrop => None,
        RuleKind::SilkWidth => Some(DrcCheck::SilkWidth),
        RuleKind::SilkTextHeight => Some(DrcCheck::SilkTextHeight),

        RuleKind::HoleSize => Some(DrcCheck::HoleSize),
        RuleKind::AnnularRing => Some(DrcCheck::AnnularRing),
        RuleKind::HoleToHole => Some(DrcCheck::HoleToHole),
        RuleKind::EdgeClearance => Some(DrcCheck::EdgeClearance),
        RuleKind::SilkToEdge => Some(DrcCheck::SilkToEdge),
        RuleKind::SilkToMask => Some(DrcCheck::SilkToMask),
        RuleKind::CourtyardClearance => Some(DrcCheck::CourtyardOverlap),
        RuleKind::Dangling => Some(DrcCheck::Dangling),
        RuleKind::MicroSegment => Some(DrcCheck::MicroSegment),
        RuleKind::DeadCopper => Some(DrcCheck::DeadCopper),
        RuleKind::ZoneConnection | RuleKind::MaskExpansion | RuleKind::PasteExpansion => None,
        RuleKind::ComponentHeight => Some(DrcCheck::ComponentHeight),
        RuleKind::DiffPair => Some(DrcCheck::DiffPairUncoupled),
        RuleKind::Length => Some(DrcCheck::Length),
        RuleKind::ReturnPath => Some(DrcCheck::ReturnPath),
        RuleKind::AcuteAngle => Some(DrcCheck::AcuteAngle),
        RuleKind::ViaCount => Some(DrcCheck::ViaCount),
    }
}

/// A value that applies, and the record it comes from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Winner {
    /// Which value, such as `diameter.min`.
    pub field: String,
    pub value: RuleValue,
    pub rule: Uuid,
    /// The record's Net Class; left out for the board-wide record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_class: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layers: Option<reda_model::RuleLayers>,
    /// The record's Rule Area; left out for a record that names none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<Uuid>,
}

/// A record that sets values another record wins, or a disabled record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Loser {
    pub rule: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_class: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layers: Option<reda_model::RuleLayers>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<Uuid>,
    /// The values it sets that lost; empty for a disabled record.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fields: Vec<String>,
}

/// One kind's records as they apply to one object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ObjectRules {
    /// The winning values, in field order.
    pub values: Vec<Winner>,
    /// Enabled records that set a value another record wins.
    pub losers: Vec<Loser>,
    /// Disabled records on the object's Net Classes, and a disabled board-wide record.
    pub disabled: Vec<Loser>,
    /// For `via_span`: the Via types the object's Net may use, from the first enabled Net
    /// Class record that has the list; left out without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed: Option<AllowedTypes>,
    /// For `component_height` on a Component: its height and every limit on it, the one
    /// it breaks marked.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<crate::height::Explained>,
}

/// A `via_span` record's `allowed` list that applies.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct AllowedTypes {
    /// The Via types allowed; empty allows every type.
    pub via_types: Vec<Uuid>,
    pub rule: Uuid,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_class: Option<Uuid>,
}

/// Which of two objects' values applies between them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Between {
    pub field: String,
    pub value: RuleValue,
    pub rule: Uuid,
    /// The object whose value applied: 0 or 1. Equal values name the first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_class_pair: Option<[Uuid; 2]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layers: Option<reda_model::RuleLayers>,
    /// The record's Rule Area, where both objects' facing copper is inside it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area: Option<Uuid>,
}

/// One kind of rule as it applies to the objects.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct KindRules {
    pub kind: RuleKind,
    /// Present when this kind resolves differently across the selected copper Layers.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<Uuid>,
    /// Present when this kind resolves differently on the parts of copper that crosses a
    /// Rule Area's edge: the parts it is about, as indices into the result's `parts`. Left
    /// out when it resolves the same on every part, so it is reported once.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<usize>,
    /// The severity of the DRC check that reports it; left out for kinds that shape
    /// outputs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<Severity>,
    /// One entry per object, in the order given.
    pub objects: Vec<ObjectRules>,
    /// For two objects and a kind that applies between them (`clearance`,
    /// `hole_to_hole`): the larger value, which applies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub between: Option<Between>,
    /// Plated hole clearances that apply to the selected pair on these Layers.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub between_holes: Vec<Between>,
}

/// The rules for copper on each of the Nets `nets` (one or two), kind by kind, outside
/// every Rule Area.
pub fn applicable(pcb: &PcbDocument, nets: &[Option<Uuid>]) -> Vec<KindRules> {
    let outside = vec![Vec::new(); nets.len()];
    applicable_on(pcb, nets, &vec![None; nets.len()], &outside, true, &[])
}

/// The kinds a record may scope to a Rule Area.
fn area_kinds() -> Vec<RuleKind> {
    RuleKind::ALL
        .into_iter()
        .filter(|k| k.accepts_area())
        .collect()
}

/// Where selected copper is, for the Rule Areas it lies in.
enum Place {
    /// A Track's path.
    Path(Vec<Point>),
    /// A Via's or Pad's centre.
    Centre(Point),
    /// A Zone's outline.
    Zone(Uuid),
    /// A Net: explained outside every area.
    Nowhere,
}

/// Selected copper and the Layers where it is measured.
pub struct Measured {
    hole_field: Option<RuleField>,
    /// For a Via, the size kind of its drilling method: `via_size` or `microvia_size`.
    via_size: Option<RuleKind>,
    place: Place,
    pub net: Option<Uuid>,
    pub layers: Vec<Uuid>,
}

impl Measured {
    pub fn object(pcb: &PcbDocument, id: Uuid) -> Option<Self> {
        if let Some(t) = pcb.track(id) {
            let points = match t.geometry {
                reda_model::TrackGeometry::Line { from, to } => vec![from, to],
                reda_model::TrackGeometry::Arc { from, to, sweep } => {
                    crate::copper::shape::arc_points(from, to, sweep)
                }
            };
            return Some(Self {
                net: t.net,
                hole_field: None,
                via_size: None,
                place: Place::Path(points),
                layers: vec![t.layer],
            });
        }
        if let Some(z) = pcb.zone(id) {
            return Some(Self {
                net: z.net,
                hole_field: None,
                via_size: None,
                place: Place::Zone(z.uuid),
                layers: vec![z.layer],
            });
        }
        if let Some(v) = pcb.via(id) {
            let stack = pcb.stackup();
            let micro = stack
                .type_for_span(v.span)
                .unwrap_or_else(|| stack.through_type())
                .micro;
            return Some(Self {
                net: v.net,
                hole_field: Some(RuleField::HoleVia),
                via_size: Some(match micro {
                    true => RuleKind::MicroviaSize,
                    false => RuleKind::ViaSize,
                }),
                place: Place::Centre(v.at),
                layers: pcb.span_layers(v.span),
            });
        }
        if let Some(p) = pcb.free_pad(id) {
            return Some(Self::pad(pcb, &crate::placed::placed_free_pad(p)));
        }
        pcb.net(id).map(|n| Self {
            net: Some(n.uuid),
            hole_field: None,
            via_size: None,
            place: Place::Nowhere,
            layers: pcb.copper_layers().map(|l| l.uuid).collect(),
        })
    }

    pub fn pad(pcb: &PcbDocument, p: &crate::placed::PlacedPad) -> Self {
        Self {
            net: p.net,
            hole_field: (p.kind == reda_model::PadKind::PlatedThroughHole)
                .then_some(RuleField::HolePad),
            via_size: None,
            place: Place::Centre(p.at),
            layers: pcb
                .copper_layers()
                .filter(|l| p.side.is_none() || p.side == l.side)
                .map(|l| l.uuid)
                .collect(),
        }
    }

    pub fn placed(pcb: &PcbDocument, pad: PadRef) -> Option<Self> {
        let instance = pcb.footprint(pad.footprint)?;
        crate::placed::placed_pads(pcb, instance)
            .iter()
            .find(|p| p.pad == pad.pad)
            .map(|p| Self::pad(pcb, p))
    }

    /// The object's parts between Rule Areas' edges, in order along it: the areas each
    /// is in (highest rank first; none outside) and, along a Track, its length.
    fn parts(&self, pcb: &PcbDocument, areas: &Areas) -> Vec<(Vec<Uuid>, Option<Nm>)> {
        if areas.is_empty() {
            return vec![(Vec::new(), None)];
        }
        match &self.place {
            Place::Path(points) => areas
                .split_path(points)
                .into_iter()
                .map(|part| {
                    let length: f64 = part
                        .points
                        .windows(2)
                        .map(|w| ((w[1].x.0 - w[0].x.0) as f64).hypot((w[1].y.0 - w[0].y.0) as f64))
                        .sum();
                    (part.areas, Some(Nm(length.round() as i64)))
                })
                .collect(),
            Place::Centre(at) => vec![(areas.at(*at), None)],
            Place::Zone(id) => {
                let mut places = places_of(pcb, areas, *id);
                places.dedup();
                places.into_iter().map(|p| (p, None)).collect()
            }
            Place::Nowhere => vec![(Vec::new(), None)],
        }
    }
}

/// A run of a selected object between Rule Areas' edges.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct ObjectPart {
    /// The selected object it belongs to: 0 or 1.
    pub object: usize,
    /// The Rule Areas it lies in, highest rank first; empty outside every area.
    pub areas: Vec<Uuid>,
    /// Its length, for a part of a Track.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<Nm>,
}

/// What [`applicable_objects`] explains: the rules kind by kind, and the parts of copper
/// that crosses a Rule Area's edge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Applicable {
    /// Each selected object's parts between Rule Areas' edges, object by object, in order
    /// along it. Present only when an object crosses an edge (has more than one part).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<ObjectPart>,
    pub kinds: Vec<KindRules>,
}

/// Groups identical explanations across shared copper Layers. Objects with no common
/// Layer retain their own winners and have no between-objects measurement. With Vias
/// selected, only the size kinds of their drilling methods are listed.
///
/// Copper is explained where it is: a Track that crosses a Rule Area's edge is resolved on
/// each part, and a kind is listed once per part where its values differ, once where they
/// don't. Only areas a record
/// names cut copper, as in DRC.
pub fn applicable_objects(pcb: &PcbDocument, objects: &[Measured]) -> Applicable {
    let sizes: Vec<_> = objects.iter().filter_map(|o| o.via_size).collect();
    let areas = Areas::named_by(pcb, &area_kinds());
    let parts: Vec<Vec<(Vec<Uuid>, Option<Nm>)>> =
        objects.iter().map(|o| o.parts(pcb, &areas)).collect();
    // Each object's distinct places, in order along it, with the parts in each.
    let mut first = 0;
    let places: Vec<Vec<(Vec<Uuid>, Vec<usize>)>> = parts
        .iter()
        .map(|list| {
            let mut places: Vec<(Vec<Uuid>, Vec<usize>)> = Vec::new();
            for (i, (areas, _)) in list.iter().enumerate() {
                match places.iter_mut().find(|(p, _)| p == areas) {
                    Some((_, at)) => at.push(first + i),
                    None => places.push((areas.clone(), vec![first + i])),
                }
            }
            first += list.len();
            places
        })
        .collect();
    // Every combination of one place per object, each with the parts it covers.
    let mut combos: Vec<(Vec<Vec<Uuid>>, Vec<usize>)> = vec![(Vec::new(), Vec::new())];
    for object in &places {
        combos = combos
            .into_iter()
            .flat_map(|(chosen, covered)| {
                object.iter().map(move |(place, at)| {
                    let mut chosen = chosen.clone();
                    chosen.push(place.clone());
                    let mut covered = covered.clone();
                    covered.extend(at);
                    (chosen, covered)
                })
            })
            .collect();
    }
    let results: Vec<(Vec<KindRules>, Vec<usize>)> = combos
        .into_iter()
        .map(|(chosen, covered)| (grouped(pcb, objects, &chosen), covered))
        .collect();
    let mut kinds = Vec::new();
    let mut seen: Vec<RuleKind> = Vec::new();
    for kind in results.iter().flat_map(|(r, _)| r.iter().map(|k| k.kind)) {
        if seen.contains(&kind) {
            continue;
        }
        seen.push(kind);
        // The combinations whose entries for this kind are the same, merged.
        let mut groups: Vec<(Vec<KindRules>, Vec<usize>)> = Vec::new();
        for (result, covered) in &results {
            let entries: Vec<KindRules> =
                result.iter().filter(|k| k.kind == kind).cloned().collect();
            match groups.iter_mut().find(|(e, _)| *e == entries) {
                Some((_, at)) => at.extend(covered),
                None => groups.push((entries, covered.clone())),
            }
        }
        let split = groups.len() > 1;
        for (entries, mut covered) in groups {
            covered.sort_unstable();
            covered.dedup();
            for mut entry in entries {
                if split {
                    entry.parts = covered.clone();
                }
                kinds.push(entry);
            }
        }
    }
    if !sizes.is_empty() {
        kinds.retain(|k| {
            !matches!(k.kind, RuleKind::ViaSize | RuleKind::MicroviaSize) || sizes.contains(&k.kind)
        });
    }
    let crossing = parts.iter().any(|p| p.len() > 1);
    Applicable {
        parts: if crossing {
            parts
                .into_iter()
                .enumerate()
                .flat_map(|(object, list)| {
                    list.into_iter().map(move |(areas, length)| ObjectPart {
                        object,
                        areas,
                        length,
                    })
                })
                .collect()
        } else {
            Vec::new()
        },
        kinds,
    }
}

/// The objects' rules with each object at `places` (the areas it is in, one list per
/// object), grouped across their shared copper Layers.
fn grouped(pcb: &PcbDocument, objects: &[Measured], places: &[Vec<Uuid>]) -> Vec<KindRules> {
    let nets: Vec<_> = objects.iter().map(|o| o.net).collect();
    let mut hole_fields: Vec<_> = objects.iter().filter_map(|o| o.hole_field).collect();
    hole_fields.sort();
    hole_fields.dedup();
    let common: Vec<_> = pcb
        .copper_layers()
        .map(|l| l.uuid)
        .filter(|id| objects.iter().all(|o| o.layers.contains(id)))
        .collect();
    if common.is_empty() {
        let layers: Vec<_> = objects.iter().map(|o| o.layers.first().copied()).collect();
        return applicable_on(pcb, &nets, &layers, places, false, &[]);
    }
    let mut groups: Vec<(KindRules, Vec<Uuid>)> = Vec::new();
    for &layer in &common {
        for result in applicable_on(
            pcb,
            &nets,
            &vec![Some(layer); nets.len()],
            places,
            true,
            &hole_fields,
        ) {
            if let Some((_, layers)) = groups.iter_mut().find(|(r, _)| r == &result) {
                layers.push(layer);
            } else {
                groups.push((result, vec![layer]));
            }
        }
    }
    groups.sort_by_key(|(r, _)| r.kind);
    groups
        .into_iter()
        .map(|(mut r, layers)| {
            if layers.len() != common.len() {
                r.layers = layers;
            }
            r
        })
        .collect()
}

fn applicable_on(
    pcb: &PcbDocument,
    nets: &[Option<Uuid>],
    layers: &[Option<Uuid>],
    places: &[Vec<Uuid>],
    shared: bool,
    hole_fields: &[RuleField],
) -> Vec<KindRules> {
    // Between two objects, the areas both are in.
    let both = match places {
        [a, b] => super::place::common(a, b),
        _ => Vec::new(),
    };
    RuleKind::ALL
        .into_iter()
        .filter(|kind| *kind != RuleKind::ComponentHeight)
        .map(|kind| {
            let pair_field = match kind {
                RuleKind::Clearance => Some(RuleField::Value),
                RuleKind::HoleToHole => Some(RuleField::Min),
                _ => None,
            };
            let between = |field| {
                let [a, b] = nets else { return None };
                if !shared {
                    return None;
                }
                let source = resolve_pair_in(pcb, *a, *b, layers[0], &both, kind, field)?;
                let first = resolve_in(pcb, *a, layers[0], &both, kind, field);
                let record = pcb.rule(source.rule)?;
                let pair = record.scope.net_class_pair;
                // A Differential Pair's `gap.min` applies between its two Nets as one.
                let own = pair.is_none() && record.kind == kind;
                Some(Between {
                    field: field.path().to_owned(),
                    value: source.value,
                    rule: source.rule,
                    object: own.then_some(usize::from(first != Some(source))),
                    net_class_pair: pair,
                    layers: record.scope.layers.clone(),
                    area: record.scope.area,
                })
            };
            KindRules {
                kind,
                layers: Vec::new(),
                parts: Vec::new(),
                severity: check_of(kind).map(|c| pcb.setup().severities.get(c)),
                objects: nets
                    .iter()
                    .zip(layers)
                    .zip(places)
                    .map(|((net, layer), areas)| object_rules(pcb, *net, *layer, areas, kind))
                    .collect(),
                between: pair_field.and_then(between),
                between_holes: if kind == RuleKind::Clearance {
                    hole_fields.iter().copied().filter_map(between).collect()
                } else {
                    Vec::new()
                },
            }
        })
        .collect()
}

fn loser(record: &DesignRule, fields: Vec<String>) -> Loser {
    Loser {
        rule: record.uuid,
        net_class: record.scope.net_class,
        layers: record.scope.layers.clone(),
        area: record.scope.area,
        fields,
    }
}

fn object_rules(
    pcb: &PcbDocument,
    net: Option<Uuid>,
    layer: Option<Uuid>,
    areas: &[Uuid],
    kind: RuleKind,
) -> ObjectRules {
    let mut values = Vec::new();
    let mut losers: Vec<Loser> = Vec::new();
    let mut records = super::candidates_for_net_in(pcb, net, layer, areas, kind);
    let pair = super::pair::pair_of(pcb, net);
    if kind == RuleKind::TrackWidth
        && let Some(pair) = pair
    {
        // A pair's `width` stands in for `track_width`, so its records compete too.
        let mut first = super::pair::pair_candidates_in(pcb, pair, layer, areas);
        first.retain(|r| r.values.width.is_some());
        first.append(&mut records);
        records = first;
    }
    for &field in kind.fields() {
        let winner = match kind {
            RuleKind::TrackWidth => super::pair::track_width_in(pcb, net, layer, areas, field),
            _ => resolve_in(pcb, net, layer, areas, kind, field),
        };
        // What a record sets on this Layer, with what a profile it names supplies.
        let sets =
            |record: &DesignRule, field| super::record_value(pcb, record, layer, field).is_some();
        let stands_in = |record: &DesignRule| {
            record.kind == RuleKind::DiffPair
                && match field {
                    RuleField::Min => sets(record, RuleField::WidthMin),
                    RuleField::Preferred => sets(record, RuleField::WidthPreferred),
                    RuleField::Max => sets(record, RuleField::WidthMax),
                    _ => false,
                }
        };
        if let Some(w) = winner {
            let record = pcb.rule(w.rule);
            values.push(Winner {
                field: field.path().to_owned(),
                value: w.value,
                rule: w.rule,
                net_class: record.and_then(|r| r.scope.net_class),
                layers: record.and_then(|r| r.scope.layers.clone()),
                area: record.and_then(|r| r.scope.area),
            });
        }
        for record in records.iter().filter(|r| r.enabled) {
            let own = record.kind == kind && sets(record, field);
            if !(own || stands_in(record)) || winner.is_some_and(|w| w.rule == record.uuid) {
                continue;
            }
            match losers.iter_mut().find(|l| l.rule == record.uuid) {
                Some(l) => l.fields.push(field.path().to_owned()),
                None => losers.push(loser(record, vec![field.path().to_owned()])),
            }
        }
    }
    let disabled = records
        .iter()
        .filter(|r| !r.enabled)
        .map(|r| loser(r, Vec::new()))
        .collect();
    let mut allowed = None;
    if kind == RuleKind::ViaSpan {
        let applies = super::via_span_permission(pcb, net);
        for record in records
            .iter()
            .filter(|r| r.enabled && r.values.allowed.is_some())
        {
            match applies {
                Some((rule, list)) if rule == record.uuid => {
                    allowed = Some(AllowedTypes {
                        via_types: list.to_vec(),
                        rule,
                        net_class: record.scope.net_class,
                    });
                }
                _ => losers.push(loser(record, vec!["allowed".to_owned()])),
            }
        }
    }
    ObjectRules {
        values,
        losers,
        disabled,
        allowed,
        height: None,
    }
}

/// The `component_height` rule as it applies to each of `components` (Footprint
/// instances, in the order given): the board-wide maximum for its side as its value, and
/// its height with every limit on it.
pub fn applicable_components(
    pcb: &PcbDocument,
    components: &[&reda_model::FootprintInstance],
) -> Vec<KindRules> {
    let kind = RuleKind::ComponentHeight;
    let record = pcb.board_rule(kind);
    let objects = components
        .iter()
        .map(|instance| {
            let field = crate::height::side_field(instance.side);
            let values = crate::height::board_limit(pcb, instance.side)
                .and_then(|limit| {
                    Some(Winner {
                        field: field.path().to_owned(),
                        value: RuleValue::Length(limit.max),
                        rule: limit.rule?,
                        net_class: None,
                        layers: None,
                        area: None,
                    })
                })
                .into_iter()
                .collect();
            let disabled = (!record.enabled)
                .then(|| Loser {
                    rule: record.uuid,
                    net_class: None,
                    layers: None,
                    area: None,
                    fields: Vec::new(),
                })
                .into_iter()
                .collect();
            ObjectRules {
                values,
                losers: Vec::new(),
                disabled,
                allowed: None,
                height: Some(crate::height::explain(pcb, instance)),
            }
        })
        .collect();
    vec![KindRules {
        kind,
        layers: Vec::new(),
        parts: Vec::new(),
        severity: check_of(kind).map(|c| pcb.setup().severities.get(c)),
        objects,
        between: None,
        between_holes: Vec::new(),
    }]
}

/// What a record or Net Class affects.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Affected {
    /// The Nets it supplies a value to, in Net order.
    pub nets: Vec<Uuid>,
    /// The Tracks, Vias, Free Pads and Zones on them, in that order; for a board-wide
    /// record also those on no Net. Then the placed objects with applicable silkscreen
    /// artwork, and the fitted Components a `component_height` maximum limits.
    pub objects: Vec<Uuid>,
    /// The Pads of Footprint instances on them.
    pub pads: Vec<PadRef>,
}

/// The objects whose resolved values come from one of `records`, using the built-in fonts.
pub fn affected(pcb: &PcbDocument, records: &[&DesignRule]) -> Affected {
    affected_with_fonts(pcb, records, &reda_command::Fonts::default())
}

/// Includes the placed artwork measured with the fonts supplied by the front end.
pub fn affected_with_fonts(
    pcb: &PcbDocument,
    records: &[&DesignRule],
    fonts: &reda_command::Fonts,
) -> Affected {
    let (heights, records): (Vec<_>, Vec<_>) = records
        .iter()
        .copied()
        .partition(|r| r.kind == RuleKind::ComponentHeight);
    let (silk, copper): (Vec<_>, Vec<_>) = records
        .iter()
        .copied()
        .partition(|r| matches!(r.kind, RuleKind::SilkWidth | RuleKind::SilkTextHeight));
    let mut result = if copper.is_empty() {
        Affected::default()
    } else {
        affected_copper(pcb, &copper)
    };
    // The fitted Components a board-wide maximum limits.
    if heights.iter().any(|r| r.enabled) {
        result.objects.extend(
            pcb.footprints()
                .filter(|f| crate::height::is_checked(f))
                .filter(|f| {
                    crate::height::limits(pcb, f)
                        .iter()
                        .any(|l| l.rule.is_some_and(|r| heights.iter().any(|h| h.uuid == r)))
                })
                .map(|f| f.uuid),
        );
    }
    let kinds: Vec<_> = silk
        .into_iter()
        .filter(|r| r.enabled)
        .map(|r| r.kind)
        .collect();
    if !kinds.is_empty() {
        result
            .objects
            .extend(crate::drc::silkscreen::affected(pcb, fonts, &kinds));
    }
    result
}

/// Copper another record overrides in every value is left out. Copper is measured where
/// it is: a Track in each part it has between Rule Areas' edges, a Via or Pad at its
/// centre, a Zone in each area its outline reaches.
fn affected_copper(pcb: &PcbDocument, records: &[&DesignRule]) -> Affected {
    let kinds: Vec<RuleKind> = records.iter().map(|r| r.kind).collect();
    let areas = Areas::named_by(pcb, &kinds);
    let mut cache = std::collections::BTreeMap::new();
    let mut supplies = |net: Option<Uuid>, layer: Uuid, place: &[Uuid]| {
        *cache
            .entry((net, layer, place.to_vec()))
            .or_insert_with(|| {
                records.iter().any(|record| {
                    record.kind.fields().iter().any(|&field| {
                        if record.scope.net_class_pair.is_some() {
                            pcb.nets()
                                .filter(|other| Some(other.uuid) != net)
                                .any(|other| {
                                    resolve_pair_in(
                                        pcb,
                                        net,
                                        Some(other.uuid),
                                        Some(layer),
                                        place,
                                        record.kind,
                                        field,
                                    )
                                    .is_some_and(|s| s.rule == record.uuid)
                                })
                        } else {
                            resolve_in(pcb, net, Some(layer), place, record.kind, field)
                                .is_some_and(|s| s.rule == record.uuid)
                        }
                    })
                })
            })
    };
    let mut nets: Vec<Uuid> = pcb
        .nets()
        .filter(|n| {
            pcb.copper_layers()
                .any(|l| supplies(Some(n.uuid), l.uuid, &[]))
        })
        .map(|n| n.uuid)
        .collect();
    let mut on_nets = Vec::new();
    let mut hit = |m: Measured, places: Vec<Vec<Uuid>>| {
        let found = m
            .layers
            .iter()
            .any(|&l| places.iter().any(|p| supplies(m.net, l, p)));
        if found && let Some(net) = m.net {
            on_nets.push(net);
        }
        found
    };
    let objects = pcb
        .tracks()
        .map(|t| t.uuid)
        .chain(pcb.vias().map(|v| v.uuid))
        .chain(pcb.free_pads().map(|p| p.uuid))
        .chain(pcb.zones().map(|z| z.uuid))
        .filter(|id| {
            Measured::object(pcb, *id).is_some_and(|m| hit(m, places_of(pcb, &areas, *id)))
        })
        .collect();
    let mut pads = Vec::new();
    for instance in pcb.footprints() {
        for pad in crate::placed::placed_pads(pcb, instance) {
            if hit(Measured::pad(pcb, &pad), vec![areas.at(pad.at)]) {
                pads.push(PadRef {
                    footprint: instance.uuid,
                    pad: pad.pad,
                });
            }
        }
    }
    for net in on_nets {
        if !nets.contains(&net) {
            nets.push(net);
        }
    }
    nets.sort_by_key(|id| pcb.nets().position(|n| n.uuid == *id));
    Affected {
        nets,
        objects,
        pads,
    }
}

/// The sets of Rule Areas (highest rank first) that copper object `id` lies in, each
/// once; outside every area, the one empty set.
fn places_of(pcb: &PcbDocument, areas: &Areas, id: Uuid) -> Vec<Vec<Uuid>> {
    if areas.is_empty() {
        return vec![Vec::new()];
    }
    let mut places: Vec<Vec<Uuid>> = if let Some(t) = pcb.track(id) {
        let points = match t.geometry {
            reda_model::TrackGeometry::Line { from, to } => vec![from, to],
            reda_model::TrackGeometry::Arc { from, to, sweep } => {
                crate::copper::shape::arc_points(from, to, sweep)
            }
        };
        areas
            .split_path(&points)
            .into_iter()
            .map(|p| p.areas)
            .collect()
    } else if let Some(v) = pcb.via(id) {
        vec![areas.at(v.at)]
    } else if let Some(p) = pcb.free_pad(id) {
        vec![areas.at(p.at)]
    } else if let Some(z) = pcb.zone(id) {
        let outline = crate::zone::poly::polygon(crate::zone::poly::contour(pcb.zone_vertices(z)));
        match crate::zone::poly::bounds(&outline) {
            Some(bounds) => areas
                .cells(bounds)
                .into_iter()
                .filter(|(_, cell)| !crate::zone::poly::intersection(&outline, cell).is_empty())
                .map(|(inside, _)| inside)
                .collect(),
            None => vec![Vec::new()],
        }
    } else {
        vec![Vec::new()]
    };
    places.sort();
    places.dedup();
    places
}
