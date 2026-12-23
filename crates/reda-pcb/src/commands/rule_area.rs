//! Rule Areas: `pcb.rule_area.add`,
//! `add_from_graphics`, `add_from_footprints`, `set`, `reorder` and `delete`. A Rule Area
//! is a named, ranked, closed polygon with no Layer; it restricts nothing by itself and
//! exists so rule records can name it.

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta, Registry, Unavailable,
};
use reda_model::geom::{self, Point, Vertex};
use reda_model::{InDocument, Object, PcbDocument, RuleArea, RuleAreaShape, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::from_graphics::{FromGraphics, LoopMode};
use super::outline::VertexParam;
use super::zone::keepout::vertices;
use super::{Created, needs_pcb, non_negative, pcb};
use crate::rule_area::{default_name, naming_records, next_rank};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(Add);
    registry.add(AddFromGraphics);
    registry.add(AddFromFootprints);
    registry.add(Set);
    registry.add(Reorder);
    registry.add(Delete);
}

/// The Rule Area with UUID `uuid`; `pointer` names the param.
fn find<'a>(pcb: &'a PcbDocument, uuid: Uuid, pointer: &str) -> Result<&'a RuleArea, CommandError> {
    pcb.rule_area(uuid).ok_or_else(|| {
        CommandError::invalid_params(pointer, format!("no Rule Area has UUID {uuid}"))
    })
}

/// A trimmed name that no other Rule Area (but `except`) has.
fn unique_name(
    pcb: &PcbDocument,
    name: &str,
    except: Option<Uuid>,
) -> Result<String, CommandError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(CommandError::invalid_params("/name", "the name is empty"));
    }
    if let Some(other) = pcb.rule_area_named(name)
        && Some(other.uuid) != except
    {
        return Err(CommandError::invalid_params(
            "/name",
            format!("a Rule Area named {name:?} already exists"),
        ));
    }
    Ok(name.to_owned())
}

/// Checks that `vertices` form one closed contour that does not cross itself.
fn outline(vertices: Vec<Vertex>) -> Result<Vec<Vertex>, CommandError> {
    geom::check_contour(&vertices)
        .map_err(|e| CommandError::invalid_params("/vertices", e.to_string()))?;
    super::polygon::refuse_crossing(&vertices)?;
    Ok(vertices)
}

/// Inserts a new Rule Area ranked below every other one.
fn insert(
    cx: &mut Context<'_>,
    uuid: Uuid,
    name: String,
    vertices: Vec<Vertex>,
) -> Result<Created, CommandError> {
    let pcb = pcb(cx)?;
    let area = RuleArea {
        uuid,
        name,
        rank: next_rank(pcb),
        shape: RuleAreaShape::Polygon,
        vertices,
        locked: false,
    };
    let document = pcb.uuid;
    cx.tx()?
        .insert(Object::RuleArea(InDocument::new(document, area)))?;
    Ok(Created { uuid })
}

struct Add;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddParams {
    /// Unique among the board's Rule Areas; left out, `Rule Area 1`, `Rule Area 2`…, the
    /// first free one.
    #[serde(default)]
    name: Option<String>,
    /// Always `polygon`, the default. The Rule Area Tool's rectangle and circle store
    /// polygons.
    #[serde(default)]
    shape: Option<RuleAreaShape>,
    /// The outline, the last vertex joining the first; edges are straight or, with a
    /// `sweep`, arcs.
    vertices: Vec<VertexParam>,
    /// The new Rule Area's UUID; a new one when left out.
    #[serde(default)]
    uuid: Option<Uuid>,
}

impl Command for Add {
    const META: Meta = Meta {
        id: "pcb.rule_area.add",
        title: "Add Rule Area",
        description: "Adds a Rule Area inside `vertices`: a named, closed shape with no \
                      Layer, ranked below every other area. It restricts nothing by itself; \
                      rule records name it to apply only inside it. It is never plotted.",
        category: "pcb",
        icon: "keepout",
        kind: Kind::Edit,
    };
    type Params = AddParams;
    type Output = Created;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: AddParams) -> Result<Created, CommandError> {
        if let Some(uuid) = p.uuid
            && cx.project()?.object(uuid).is_some()
        {
            return Err(CommandError::invalid_params(
                "/uuid",
                "that UUID is already in use",
            ));
        }
        let pcb = pcb(cx)?;
        let name = match &p.name {
            Some(name) => unique_name(pcb, name, None)?,
            None => default_name(pcb),
        };
        let RuleAreaShape::Polygon = p.shape.unwrap_or_default();
        let vertices = outline(vertices(&p.vertices))?;
        let uuid = p.uuid.unwrap_or_else(|| cx.new_id());
        insert(cx, uuid, name, vertices)
    }
}

struct AddFromGraphics;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddFromGraphicsParams {
    /// Free lines, arcs and outlined rectangles forming one closed loop.
    pub graphics: Vec<Uuid>,
    /// `centerline` (default) or `outer_edge`.
    #[serde(default)]
    pub mode: LoopMode,
    /// Keep the graphics as well; by default they are removed.
    #[serde(default)]
    pub keep: bool,
    /// Removes locked graphics too; without it they are refused.
    #[serde(default)]
    pub include_locked: bool,
    /// Unique among the board's Rule Areas; left out, the first free `Rule Area N`.
    #[serde(default)]
    pub name: Option<String>,
}

impl Command for AddFromGraphics {
    const META: Meta = Meta {
        id: "pcb.rule_area.add_from_graphics",
        title: "Rule Area from Selection",
        description: "Adds a Rule Area along the closed loop that the free lines, arcs and \
                      rectangles `graphics` form, and removes them unless `keep`. `mode` \
                      `centerline` (default) needs their ends to meet within 0.001 mm and \
                      refuses a gap with its location and size; `outer_edge` follows the \
                      outside of the strokes.",
        category: "pcb",
        icon: "keepout",
        kind: Kind::Edit,
    };
    type Params = AddFromGraphicsParams;
    type Output = Created;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: AddFromGraphicsParams) -> Result<Created, CommandError> {
        let pcb = pcb(cx)?;
        let name = match &p.name {
            Some(name) => unique_name(pcb, name, None)?,
            None => default_name(pcb),
        };
        let from = FromGraphics {
            graphics: p.graphics,
            mode: p.mode,
            keep: p.keep,
            include_locked: p.include_locked,
        };
        let vertices = from.contour(pcb)?;
        from.consume(cx)?;
        let uuid = cx.new_id();
        insert(cx, uuid, name, vertices)
    }
}

struct AddFromFootprints;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AddFromFootprintsParams {
    /// The Footprints, by UUID: one Rule Area each.
    pub footprints: Vec<Uuid>,
    /// How far each area reaches past the Footprint's Courtyard box (or fallback box).
    pub margin: Length,
}

/// What `pcb.rule_area.add_from_footprints` returns.
#[derive(Debug, Serialize, JsonSchema)]
pub struct AddedAreas {
    /// The new Rule Areas, one per Footprint in the order given.
    pub rule_areas: Vec<Uuid>,
}

impl Command for AddFromFootprints {
    const META: Meta = Meta {
        id: "pcb.rule_area.add_from_footprints",
        title: "Rule Areas from Footprints",
        description: "Adds one Rule Area per Footprint in `footprints`: the box round its \
                      Courtyard (or, with none, its fallback box) grown by `margin`, named \
                      after its Designator (with a number added when that name is taken), \
                      ranked below every other area in the order given. The areas are free \
                      objects: they do not follow the Footprints.",
        category: "pcb",
        icon: "keepout",
        kind: Kind::Edit,
    };
    type Params = AddFromFootprintsParams;
    type Output = AddedAreas;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: AddFromFootprintsParams,
    ) -> Result<AddedAreas, CommandError> {
        let margin = non_negative("/margin", p.margin)?;
        if p.footprints.is_empty() {
            return Err(CommandError::invalid_params(
                "/footprints",
                "name at least one Footprint",
            ));
        }
        let mut planned: Vec<(String, Vec<Vertex>)> = Vec::new();
        {
            let pcb = pcb(cx)?;
            for (i, &uuid) in p.footprints.iter().enumerate() {
                let pointer = format!("/footprints/{i}");
                let footprint = pcb.footprint(uuid).ok_or_else(|| {
                    CommandError::invalid_params(&pointer, format!("no Footprint has UUID {uuid}"))
                })?;
                if p.footprints[..i].contains(&uuid) {
                    return Err(CommandError::invalid_params(
                        &pointer,
                        format!("{} is listed twice", footprint.designator),
                    ));
                }
                let (lo, hi) =
                    crate::rule_area::courtyard_box(pcb, footprint).ok_or_else(|| {
                        CommandError::rejected(format!(
                            "{} has no Courtyard, Pads or drawing to make an area from",
                            footprint.designator
                        ))
                    })?;
                let (lo, hi) = (
                    Point::new(lo.x - margin, lo.y - margin),
                    Point::new(hi.x + margin, hi.y + margin),
                );
                let corners = [lo, Point::new(hi.x, lo.y), hi, Point::new(lo.x, hi.y)];
                let base = footprint.designator.trim();
                let base = if base.is_empty() { "Rule Area" } else { base };
                let taken = |name: &str| {
                    pcb.rule_area_named(name).is_some() || planned.iter().any(|(n, _)| n == name)
                };
                let name = crate::rule_area::free_name_among(base, taken);
                let vertices = corners.into_iter().map(Vertex::at).collect();
                planned.push((name, outline(vertices)?));
            }
        }
        let mut rule_areas = Vec::new();
        for (name, vertices) in planned {
            let uuid = cx.new_id();
            insert(cx, uuid, name, vertices)?;
            rule_areas.push(uuid);
        }
        Ok(AddedAreas { rule_areas })
    }
}

struct Set;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetParams {
    /// The Rule Area's UUID.
    pub rule_area: Uuid,
    /// A new name, unique among the board's Rule Areas. Records name the area by UUID, so
    /// a rename changes no record.
    #[serde(default)]
    pub name: Option<String>,
    /// Always `polygon`.
    #[serde(default)]
    pub shape: Option<RuleAreaShape>,
    /// A new outline.
    #[serde(default)]
    pub vertices: Option<Vec<VertexParam>>,
    /// Reshapes a locked Rule Area too; without it `vertices` on a locked one is refused.
    #[serde(default)]
    pub include_locked: bool,
}

impl Command for Set {
    const META: Meta = Meta {
        id: "pcb.rule_area.set",
        title: "Change Rule Area",
        description: "Changes a Rule Area's name or outline; what is left out stays as it is. \
                      Existing copper is left alone: DRC reports what no longer fits.",
        category: "pcb",
        icon: "keepout",
        kind: Kind::Edit,
    };
    type Params = SetParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: SetParams) -> Result<(), CommandError> {
        let pcb = pcb(cx)?;
        let document = pcb.uuid;
        let mut area = find(pcb, p.rule_area, "/rule_area")?.clone();
        if let Some(name) = &p.name {
            area.name = unique_name(pcb, name, Some(area.uuid))?;
        }
        if let Some(shape) = p.shape {
            area.shape = shape;
        }
        if let Some(given) = &p.vertices {
            crate::lock::refuse(pcb, [area.uuid], p.include_locked, "reshape")?;
            area.vertices = outline(vertices(given))?;
        }
        if Some(&area) == pcb.rule_area(area.uuid) {
            return Ok(());
        }
        cx.tx()?
            .replace(Object::RuleArea(InDocument::new(document, area)))?;
        Ok(())
    }
}

struct Reorder;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReorderParams {
    /// The Rule Area to move.
    pub rule_area: Uuid,
    /// The Rule Area it goes just above; left out, it goes to the bottom (lowest rank).
    #[serde(default)]
    pub before: Option<Uuid>,
}

impl Command for Reorder {
    const META: Meta = Meta {
        id: "pcb.rule_area.reorder",
        title: "Reorder Rule Area",
        description: "Moves one Rule Area in the rank order, just above `before` or to the \
                      bottom, and renumbers the ranks from 1 (the highest). Where areas \
                      overlap, the highest-ranked one that sets a value wins.",
        category: "pcb",
        icon: "reorder",
        kind: Kind::Edit,
    };
    type Params = ReorderParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: ReorderParams) -> Result<(), CommandError> {
        let pcb = pcb(cx)?;
        let document = pcb.uuid;
        find(pcb, p.rule_area, "/rule_area")?;
        if let Some(before) = p.before {
            if before == p.rule_area {
                return Err(CommandError::invalid_params(
                    "/before",
                    "a Rule Area can't go before itself",
                ));
            }
            find(pcb, before, "/before")?;
        }
        let mut order: Vec<&RuleArea> = pcb.rule_areas().collect();
        let at = order.iter().position(|a| a.uuid == p.rule_area);
        let moved = order.remove(at.expect("found above"));
        let to = p
            .before
            .and_then(|before| order.iter().position(|a| a.uuid == before));
        order.insert(to.unwrap_or(order.len()), moved);
        let changed: Vec<RuleArea> = (order.iter().zip(1u32..))
            .filter(|(a, rank)| a.rank != *rank)
            .map(|(a, rank)| RuleArea {
                rank,
                ..(*a).clone()
            })
            .collect();
        let tx = cx.tx()?;
        for area in changed {
            tx.replace(Object::RuleArea(InDocument::new(document, area)))?;
        }
        Ok(())
    }
}

struct Delete;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteParams {
    /// The Rule Areas' UUIDs.
    pub rule_areas: Vec<Uuid>,
    /// Deletes locked Rule Areas too; without it a locked one refuses the whole Command.
    #[serde(default)]
    pub include_locked: bool,
}

/// What `pcb.rule_area.delete` returns.
#[derive(Debug, Serialize, JsonSchema)]
pub struct DeletedAreas {
    /// The Rule Areas deleted, sorted.
    pub deleted: Vec<Uuid>,
    /// The rule records deleted with them because they named one, sorted.
    pub records: Vec<Uuid>,
}

impl Command for Delete {
    const META: Meta = Meta {
        id: "pcb.rule_area.delete",
        title: "Delete Rule Area",
        description: "Deletes Rule Areas and, in the same step, the rule records that name \
                      them. Undo restores both.",
        category: "pcb",
        icon: "delete",
        kind: Kind::Edit,
    };
    type Params = DeleteParams;
    type Output = DeletedAreas;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: DeleteParams) -> Result<DeletedAreas, CommandError> {
        let pcb = pcb(cx)?;
        for (i, &uuid) in p.rule_areas.iter().enumerate() {
            find(pcb, uuid, &format!("/rule_areas/{i}"))?;
        }
        crate::lock::refuse(
            pcb,
            p.rule_areas.iter().copied(),
            p.include_locked,
            "delete",
        )?;
        let mut deleted = p.rule_areas;
        deleted.sort();
        deleted.dedup();
        let mut records: Vec<Uuid> = deleted
            .iter()
            .flat_map(|&area| naming_records(pcb, area))
            .map(|r| r.uuid)
            .collect();
        records.sort();
        records.dedup();
        let tx = cx.tx()?;
        for uuid in records.iter().chain(&deleted) {
            tx.remove(*uuid)?;
        }
        Ok(DeletedAreas { deleted, records })
    }
}
