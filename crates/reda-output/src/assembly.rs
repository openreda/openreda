//! The assembly files: the CSV BOM and CPL (pick and place) of a PCB Document.
//!
//! Both read the PCB Document's Footprint instances, which carry their Component's
//! Designator, fields, In BOM, In CPL and Not Fitted: the BOM lists those In BOM, the CPL
//! those In CPL, whatever their Component Type. The CPL never lists a Not Fitted one, the
//! BOM only on its own rows when the preset's `not_fitted` is `list`. The one exception is a Mechanical Component on a sheet with no Footprint (a screw), which
//! the BOM reads from the sheet. The columns are a Fab Preset's mapping; a column with
//! nothing to say for a file (a position in the BOM) is left blank.

use reda_model::geom::{Millideg, Nm, Point};
use reda_model::text::display;
use reda_model::{
    BottomPosition, BottomRotation, Column, ColumnSource, ComponentType, CplSettings, CplUnits,
    FabPreset, Fields, FootprintCopy, FootprintInstance, MountValues, PadKind, PcbDocument,
    PlacementCorrection, PlacementMatch, Project, Side, Uuid,
};
use reda_pcb::natural_cmp;
use reda_pcb::placed::Frame;

mod bom;

pub use bom::{Bom, MissingField, bom_file};

use crate::BoardInstance;
use crate::gerber::degrees;
use crate::plot::OutputFile;

/// The CPL of the board `instances`: one row per placed part in natural Designator order,
/// with `cpl`'s columns, units and bottom-side conventions. Positions come from the instance
/// transform; rotation is in degrees counter-clockwise as the Footprint is turned from its
/// IPC-7351 zero orientation. The mount column is spelled with `mount`, the preset's
/// `mount_values`, as in the BOM.
pub fn cpl_file(
    project: &Project,
    instances: &[BoardInstance<'_>],
    cpl: &CplSettings,
    mount: &MountValues,
) -> OutputFile {
    cpl_output(project, &cpl_table(project, instances, cpl, mount))
}

fn cpl_output(project: &Project, table: &Table) -> OutputFile {
    OutputFile {
        name: format!("{}-CPL.csv", project.props().name),
        function: "cpl",
        bytes: table.csv(),
        attributes: None,
    }
}

/// A table using standalone CPL settings without a Fab Preset's corrections.
pub fn cpl_table(
    _project: &Project,
    instances: &[BoardInstance<'_>],
    cpl: &CplSettings,
    mount: &MountValues,
) -> Table {
    build_cpl(instances, cpl, mount, &[], &[]).table
}

/// The export cells and the placement information explaining each row in the preview.
pub struct Cpl {
    pub table: Table,
    pub placements: Vec<CplPlacement>,
}

impl Cpl {
    pub fn for_preset(instances: &[BoardInstance<'_>], preset: &FabPreset) -> Self {
        build_cpl(
            instances,
            &preset.cpl,
            &preset.bom.mount_values,
            &preset.placement_corrections,
            &preset.bom.required_fields,
        )
    }

    pub fn file(&self, project: &Project) -> OutputFile {
        cpl_output(project, &self.table)
    }
}

/// The matched row (zero-based in the preset) and the starting match for Add correction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CplPlacement {
    pub stored_rotation: Millideg,
    pub written_rotation: Millideg,
    pub matched: Option<usize>,
    pub suggested_match: PlacementMatch,
}

fn build_cpl(
    instances: &[BoardInstance<'_>],
    cpl: &CplSettings,
    mount: &MountValues,
    corrections: &[PlacementCorrection],
    required: &[String],
) -> Cpl {
    let mut placements = Vec::new();
    let rows = instances
        .iter()
        .flat_map(|board| {
            cpl_parts(board.pcb, cpl.exclude_through_hole)
                .into_iter()
                .map(move |(instance, part)| (board, instance, part))
        })
        .enumerate()
        .map(|(i, (board, instance, part))| {
            let package = part
                .copy
                .expect("CPL parts have a Footprint")
                .footprint
                .name
                .as_str();
            let matched = match_correction(corrections, package, part.fields);
            let correction = matched.map(|i| &corrections[i]);
            let offset = correction
                .and_then(|row| row.adjustment().offset)
                .unwrap_or_default();
            let at = Positions::of(board, instance, offset);
            let bottom = instance.side == Side::Bottom;
            let stored = board.transform.angle(instance.rotation);
            let base = match (bottom, cpl.bottom_rotation) {
                (false, _) | (true, BottomRotation::Stored) => stored,
                (true, BottomRotation::Plus180) => stored + Millideg(180_000),
                (true, BottomRotation::Negate) => -stored,
            };
            let delta = correction.map_or(Millideg::ZERO, |r| r.adjustment().rotation.normalized());
            let written = (base + delta).normalized();
            let suggested_match = required
                .iter()
                .find_map(|name| {
                    let value = field(part.fields, name).trim();
                    (!value.is_empty()).then(|| PlacementMatch::Field {
                        field: name.clone(),
                        value: value.to_owned(),
                    })
                })
                .unwrap_or_else(|| PlacementMatch::Footprint {
                    footprint: package.to_owned(),
                });
            placements.push(CplPlacement {
                stored_rotation: instance.rotation,
                written_rotation: written,
                matched,
                suggested_match,
            });
            let position = |p: Point, x: bool| {
                let flip = bottom
                    && match cpl.bottom_position {
                        BottomPosition::TopView => false,
                        BottomPosition::NegateX => x,
                        BottomPosition::NegateY => !x,
                    };
                let v = if x { p.x } else { p.y };
                length(if flip { Nm(-v.0) } else { v }, cpl.units, cpl.unit_suffix)
            };
            cpl.columns
                .iter()
                .map(|c| match &c.source {
                    ColumnSource::Line => (i + 1).to_string(),
                    ColumnSource::Quantity => "1".into(),
                    ColumnSource::Designator => instance.designator.clone(),
                    ColumnSource::CentreX => position(at.centre, true),
                    ColumnSource::CentreY => position(at.centre, false),
                    ColumnSource::OriginX => position(at.origin, true),
                    ColumnSource::OriginY => position(at.origin, false),
                    ColumnSource::Pad1X => position(at.pad1, true),
                    ColumnSource::Pad1Y => position(at.pad1, false),
                    ColumnSource::Side => match instance.side {
                        Side::Top => cpl.side_values.top.clone(),
                        Side::Bottom => cpl.side_values.bottom.clone(),
                    },
                    ColumnSource::Rotation => degrees(written),
                    source => part.describe(source, mount),
                })
                .collect()
        });
    Cpl {
        table: Table::new(&cpl.columns, rows),
        placements,
    }
}

fn match_correction(rows: &[PlacementCorrection], package: &str, fields: &Fields) -> Option<usize> {
    let mut footprint_row = None;
    for (i, row) in rows.iter().enumerate() {
        match row {
            PlacementCorrection::Field {
                field: name, value, ..
            } => {
                let value = value.trim();
                if !value.is_empty()
                    && field(fields, name).trim().to_lowercase() == value.to_lowercase()
                {
                    return Some(i);
                }
            }
            PlacementCorrection::Footprint { footprint, .. }
                if footprint_row.is_none() && matches_package(footprint, package) =>
            {
                footprint_row = Some(i);
            }
            _ => {}
        }
    }
    footprint_row
}

/// Whole-name, case-insensitive match. Only `*` has special meaning.
fn matches_package(pattern: &str, name: &str) -> bool {
    let pattern = pattern.to_lowercase();
    let name = name.to_lowercase();
    let mut pieces = pattern.split('*');
    let first = pieces.next().unwrap_or_default();
    let Some(last) = pieces.next_back() else {
        return first == name;
    };
    let Some(mut name) = name.strip_prefix(first).and_then(|s| s.strip_suffix(last)) else {
        return false;
    };
    for part in pieces {
        let Some((_, tail)) = name.split_once(part) else {
            return false;
        };
        name = tail;
    }
    true
}

/// An assembly file's cells: the header row and the rows under it, unquoted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Table {
    pub header: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

impl Table {
    fn new(columns: &[Column], rows: impl Iterator<Item = Vec<String>>) -> Table {
        Table {
            header: columns.iter().map(|c| c.header.clone()).collect(),
            rows: rows.collect(),
        }
    }

    /// The CSV file: the header row, then the rows, each line ending in `\n`.
    pub fn csv(&self) -> Vec<u8> {
        let mut out = String::new();
        for cells in std::iter::once(&self.header).chain(&self.rows) {
            let cells: Vec<String> = cells.iter().map(|c| quote(c)).collect();
            out.push_str(&cells.join(","));
            out.push('\n');
        }
        out.into_bytes()
    }
}

/// A placed part's three CPL positions, in output coordinates.
struct Positions {
    /// The centre of the box around its copper Pads (non-plated holes left out), boxed
    /// in the Footprint's frame; its origin when it has no copper Pads.
    centre: Point,
    /// The Footprint's origin.
    origin: Point,
    /// Pad 1's anchor; the origin when it has no Pad 1.
    pad1: Point,
}

impl Positions {
    fn of(board: &BoardInstance<'_>, instance: &FootprintInstance, offset: Point) -> Positions {
        let frame = Frame::of(instance);
        let pads = board
            .pcb
            .footprint_copy(instance.footprint)
            .map_or(&[][..], |copy| &copy.footprint.pads[..]);
        let copper = pads
            .iter()
            .filter(|p| p.kind != PadKind::NonPlated)
            .map(|p| p.bounds())
            .reduce(|a, b| a.union(b));
        let local_origin = Point::default();
        let centre = copper.map_or(local_origin, |b| b.center());
        let pad1 = pads
            .iter()
            .find(|p| p.number == "1")
            .map_or(local_origin, |p| p.at);
        let out = |local: Point| board.transform.point(frame.point(local));
        Positions {
            centre: out(centre + offset),
            origin: out(local_origin),
            pad1: out(pad1),
        }
    }
}

/// A CPL position: 6 decimals in `units`, rounded half away from zero, then the unit
/// when `suffix` is on.
fn length(nm: Nm, units: CplUnits, suffix: bool) -> String {
    // Millionths of the unit = nm × num / den.
    let (num, den, unit) = match units {
        CplUnits::Mm => (1, 1, "mm"),
        CplUnits::Mil => (10_000, 254, "mil"),
        CplUnits::In => (10, 254, "in"),
    };
    let scaled = i128::from(nm.0) * num;
    let micro = (scaled.abs() * 2 + den) / (den * 2);
    let sign = if scaled < 0 && micro != 0 { "-" } else { "" };
    let suffix = if suffix { unit } else { "" };
    format!(
        "{sign}{}.{:06}{suffix}",
        micro / 1_000_000,
        micro % 1_000_000
    )
}

/// A part that goes into the BOM or CPL: a Footprint instance with its Footprint copy, or
/// for the BOM a footprintless Mechanical Component on a sheet.
struct Fitted<'a> {
    designator: &'a str,
    fields: &'a Fields,
    /// Left out for a Component with no Footprint.
    copy: Option<&'a FootprintCopy>,
    /// The Library Part, when its Component is on a sheet.
    part: Option<Uuid>,
    component_type: ComponentType,
    not_fitted: bool,
    /// The Footprint instance it is, if any.
    instance: Option<Uuid>,
}

impl<'a> Fitted<'a> {
    fn instance(pcb: &'a PcbDocument, instance: &'a FootprintInstance) -> Option<Fitted<'a>> {
        Some(Fitted {
            designator: &instance.designator,
            fields: &instance.fields,
            copy: Some(pcb.footprint_copy(instance.footprint)?),
            part: None,
            component_type: instance.component_type,
            not_fitted: instance.not_fitted,
            instance: Some(instance.uuid),
        })
    }

    /// Whether its Footprint has a plated through-hole Pad.
    fn through_hole(&self) -> bool {
        self.copy.is_some_and(|copy| {
            copy.footprint
                .pads
                .iter()
                .any(|p| p.kind == PadKind::PlatedThroughHole)
        })
    }

    /// The value of a column the BOM and CPL fill the same way. A part with no Footprint
    /// leaves the Footprint and mount type blank; a Footprint with any plated through-hole
    /// Pad is `mount.tht`, any other `mount.smt`. The fitted column says "Fitted" or
    /// "Not Fitted".
    fn describe(&self, source: &ColumnSource, mount: &MountValues) -> String {
        match (source, self.copy) {
            (ColumnSource::Value, _) => display(&self.fields.value).into_owned(),
            (ColumnSource::Footprint, Some(copy)) => copy.footprint.name.clone(),
            (ColumnSource::Mount, Some(_)) => if self.through_hole() {
                &mount.tht
            } else {
                &mount.smt
            }
            .clone(),
            (ColumnSource::Fitted, _) => if self.not_fitted {
                "Not Fitted"
            } else {
                "Fitted"
            }
            .into(),
            (ColumnSource::Field(name), _) => display(field(self.fields, name)).into_owned(),
            _ => String::new(),
        }
    }
}

/// The field a preset column names: a built-in field by any case (`MPN` is `mpn`),
/// otherwise the free-form field of that name, exactly or else ignoring case.
fn field<'a>(fields: &'a Fields, name: &str) -> &'a str {
    let lower = name.to_ascii_lowercase();
    if Fields::BUILT_IN.contains(&lower.as_str()) {
        return fields.get(&lower);
    }
    fields
        .custom
        .iter()
        .find(|f| f.name == name)
        .or_else(|| {
            fields
                .custom
                .iter()
                .find(|f| f.name.eq_ignore_ascii_case(name))
        })
        .map_or("", |f| f.value.as_str())
}

/// What the CPL lists, in natural Designator order: every Footprint instance In CPL and
/// not Not Fitted, leaving out those with a plated through-hole Pad when
/// `exclude_through_hole` is on.
fn cpl_parts(
    pcb: &PcbDocument,
    exclude_through_hole: bool,
) -> Vec<(&FootprintInstance, Fitted<'_>)> {
    let mut parts: Vec<_> = pcb
        .footprints()
        .filter(|i| i.in_cpl && !i.not_fitted)
        .filter_map(|i| Some((i, Fitted::instance(pcb, i)?)))
        .filter(|(_, part)| !(exclude_through_hole && part.through_hole()))
        .collect();
    parts.sort_by(|a, b| {
        natural_cmp(&a.0.designator, &b.0.designator).then(a.0.uuid.cmp(&b.0.uuid))
    });
    parts
}

/// A CSV cell, quoted (with inner quotes doubled) when it holds a comma, a quote or a line
/// break.
fn quote(cell: &str) -> String {
    if cell.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", cell.replace('"', "\"\""))
    } else {
        cell.to_owned()
    }
}
