//! The Rules region: which design rule records apply to the selected copper
//! ([`reda_engine::pcb::rules::explain::applicable`], what `pcb.rules.applicable` returns),
//! with the records that won, the ones that lost and the disabled ones. It shows for one
//! or two copper objects (Tracks, Vias, Free Pads, Zones, Pads or highlighted Nets), and
//! hides above two. For one or two Components it shows `component_height`: the height,
//! the board-wide maximum for the side and every Height Area overlapped, the broken ones
//! marked.
//!
//! One Track that crosses a Rule Area's edge is explained part by part: [`Across`] is the
//! table with one column for outside and one per area, and a row per rule kind.

use reda_engine::model::geom::Nm;
use reda_engine::model::{PcbDocument, Project, RuleKind, RuleValue, Severity, Uuid};
use reda_engine::pcb::height;
use reda_engine::pcb::rules::explain::{self, KindRules};

use crate::selection::Selection;
use crate::tr;
use reda_engine::model::{LayerGroup, RuleLayers};

pub(crate) fn layer_name(pcb: &PcbDocument, id: Uuid) -> String {
    pcb.layers()
        .layer(id)
        .map(|l| crate::panels::layers::layer_name(pcb, l))
        .unwrap_or_default()
}

pub(crate) fn layer_scope_label(pcb: &PcbDocument, layers: &RuleLayers) -> String {
    match layers {
        RuleLayers::Group(LayerGroup::Outer) => tr!("board-layer-outer"),
        RuleLayers::Group(LayerGroup::Inner) => tr!("board-layer-inner"),
        RuleLayers::Group(LayerGroup::Plane) => tr!("board-layer-plane"),
        RuleLayers::Named(ids) => pcb
            .copper_layers()
            .filter(|l| ids.contains(&l.uuid))
            .map(|l| layer_name(pcb, l.uuid))
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// Whether a record applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// It supplies the value shown.
    Won,
    /// It sets a value another record wins.
    Lost,
    /// It is turned off.
    Disabled,
}

/// One record as it applies to one object.
#[derive(Clone, Debug, PartialEq)]
pub struct RuleRow {
    pub standing: Standing,
    /// Which selected object (0 or 1) it is about.
    pub object: usize,
    /// The record.
    pub rule: Uuid,
    /// Its Net Class's name, or `None` for the board-wide record.
    pub class: Option<String>,
    pub layers: Option<String>,
    /// Its Rule Area's name, for a record that names one.
    pub area: Option<String>,
    /// The values it sets, such as `min` or `diameter.min`: the one won, or those lost.
    pub fields: Vec<String>,
    /// The value it supplies, for a record that won.
    pub value: Option<RuleValue>,
    /// A won value shown as text instead, such as a `via_span` record's allowed Via types.
    pub text: Option<String>,
}

/// A clearance between two selected objects and the source that supplied it.
#[derive(Clone, Debug, PartialEq)]
pub struct PairLimit {
    pub field: String,
    pub value: RuleValue,
    pub object: Option<usize>,
    pub pair: Option<String>,
}

/// A selected Component's height.
#[derive(Clone, Debug, PartialEq)]
pub struct HeightRows {
    /// Which selected object (0 or 1) it is about.
    pub object: usize,
    /// The Footprint's `height`; `None` when it has none.
    pub height: Option<Nm>,
    /// Every limit on it: the board-wide maximum for its side, then each Height Area it
    /// overlaps.
    pub limits: Vec<HeightLimit>,
}

/// One height limit on a Component and whether its height breaks it.
#[derive(Clone, Debug, PartialEq)]
pub struct HeightLimit {
    /// The Keepout, for a Height Area; `None` for the board-wide maximum.
    pub keepout: Option<Uuid>,
    /// `top_max` or `bottom_max` for the board-wide maximum, `max_height` for a Height
    /// Area.
    pub field: &'static str,
    pub max: Nm,
    pub breaks: bool,
}

/// One kind of rule as it applies to the selection.
#[derive(Clone, Debug, PartialEq)]
pub struct KindRows {
    pub kind: RuleKind,
    pub layer_names: Vec<String>,
    /// Where copper crosses a Rule Area's edge and this kind differs between its parts:
    /// the parts it is about, such as "Outside" or "In Core".
    pub part_names: Vec<String>,
    /// The DRC check's severity; `None` for kinds that shape outputs.
    pub severity: Option<Severity>,
    pub rows: Vec<RuleRow>,
    /// For `component_height` on Components: each one's height and limits, which stand in
    /// for the won board-wide value.
    pub heights: Vec<HeightRows>,
    pub between_holes: Vec<PairLimit>,
    /// For two objects: the value that applies between them and the object it came from.
    pub between: Option<PairLimit>,
}

/// The Rules region's content.
#[derive(Clone, Debug, PartialEq)]
pub struct Rules {
    /// How many objects it explains: one or two.
    pub objects: usize,
    pub kinds: Vec<KindRows>,
    /// For one Track that crosses a Rule Area's edge: the rules side by side across its
    /// parts, which the region shows in place of [`Rules::kinds`].
    pub across: Option<Across>,
}

/// The rules of copper that crosses a Rule Area's edge, as a table: a column for outside
/// and one per area (each place the copper is in), a row per rule kind.
#[derive(Clone, Debug, PartialEq)]
pub struct Across {
    pub columns: Vec<Place>,
    pub rows: Vec<AcrossRow>,
}

/// One column of [`Across`]: where some of the copper is.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// The Rule Areas, highest rank first; none for outside.
    pub areas: Vec<Uuid>,
    /// "Outside", or "In Core".
    pub name: String,
    /// The length of the copper there, for a Track.
    pub length: Option<Nm>,
}

/// One rule kind across the places.
#[derive(Clone, Debug, PartialEq)]
pub struct AcrossRow {
    pub kind: RuleKind,
    /// The kind in each place, column by column; one cell when it is the same in every
    /// place.
    pub cells: Vec<Cell>,
}

impl AcrossRow {
    /// Whether the kind is the same in every place, so it is written once across them.
    pub fn same(&self) -> bool {
        self.cells.len() == 1
    }
}

/// A rule kind's values in one place.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Cell {
    /// The values that apply, field by field, such as `min` = 0.1 mm.
    pub values: Vec<(String, RuleValue)>,
    /// Where they come from: "Board", a Net Class, a Rule Area, or several joined.
    pub source: String,
    /// The records that set a value another record wins there.
    pub overridden: Vec<String>,
}

impl Rules {
    /// The rules for the selection, when it is one or two copper objects, or one or two
    /// Components, on the board.
    pub fn of(project: &Project, selection: &Selection) -> Option<Rules> {
        let pcb = project.pcb()?;
        if let Some(rules) = Self::of_components(pcb, selection) {
            return Some(rules);
        }
        let mut objects = Vec::new();
        for &id in selection.objects.iter().chain(&selection.nets) {
            objects.push(explain::Measured::object(pcb, id)?);
        }
        for &pad in &selection.pads {
            objects.push(explain::Measured::placed(pcb, pad)?);
        }
        if !(1..=2).contains(&objects.len()) {
            return None;
        }
        let applicable = explain::applicable_objects(pcb, &objects);
        let across =
            (objects.len() == 1 && !applicable.parts.is_empty()).then(|| across(pcb, &applicable));
        let kinds = applicable
            .kinds
            .into_iter()
            .map(|k| rows(pcb, k, &applicable.parts))
            .filter(|k| !k.rows.is_empty())
            .collect();
        Some(Rules {
            objects: objects.len(),
            kinds,
            across,
        })
    }

    /// For one or two selected Components: the `component_height` rule, as
    /// `pcb.rules.applicable` gives it, with each height limit marked whether it breaks.
    /// With no limit on them the region stays hidden, as on a new board.
    fn of_components(pcb: &PcbDocument, selection: &Selection) -> Option<Rules> {
        if !selection.nets.is_empty() || !selection.pads.is_empty() {
            return None;
        }
        let components = selection
            .objects
            .iter()
            .map(|id| pcb.footprint(*id))
            .collect::<Option<Vec<_>>>()?;
        if !(1..=2).contains(&components.len()) {
            return None;
        }
        let kinds: Vec<KindRows> = explain::applicable_components(pcb, &components)
            .into_iter()
            .map(|k| rows(pcb, k, &[]))
            .filter(|k| !k.rows.is_empty() || k.heights.iter().any(|h| !h.limits.is_empty()))
            .collect();
        if kinds.is_empty() {
            return None;
        }
        Some(Rules {
            objects: components.len(),
            kinds,
            across: None,
        })
    }
}

/// A Rule Area's name by UUID.
fn area_name(pcb: &PcbDocument, area: Uuid) -> String {
    pcb.rule_area(area)
        .map_or_else(|| area.to_string(), |a| a.name.clone())
}

/// Where copper is: "Outside", or "In Core" ("In BGA, Core" where areas overlap).
pub fn place_name(pcb: &PcbDocument, areas: &[Uuid]) -> String {
    if areas.is_empty() {
        return tr!("properties-rules-outside");
    }
    let names: Vec<String> = areas.iter().map(|a| area_name(pcb, *a)).collect();
    tr!("properties-rules-in-area", areas = names.join(", "))
}

/// The table of [`Across`] from what `pcb.rules.applicable` returns for one object that
/// crosses an edge: a column per place it is in, outside first, then in order along it.
fn across(pcb: &PcbDocument, applicable: &explain::Applicable) -> Across {
    let mut columns: Vec<Place> = Vec::new();
    for part in &applicable.parts {
        match columns.iter_mut().find(|c| c.areas == part.areas) {
            Some(column) => {
                column.length = column.length.zip(part.length).map(|(a, b)| a + b);
            }
            None => columns.push(Place {
                areas: part.areas.clone(),
                name: place_name(pcb, &part.areas),
                length: part.length,
            }),
        }
    }
    columns.sort_by_key(|c| !c.areas.is_empty());
    let class = |c: Uuid| {
        pcb.net_class(c)
            .map_or_else(|| c.to_string(), |c| c.name.clone())
    };
    let source_of = |net_class: Option<Uuid>, area: Option<Uuid>| match (net_class, area) {
        (Some(c), Some(a)) => format!("{} · {}", class(c), area_name(pcb, a)),
        (None, Some(a)) => area_name(pcb, a),
        (Some(c), None) => class(c),
        (None, None) => tr!("properties-rules-board"),
    };
    let cell = |kind: &KindRules| {
        let Some(object) = kind.objects.first() else {
            return Cell::default();
        };
        let mut sources: Vec<String> = Vec::new();
        for w in &object.values {
            let source = source_of(w.net_class, w.area);
            if !sources.contains(&source) {
                sources.push(source);
            }
        }
        Cell {
            values: (object.values.iter())
                .map(|w| (w.field.clone(), w.value))
                .collect(),
            source: sources.join(", "),
            overridden: (object.losers.iter())
                .map(|l| source_of(l.net_class, l.area))
                .collect(),
        }
    };
    let mut rows: Vec<AcrossRow> = Vec::new();
    for kind in &applicable.kinds {
        if kind.objects.iter().all(|o| o.values.is_empty()) {
            continue;
        }
        let at = match rows.iter().position(|r| r.kind == kind.kind) {
            Some(i) => i,
            None => {
                rows.push(AcrossRow {
                    kind: kind.kind,
                    cells: Vec::new(),
                });
                rows.len() - 1
            }
        };
        let row = &mut rows[at];
        if kind.parts.is_empty() {
            row.cells = vec![cell(kind)];
            continue;
        }
        if row.cells.len() != columns.len() {
            row.cells = vec![Cell::default(); columns.len()];
        }
        for (i, column) in columns.iter().enumerate() {
            let here = (kind.parts.iter()).any(|&p| {
                applicable
                    .parts
                    .get(p)
                    .is_some_and(|p| p.areas == column.areas)
            });
            if here {
                row.cells[i] = cell(kind);
            }
        }
    }
    Across { columns, rows }
}

fn rows(pcb: &PcbDocument, kind: KindRules, parts: &[explain::ObjectPart]) -> KindRows {
    let class = |uuid: Option<Uuid>| {
        uuid.map(|c| {
            pcb.net_class(c)
                .map_or_else(|| c.to_string(), |c| c.name.clone())
        })
    };
    let area = |uuid: Option<Uuid>| uuid.map(|a| area_name(pcb, a));
    let mut rows = Vec::new();
    let mut heights = Vec::new();
    for (object, rules) in kind.objects.into_iter().enumerate() {
        // A Component's height limits stand in for the won board-wide value.
        let winners = match rules.height {
            Some(explained) => {
                heights.push(height_rows(object, explained));
                Vec::new()
            }
            None => rules.values,
        };
        for winner in winners {
            rows.push(RuleRow {
                standing: Standing::Won,
                object,
                rule: winner.rule,
                class: class(winner.net_class),
                layers: winner.layers.as_ref().map(|l| layer_scope_label(pcb, l)),
                area: area(winner.area),
                fields: vec![winner.field],
                value: Some(winner.value),
                text: None,
            });
        }
        if let Some(allowed) = rules.allowed {
            let names: Vec<String> = allowed
                .via_types
                .iter()
                .filter_map(|id| pcb.stackup().via_types.iter().find(|t| t.uuid == *id))
                .map(|t| crate::pcb::via_type_name(pcb, t))
                .collect();
            let text = if names.is_empty() {
                crate::tr!("properties-rules-allowed-every")
            } else {
                names.join(", ")
            };
            rows.push(RuleRow {
                standing: Standing::Won,
                object,
                rule: allowed.rule,
                class: class(allowed.net_class),
                layers: None,
                area: None,
                fields: vec!["allowed".to_owned()],
                value: None,
                text: Some(text),
            });
        }
        for (standing, list) in [
            (Standing::Lost, rules.losers),
            (Standing::Disabled, rules.disabled),
        ] {
            for loser in list {
                rows.push(RuleRow {
                    standing,
                    object,
                    rule: loser.rule,
                    class: class(loser.net_class),
                    layers: loser.layers.as_ref().map(|l| layer_scope_label(pcb, l)),
                    area: area(loser.area),
                    fields: loser.fields,
                    value: None,
                    text: None,
                });
            }
        }
    }
    let pair_label = |b: &explain::Between| {
        let ids = b.net_class_pair?;
        let names = ids
            .map(|id| {
                pcb.net_class(id)
                    .map_or(reda_engine::pcb::DEFAULT_NET_CLASS, |c| c.name.as_str())
            })
            .join(" / ");
        Some(match &b.layers {
            Some(layers) => format!("{names} · {}", layer_scope_label(pcb, layers)),
            None => names,
        })
    };
    let limit = |b: explain::Between| PairLimit {
        pair: pair_label(&b),
        field: b.field,
        value: b.value,
        object: b.object,
    };
    let mut part_names: Vec<String> = Vec::new();
    for part in kind.parts.iter().filter_map(|&i| parts.get(i)) {
        let name = place_name(pcb, &part.areas);
        if !part_names.contains(&name) {
            part_names.push(name);
        }
    }
    KindRows {
        kind: kind.kind,
        layer_names: kind.layers.iter().map(|id| layer_name(pcb, *id)).collect(),
        part_names,
        between_holes: kind.between_holes.into_iter().map(limit).collect(),
        severity: kind.severity,
        rows,
        heights,
        between: kind.between.map(limit),
    }
}

fn height_rows(object: usize, explained: height::Explained) -> HeightRows {
    let side_field = height::side_field(explained.side).path();
    HeightRows {
        object,
        height: explained.height,
        limits: explained
            .limits
            .into_iter()
            .map(|l| HeightLimit {
                keepout: l.limit.keepout,
                field: if l.limit.keepout.is_some() {
                    "max_height"
                } else {
                    side_field
                },
                max: l.limit.max,
                breaks: l.breaks,
            })
            .collect(),
    }
}

/// The Board Setup page that edits `kind`, by its title.
pub fn page(kind: RuleKind) -> String {
    use crate::settings::board_setup::Rule;
    let rule = match kind {
        RuleKind::Clearance => Rule::Clearance,
        RuleKind::TrackWidth => Rule::TrackWidth,
        RuleKind::ViaSize | RuleKind::MicroviaSize | RuleKind::ViaSpan => Rule::Vias,
        RuleKind::HoleSize | RuleKind::AnnularRing | RuleKind::HoleToHole => Rule::Holes,
        RuleKind::EdgeClearance | RuleKind::SilkToEdge => Rule::BoardEdge,
        RuleKind::SilkToMask | RuleKind::SilkWidth | RuleKind::SilkTextHeight => Rule::Silkscreen,
        RuleKind::MaskExpansion | RuleKind::PasteExpansion => Rule::MaskPaste,
        RuleKind::ZoneConnection => Rule::ZoneConnections,
        RuleKind::Teardrop => Rule::Teardrops,
        RuleKind::ComponentHeight => Rule::ComponentHeight,
        RuleKind::DiffPair => Rule::DiffPairs,
        RuleKind::ReturnPath => Rule::ReturnPath,
        RuleKind::CourtyardClearance
        | RuleKind::Dangling
        | RuleKind::MicroSegment
        | RuleKind::DeadCopper
        | RuleKind::AcuteAngle => return crate::tr!("board-setup-page-drc"),
        // `via_count` has no page of its own: its severity is on the DRC page, and its
        // records sit beside their owners in Properties.
        RuleKind::ViaCount => return crate::tr!("board-setup-page-drc"),
        // `length` records are edited where the groups are; a Net Class's, a pair's and
        // a path's sit beside them in Properties.
        RuleKind::Length => return crate::tr!("board-setup-page-matched-groups"),
    };
    rule.title()
}
