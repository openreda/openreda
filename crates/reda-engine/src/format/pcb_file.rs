//! `<name>.redapcb`: the PCB Document.
//!
//! ```text
//! {
//!   "format": 5,
//!   "pcb": {"uuid":"…"},
//!   "layers": {"uuid":"…","layers":[
//!     {"uuid":"…","kind":"courtyard","side":"top"},
//!     …
//!     {"uuid":"…","kind":"board_outline"},
//!     {"uuid":"…","kind":"mechanical","name":"Dimensions","purpose":"dimensions"},
//!     …
//!   ]},
//!   "stackups": [
//!     {"uuid":"…","thickness":1600000,"entries":[
//!       {"layer":"…","thickness":35000},
//!       {"uuid":"…","kind":"core"},
//!       {"layer":"…","thickness":35000}
//!     ],"via_types":[{"uuid":"…","from":"…","to":"…","hole":300000,"diameter":{"start":600000}}],"finish":"ENIG","mask":{"top":{…},"bottom":{…}}}
//!   ],
//!   "board": {"uuid":"…"},
//!   "rules": [
//!     {"uuid":"…","kind":"clearance","scope":{},"values":{"value":160000}},
//!     {"uuid":"…","kind":"track_width","scope":{"net_class":"…"},"values":{"preferred":500000}},
//!     …
//!   ],
//!   "severities": {"clearance":"error",…},
//!   "board_outline": {"uuid":"…","vertices":[
//!     {"x":0,"y":0},
//!     …
//!   ]},
//!   "board_cutouts": [],
//!   "net_classes": [
//!     {"uuid":"…","name":"Power","rank":1}
//!   ],
//!   "nets": [
//!     {"uuid":"…","name":"GND","classes":["…"]}
//!   ],
//!   "diff_pairs": [
//!     {"uuid":"…","name":"USB","positive":"…","negative":"…","origin":"schematic"}
//!   ],
//!   "signal_paths": [
//!     {"uuid":"…","name":"DQ3_DQ3_R","start":{"component":"…","pad":"H3"},"end":{"via":"…"},"hops":[{"component":"…","from":"1","to":"2"}]}
//!   ],
//!   "matched_groups": [
//!     {"uuid":"…","name":"Byte 0","tolerance":"0.5mm","target":{"kind":"signal_path","id":"…"},"members":[{"kind":"net","id":"…","offset":"20mm"}]}
//!   ],
//!   "texts": [
//!     {"uuid":"…","layer":"…","text":"Demo","font":"Hershey Roman Simplex","position":{"x":0,"y":0},"height":1000000,"thickness":150000}
//!   ],
//!   "graphics": [
//!     {"uuid":"…","layer":"…","width":150000,"shape":{"kind":"line","from":{…},"to":{…}}}
//!   ],
//!   "dimensions": [
//!     {"uuid":"…","layer":"…","a":{"point":{…},"ref":{"object":"…","hotspot":"center"}},"b":{"point":{…}},"rotation":0,…}
//!   ],
//!   "footprint_copies": [
//!     {"uuid":"…","hash":"…","footprint":{…},"text":{…},"pads":[
//!       {"uuid":"…","number":"1",…}
//!     ],"graphics":[]}
//!   ],
//!   "footprints": [
//!     {"uuid":"…","component":{"uuid":"…"},"footprint":"…","at":{…},"rotation":0,"side":"top","designator":"R1","fields":{…},"pads":[
//!       {"pad":"…","net":"…"}
//!     ]}
//!   ],
//!   "tracks": [
//!     {"uuid":"…","layer":"…","net":"…","width":200000,"geometry":{"kind":"line","from":{…},"to":{…}}}
//!   ],
//!   "vias": [
//!     {"uuid":"…","at":{…},"net":"…","diameter":{"start":600000},"hole":300000,"span":{"from":"…","to":"…"}}
//!   ],
//!   "free_pads": [
//!     {"uuid":"…","kind":"plated_through_hole","shape":"circle","at":{…},"rotation":0,"width":6000000,"height":6000000,"hole":{…},"net":"…"}
//!   ],
//!   "output_origin": {"uuid":"…","at":{"x":0,"y":0}},
//!   "zones": [
//!     {"uuid":"…","layer":"…","net":"…","vertices":[
//!       {"x":0,"y":0},
//!       …
//!     ],"pour_over":"zones_only","remove_unconnected":true,"min_island_area":0,…}
//!   ],
//!   "keepouts": [
//!     {"uuid":"…","layer":"…","shape":"polygon","vertices":[
//!       {"x":0,"y":0},
//!       …
//!     ],"restrict":["tracks","vias","zones","smd_pads","tht_pads"]}
//!   ],
//!   "tuning_patterns": [
//!     {"uuid":"…","net":"…","layer":"…","shape":"accordion","settings":{"corner_style":"mitered","amplitude":{"max":2000000,"min":500000},"space":600000,"miter":50,"single_side":false},"aim":{"mode":"rules"},"outline":[…],"path":[{"kind":"line","from":{…},"to":{…}}],"segments":["…","…"]}
//!   ],
//!   "rule_areas": [
//!     {"uuid":"…","name":"BGA","rank":1,"shape":"polygon","vertices":[
//!       {"x":0,"y":0},
//!       …
//!     ]}
//!   ],
//!   "zone_cutouts": [
//!     {"uuid":"…","layer":"…","vertices":[
//!       {"x":0,"y":0},
//!       …
//!     ]}
//!   ],
//!   "waivers": [
//!     {"uuid":"…","check":"clearance","objects":["…","…"],"author":"Ada","created":1767225600000,"reason":"…"}
//!   ],
//!   "guides": [
//!     {"uuid":"…","kind":"line","at":{"x":0,"y":0},"angle":90000,"shown":true,"enabled":true,"locked":false}
//!   ],
//!   "grids": {"board":[
//!     {"uuid":"…","step_x":"0.5mm","step_y":"1.27mm","in_cycle":true,"default":true}
//!   ],"local":[
//!     {"uuid":"…","name":"Header","applies_to":"all","shown":true,"enabled":true,"locked":false,"shape":{"kind":"cartesian","origin":{…},"rotation":0,"step_x":"2.54mm","step_y":"2.54mm","width":20000000,"height":5000000}}
//!   ]}
//! }
//! ```
//!
//! `stackups` holds one Stackup in v0.1: copper `{layer, thickness, etch?, etch_inverted?}`
//! and dielectric `{uuid, thickness?}` entries top to bottom, with `finish`,
//! `finish_thickness`, `mask_color` and `silk_color` left out while unset, and the solder
//! mask the impedance solver reads, `mask {top, bottom}`, always present.
//! `rules` holds the design rule records, one per line: exactly one board-wide record per
//! kind, and the Net Class records. The Default Net Class is not stored: its values are
//! the board-wide records, and a Net lists only its other classes.
//! `diff_pairs` (the Differential Pairs, sorted by UUID, each naming its two Nets by UUID) is
//! left out while the board has none. `signal_paths` (the Signal Paths, sorted by UUID) is
//! left out while the board has none; an end is a Pad (`{component, pad}`: the Footprint
//! instance's UUID and the Pad number) or a Via (`{via}`), and a path whose end or hop no
//! longer resolves loads as it is, broken. `matched_groups` (the Matched Groups, sorted by
//! UUID) is left out while the board has none; a member is `{kind, id}` with an `offset`
//! left out for 0, and the tolerance and offsets are lengths or times as typed.
//! `board_outline` is left out while the board has none. `footprint_copies` (the part
//! table, rows shaped like a sheet file's `footprints`) and `footprints` (the Footprint
//! instances, each Pad's Net on its own line) are left out while the board has no
//! Footprints. `dimensions`, `tracks`, `vias`, `free_pads`, `zones`, `keepouts`,
//! `tuning_patterns`, `rule_areas`, `zone_cutouts`, `waivers` (of DRC Violations) and `guides` are left out while the board
//! has none, and `grids` while it has no Board Grids or Local Grids (each of its `board` and
//! `local` tables is left out while empty; `local` is in priority order, first wins),
//! `output_origin` while it is not set. A Keepout leaves out `layer` when it applies to every
//! copper Layer; a `line` Keepout adds its `width`. A Rule Area has a Keepout's shape keys
//! (always a `polygon`) and no `layer`; its `rank` is stored, 1 highest. Zone fills are never stored here: they
//! live in the `.reda/` cache.

use std::path::Path;

use reda_model::{
    BoardCutout, BoardGrid, BoardOutline, BoardSetup, DesignRule, DiffPair, Dimension,
    DrcSeverities, EdgeConnector, FootprintInstance, FreePad, Guide, InDocument, Keepout, LayerSet,
    LocalGrid, MatchedGroup, Net, NetClass, Object, OutputOrigin, PcbDocument, PcbGraphic, PcbText,
    RuleArea, SignalPath, Stackup, Track, TuningPattern, Uuid, Via, Waiver, Zone, ZoneCutout,
    ZoneNameScheme,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::sheet_file::FootprintCopyRow;
use super::{FORMAT, FileKind, LoadError, parse};
use crate::canonical::{CanonicalError, CanonicalWriter};

/// A REDA PCB Document file (`.redapcb`).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
#[schemars(title = "REDA PCB Document file")]
pub(crate) struct PcbFile {
    /// The file-format version. REDA writes only the current one.
    #[allow(dead_code, reason = "checked by the migration chain")]
    #[schemars(schema_with = "super::schema::format_version")]
    format: u32,
    /// The PCB Document's identity; it matches its entry in the Project file.
    pcb: PcbRow,
    /// The Layers, top to bottom. Objects name a Layer by its UUID.
    layers: LayerSet,
    /// The board's physical build: one Stackup in v0.1.
    stackups: Vec<Stackup>,
    /// The board setup's identity.
    board: BoardRow,
    /// The design rule records: one board-wide record per kind, and Net Class records.
    rules: Vec<DesignRule>,
    /// The severity of each DRC check.
    severities: DrcSeverities,
    /// The board's edge; left out while the board has none.
    #[serde(default)]
    board_outline: Option<BoardOutline>,
    /// Holes in the board material.
    board_cutouts: Vec<BoardCutout>,
    /// The Net Classes besides the Default Net Class, which is not stored.
    net_classes: Vec<NetClass>,
    /// The PCB Nets.
    nets: Vec<Net>,
    /// The Differential Pairs, sorted by UUID; left out while the board has none. Names
    /// are unique, a Net is in at most one pair, and a pair's two Nets differ.
    #[serde(default)]
    diff_pairs: Vec<DiffPair>,
    /// The Signal Paths, sorted by UUID; left out while the board has none. Names are
    /// unique. An end or hop that no longer resolves loads as it is: the path is broken.
    #[serde(default)]
    signal_paths: Vec<SignalPath>,
    /// The Matched Groups, sorted by UUID; left out while the board has none. Names are
    /// unique, and every member is on the board.
    #[serde(default)]
    matched_groups: Vec<MatchedGroup>,
    /// Free text on copper, silkscreen and Mechanical Layers.
    texts: Vec<PcbText>,
    /// Lines, arcs and rectangles on copper, silkscreen and Mechanical Layers.
    graphics: Vec<PcbGraphic>,
    /// The Dimensions; left out while the board has none. Their values are derived.
    #[serde(default)]
    dimensions: Vec<Dimension>,
    /// The part table: a copy of each Footprint in use, sorted by UUID.
    #[serde(default)]
    footprint_copies: Vec<FootprintCopyRow>,
    /// The placed Footprint instances, sorted by UUID.
    #[serde(default)]
    footprints: Vec<FootprintInstance>,
    /// The copper Track segments; left out while the board has none.
    #[serde(default)]
    tracks: Vec<Track>,
    /// The Vias; left out while the board has none.
    #[serde(default)]
    vias: Vec<Via>,
    /// Pads that belong to no Footprint, sorted by UUID; left out while there are none.
    #[serde(default)]
    free_pads: Vec<FreePad>,
    /// The Output Origin: the zero of a `relative` preset's Gerber, drill and CPL, and of
    /// the editor's coordinates and grid; left out while it is not set.
    #[serde(default)]
    output_origin: Option<OutputOrigin>,
    /// The copper Zones (outlines and settings, never fills); left out while the board
    /// has none.
    #[serde(default)]
    zones: Vec<Zone>,
    /// The Keepouts; left out while the board has none.
    #[serde(default)]
    keepouts: Vec<Keepout>,
    /// The Tuning Patterns, sorted by UUID; left out while the board has none. Each lists
    /// the ordered UUIDs of its segments, which are rows in `tracks` on its Net and Layer
    /// and listed by no other pattern. Loading never makes copper.
    #[serde(default)]
    tuning_patterns: Vec<TuningPattern>,
    /// The Rule Areas, sorted by UUID; left out while the board has none. Names and ranks
    /// are unique; rank 1 ranks highest.
    #[serde(default)]
    rule_areas: Vec<RuleArea>,
    /// The Zone Cutouts; left out while the board has none.
    #[serde(default)]
    zone_cutouts: Vec<ZoneCutout>,
    /// The Waivers of DRC Violations, sorted by UUID; left out while the board has none.
    #[serde(default)]
    waivers: Vec<Waiver>,
    /// The Guides the cursor snaps to, sorted by UUID; left out while the board has none.
    /// Editor aids: no output reads them.
    #[serde(default)]
    guides: Vec<Guide>,
    /// The grids stored with the board; left out while it has none.
    #[serde(default)]
    grids: Option<GridsFile>,
}

/// The PCB file's `grids`: the Board Grids, sorted by UUID, and the Local Grids in
/// priority order.
/// A Board Template's `grids` has the same shape.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct GridsFile {
    /// Grid steps saved with the board, offered in its grid cycle; at most one is the
    /// `default` a board opened with no view state starts on. Left out while empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) board: Vec<BoardGrid>,
    /// Areas of the board with their own grid, in priority order: where two overlap the
    /// first wins, and the everyday grid is last. Left out while empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) local: Vec<LocalGrid>,
}

impl GridsFile {
    /// Writes `grids`, `board` sorted by UUID and `local` in the order given (each table
    /// left out while empty, the whole key while both are).
    pub(super) fn write(
        w: &mut CanonicalWriter,
        mut board: Vec<BoardGrid>,
        local: Vec<LocalGrid>,
    ) -> Result<(), CanonicalError> {
        board.sort_by_key(|g| g.uuid);
        let grids = GridsFile { board, local };
        let children: Vec<&str> = [
            ("board", grids.board.is_empty()),
            ("local", grids.local.is_empty()),
        ]
        .into_iter()
        .filter(|(_, empty)| !empty)
        .map(|(key, _)| key)
        .collect();
        if children.is_empty() {
            return Ok(());
        }
        w.container_spread("grids", &grids, &children)
    }

    /// The Board Grids, and the Local Grids ranked in list order: the list is the
    /// priority.
    pub(super) fn into_rows(self) -> (Vec<BoardGrid>, Vec<LocalGrid>) {
        let local = (self.local.into_iter().zip(0..))
            .map(|(mut g, rank)| {
                g.rank = rank;
                g
            })
            .collect();
        (self.board, local)
    }
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PcbRow {
    #[schemars(schema_with = "super::schema::uuid")]
    uuid: Uuid,
}

#[derive(Debug, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct BoardRow {
    #[schemars(schema_with = "super::schema::uuid")]
    uuid: Uuid,
    /// How Zones with no typed name are named; left out for `NET_LXX_PXXX`.
    #[serde(default, skip_serializing_if = "ZoneNameScheme::is_default")]
    zone_name_scheme: ZoneNameScheme,
    /// Free text for the fab, copied into the Fab Notes; left out when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fab_notes: Option<String>,
    /// The card edge's bevel and selective hard gold; left out when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    edge_connector: Option<EdgeConnector>,
}

pub(crate) fn write_pcb_file(pcb: &PcbDocument) -> Result<Vec<u8>, CanonicalError> {
    let setup = pcb.setup();
    let mut w = CanonicalWriter::new(FORMAT);
    w.field("pcb", &PcbRow { uuid: pcb.uuid })?;
    w.container("layers", pcb.layers(), "layers")?;
    w.containers_by(
        "stackups",
        pcb.stackups(),
        |s| s.uuid,
        |s| match s.impedance_profiles.is_empty() {
            true => &["entries", "via_types"],
            false => &["entries", "via_types", "impedance_profiles"],
        },
    )?;
    w.field(
        "board",
        &BoardRow {
            uuid: setup.uuid,
            zone_name_scheme: setup.zone_name_scheme,
            fab_notes: setup.fab_notes.clone(),
            edge_connector: setup.edge_connector,
        },
    )?;
    w.table("rules", pcb.rules(), |r| r.uuid)?;
    w.field("severities", &setup.severities)?;
    if let Some(outline) = pcb.outline() {
        w.container("board_outline", outline, "vertices")?;
    }
    w.containers("board_cutouts", pcb.cutouts(), |c| c.uuid, "vertices")?;
    w.table("net_classes", pcb.net_classes(), |c| c.uuid)?;
    w.table("nets", pcb.nets(), |n| n.uuid)?;
    if pcb.diff_pairs().next().is_some() {
        w.table("diff_pairs", pcb.diff_pairs(), |p| p.uuid)?;
    }
    if pcb.signal_paths().next().is_some() {
        w.table("signal_paths", pcb.signal_paths(), |p| p.uuid)?;
    }
    if pcb.matched_groups().next().is_some() {
        w.table("matched_groups", pcb.matched_groups(), |g| g.uuid)?;
    }
    w.table("texts", pcb.texts(), |t| t.uuid)?;
    w.table("graphics", pcb.graphics(), |g| g.uuid)?;
    if pcb.dimensions().next().is_some() {
        w.table("dimensions", pcb.dimensions(), |d| d.uuid)?;
    }
    if pcb.footprint_copies().next().is_some() || pcb.footprints().next().is_some() {
        let copies = pcb.footprint_copies().map(FootprintCopyRow::of);
        w.containers_spread(
            "footprint_copies",
            copies,
            FootprintCopyRow::uuid,
            &["pads", "graphics", "texts"],
        )?;
        w.containers("footprints", pcb.footprints(), |f| f.uuid, "pads")?;
    }
    if pcb.tracks().next().is_some() {
        w.table("tracks", pcb.tracks(), |t| t.uuid)?;
    }
    if pcb.vias().next().is_some() {
        w.table("vias", pcb.vias(), |v| v.uuid)?;
    }
    if pcb.free_pads().next().is_some() {
        w.table("free_pads", pcb.free_pads(), |p| p.uuid)?;
    }
    if let Some(origin) = pcb.output_origin() {
        w.field("output_origin", origin)?;
    }
    if pcb.zones().next().is_some() {
        w.containers_by(
            "zones",
            pcb.zones(),
            |z| z.uuid,
            |z| {
                if z.follows_outline {
                    &[]
                } else {
                    &["vertices"]
                }
            },
        )?;
    }
    if pcb.keepouts().next().is_some() {
        w.containers("keepouts", pcb.keepouts(), |k| k.uuid, "vertices")?;
    }
    if pcb.tuning_patterns().next().is_some() {
        w.table("tuning_patterns", pcb.tuning_patterns(), |p| p.uuid)?;
    }
    if pcb.rule_areas().next().is_some() {
        w.containers("rule_areas", pcb.rule_areas(), |a| a.uuid, "vertices")?;
    }
    if pcb.zone_cutouts().next().is_some() {
        w.containers("zone_cutouts", pcb.zone_cutouts(), |c| c.uuid, "vertices")?;
    }
    if pcb.waivers().next().is_some() {
        w.table("waivers", pcb.waivers(), |r| r.uuid)?;
    }
    if pcb.guides().next().is_some() {
        w.table("guides", pcb.guides(), |g| g.uuid)?;
    }
    GridsFile::write(
        &mut w,
        pcb.board_grids().cloned().collect(),
        pcb.local_grids().cloned().collect(),
    )?;
    Ok(w.finish())
}

/// Reads a PCB file, checks it is the Document the Project file says it is, and returns its
/// objects for the loader to insert.
pub(crate) fn read_pcb_file(
    path: &Path,
    bytes: &[u8],
    expected: Uuid,
) -> Result<Vec<Object>, LoadError> {
    let file: PcbFile = parse(FileKind::Pcb, path, bytes)?;
    if file.pcb.uuid != expected {
        return Err(LoadError::Invalid(
            path.to_owned(),
            format!(
                "holds PCB Document {} but the Project file lists it as {expected}",
                file.pcb.uuid
            ),
        ));
    }
    let doc = expected;
    let mut objects = vec![
        Object::LayerSet(InDocument::new(doc, file.layers)),
        Object::BoardSetup(InDocument::new(
            doc,
            BoardSetup {
                uuid: file.board.uuid,
                severities: file.severities,
                zone_name_scheme: file.board.zone_name_scheme,
                fab_notes: file.board.fab_notes,
                edge_connector: file.board.edge_connector,
            },
        )),
    ];
    objects.extend(
        file.stackups
            .into_iter()
            .map(|s| Object::Stackup(InDocument::new(doc, s))),
    );
    objects.extend(
        file.rules
            .into_iter()
            .map(|r| Object::DesignRule(InDocument::new(doc, r))),
    );
    objects.extend(
        file.board_outline
            .map(|o| Object::BoardOutline(InDocument::new(doc, o))),
    );
    objects.extend(
        file.board_cutouts
            .into_iter()
            .map(|c| Object::BoardCutout(InDocument::new(doc, c))),
    );
    objects.extend(
        file.net_classes
            .into_iter()
            .map(|c| Object::NetClass(InDocument::new(doc, c))),
    );
    objects.extend(
        file.nets
            .into_iter()
            .map(|n| Object::Net(InDocument::new(doc, n))),
    );
    objects.extend(
        file.diff_pairs
            .into_iter()
            .map(|p| Object::DiffPair(InDocument::new(doc, p))),
    );
    objects.extend(
        file.signal_paths
            .into_iter()
            .map(|p| Object::SignalPath(InDocument::new(doc, p))),
    );
    objects.extend(
        file.matched_groups
            .into_iter()
            .map(|g| Object::MatchedGroup(InDocument::new(doc, g))),
    );
    objects.extend(
        file.texts
            .into_iter()
            .map(|t| Object::PcbText(InDocument::new(doc, t))),
    );
    objects.extend(
        file.graphics
            .into_iter()
            .map(|g| Object::PcbGraphic(InDocument::new(doc, g))),
    );
    objects.extend(
        file.dimensions
            .into_iter()
            .map(|d| Object::Dimension(InDocument::new(doc, d))),
    );
    for row in file.footprint_copies {
        let copy = row
            .into_copy()
            .map_err(|why| LoadError::Invalid(path.to_owned(), why))?;
        objects.push(Object::FootprintCopy(InDocument::new(doc, copy)));
    }
    for f in &file.footprints {
        if let Some(why) = f.appearance.problem() {
            let why = format!("Footprint {}: {why}", f.uuid);
            return Err(LoadError::Invalid(path.to_owned(), why));
        }
    }
    objects.extend(
        file.footprints
            .into_iter()
            .map(|f| Object::FootprintInstance(InDocument::new(doc, f))),
    );
    objects.extend(
        file.tracks
            .into_iter()
            .map(|t| Object::Track(InDocument::new(doc, t))),
    );
    objects.extend(
        file.vias
            .into_iter()
            .map(|v| Object::Via(InDocument::new(doc, v))),
    );
    objects.extend(
        file.free_pads
            .into_iter()
            .map(|p| Object::FreePad(InDocument::new(doc, p))),
    );
    objects.extend(
        file.output_origin
            .map(|o| Object::OutputOrigin(InDocument::new(doc, o))),
    );
    objects.extend(
        file.zones
            .into_iter()
            .map(|z| Object::Zone(InDocument::new(doc, z))),
    );
    objects.extend(
        file.keepouts
            .into_iter()
            .map(|k| Object::Keepout(InDocument::new(doc, k))),
    );
    objects.extend(
        file.tuning_patterns
            .into_iter()
            .map(|p| Object::TuningPattern(InDocument::new(doc, p))),
    );
    objects.extend(
        file.rule_areas
            .into_iter()
            .map(|a| Object::RuleArea(InDocument::new(doc, a))),
    );
    objects.extend(
        file.zone_cutouts
            .into_iter()
            .map(|c| Object::ZoneCutout(InDocument::new(doc, c))),
    );
    objects.extend(
        file.waivers
            .into_iter()
            .map(|w| Object::Waiver(InDocument::new(doc, w))),
    );
    objects.extend(
        file.guides
            .into_iter()
            .map(|g| Object::Guide(InDocument::new(doc, g))),
    );
    if let Some(grids) = file.grids {
        let (board, local) = grids.into_rows();
        objects.extend((board.into_iter()).map(|g| Object::BoardGrid(InDocument::new(doc, g))));
        objects.extend((local.into_iter()).map(|g| Object::LocalGrid(InDocument::new(doc, g))));
    }
    for object in &mut objects {
        normalise_rotations(object);
    }
    for object in &objects {
        reda_model::text::check_object(object)
            .map_err(|why| LoadError::Invalid(path.to_owned(), why))?;
    }
    Ok(objects)
}

/// Brings the board's placement rotations into `[0°, 360°)`, so a rotation stored as 360°
/// loads as 0° and needs no check. It is not an edit: the next save writes the normal form.
fn normalise_rotations(object: &mut Object) {
    match object {
        Object::FootprintInstance(f) => {
            f.object.rotation = f.object.rotation.normalized();
            for o in &mut f.object.text_overrides {
                o.rotation = o.rotation.map(|r| r.normalized());
            }
        }
        Object::FreePad(p) => p.object.rotation = p.object.rotation.normalized(),
        Object::PcbText(t) => t.object.rotation = t.object.rotation.normalized(),
        _ => {}
    }
}
