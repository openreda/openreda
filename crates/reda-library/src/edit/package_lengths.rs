//! `library.part.import_package_lengths`: fills a Part's Pins with the in-package length
//! and delay a vendor publishes per package, from a CSV of pin, length and delay.

use std::collections::BTreeSet;

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Meta, Registry, Unavailable,
};
use reda_model::geom::{LengthOrTime, Nm};
use reda_model::{PinPads, Uuid};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::edit_part;
use super::part::pin_map;

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(ImportPackageLengths);
}

pub struct ImportPackageLengths;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportPackageLengthsParams {
    /// The open Part.
    pub part: Uuid,
    /// The CSV text: one row per Pin of pin number, length and delay.
    pub csv: String,
}

#[derive(Serialize, JsonSchema)]
pub struct ImportPackageLengthsResult {
    /// How many Pins the CSV listed.
    pub pins: usize,
}

impl Command for ImportPackageLengths {
    const META: Meta = Meta {
        id: "library.part.import_package_lengths",
        title: "Import Package Lengths",
        description: "Fills an open Part's Pins with their in-package length and delay \
                      from CSV text whose rows are pin number, length, delay, as FPGA \
                      vendors publish them per package. A first row whose first cell is \
                      `pin` is a header. A value may carry its unit (`1.25mm`, `8ps`); a bare \
                      number is a length in mm or a delay in ps. An empty cell leaves that \
                      Pin without the value. Pins the CSV does not list keep theirs.",
        category: "library",
        icon: "part_edit",
        kind: Kind::Edit,
    };
    type Params = ImportPackageLengthsParams;
    type Output = ImportPackageLengthsResult;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        cx.elements()
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ImportPackageLengthsParams,
    ) -> Result<ImportPackageLengthsResult, CommandError> {
        let rows = parse(&p.csv).map_err(|e| CommandError::invalid_params("/csv", e))?;
        let count = rows.len();
        edit_part(cx, p.part, |part| {
            let mut pins = std::mem::take(&mut part.pin_map.pins);
            for row in rows {
                let at = match pins.iter().position(|e| e.pin == row.pin) {
                    Some(at) => at,
                    None => {
                        pins.push(PinPads {
                            pin: row.pin.clone(),
                            pads: None,
                            package_length: None,
                            package_delay: None,
                        });
                        pins.len() - 1
                    }
                };
                pins[at].package_length = row.length;
                pins[at].package_delay = row.delay;
            }
            pins.retain(|e| !e.is_empty());
            let unconnected = std::mem::take(&mut part.pin_map.unconnected);
            part.pin_map = pin_map(pins, unconnected)?;
            Ok(())
        })?;
        Ok(ImportPackageLengthsResult { pins: count })
    }
}

/// One CSV row: a Pin and its values.
#[derive(Debug, PartialEq)]
struct Row {
    pin: String,
    length: Option<Nm>,
    delay: Option<i64>,
}

/// The rows of `csv`, or what is wrong, naming the line.
fn parse(csv: &str) -> Result<Vec<Row>, String> {
    let mut rows = Vec::new();
    let mut seen = BTreeSet::new();
    let mut first = true;
    for (i, line) in csv.lines().enumerate() {
        let line_no = i + 1;
        let cells = cells(line).map_err(|e| format!("line {line_no}: {e}"))?;
        if cells.iter().all(|c| c.trim().is_empty()) {
            continue;
        }
        let cell = |n: usize| cells.get(n).map_or("", |c| c.trim());
        if std::mem::take(&mut first) && cell(0).eq_ignore_ascii_case("pin") {
            continue;
        }
        let pin = cell(0);
        if pin.is_empty() {
            return Err(format!("line {line_no}: the Pin number is empty"));
        }
        if !seen.insert(pin.to_owned()) {
            return Err(format!("line {line_no}: Pin {pin} is listed twice"));
        }
        let length = value(cell(1), "mm")
            .and_then(|v| match v {
                None => Ok(None),
                Some(v) => v
                    .length()
                    .map(Some)
                    .ok_or_else(|| format!("{:?} is a time, not a length", cell(1))),
            })
            .map_err(|e| format!("line {line_no}: {e}"))?;
        let delay = value(cell(2), "ps")
            .and_then(|v| match v {
                None => Ok(None),
                Some(v) => v
                    .time_fs()
                    .map(Some)
                    .ok_or_else(|| format!("{:?} is a length, not a delay", cell(2))),
            })
            .map_err(|e| format!("line {line_no}: {e}"))?;
        if length.is_some_and(|l| l.0 < 0) || delay.is_some_and(|d| d < 0) {
            return Err(format!("line {line_no}: a value can't be negative"));
        }
        rows.push(Row {
            pin: pin.to_owned(),
            length,
            delay,
        });
    }
    Ok(rows)
}

/// A cell's value: none when empty, `unit` when the cell is a bare number.
fn value(cell: &str, unit: &str) -> Result<Option<LengthOrTime>, String> {
    if cell.is_empty() {
        return Ok(None);
    }
    let bare = cell.parse::<f64>().is_ok();
    let text = if bare {
        format!("{cell}{unit}")
    } else {
        cell.to_owned()
    };
    LengthOrTime::parse(&text)
        .map(Some)
        .map_err(|e| e.to_string())
}

/// The cells of one CSV line: separated by commas, a cell in double quotes may hold
/// commas, and a doubled quote inside one is a quote.
fn cells(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, quoted) {
            ('"', true) if chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            ('"', true) => quoted = false,
            ('"', false) if cell.trim().is_empty() => {
                cell.clear();
                quoted = true;
            }
            (',', false) => out.push(std::mem::take(&mut cell)),
            (c, _) => cell.push(c),
        }
    }
    if quoted {
        return Err("a quoted cell is not closed".into());
    }
    out.push(cell);
    Ok(out)
}
