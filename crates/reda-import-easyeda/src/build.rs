//! A read device made into REDA elements, and the user's Model attached as a Model Body.

use reda_library::check_element_name;
use reda_model::geom::Nm;
use reda_model::{
    Body, ComponentType, Footprint, FootprintGraphic, FootprintLayer, FootprintText, ModelBody,
    Part, Pin, PinMap, Provenance, Symbol, SymbolGraphic, Unit, Uuid,
};

use crate::report::{Dropped, Height, HeightSource, ModelReport, ModelStatus, Report};
use crate::source::{Device, ModelRef};
use crate::{AttachedModel, ImportError, ImportOptions, Imported, SERVICE, TERMS_URL};

const COURTYARD_NOTE: &str = "EasyEDA has no dependable courtyard, so the Courtyard is the \
                              rectangle around the Pads and the Component Shape outline, \
                              grown by 0.25 mm";

const NO_COURTYARD_NOTE: &str = "the footprint has no Pads or Component Shape to draw a \
                                 Courtyard around, so it has none";

/// The `-H<mm>` part of a 3D model title, LCSC's naming convention: the last `H` that
/// follows `-` or `_` and is followed by a number, as in `D0402_L1.0-W0.5-H0.5`.
pub fn height_from_title(title: &str) -> Option<Nm> {
    let bytes = title.as_bytes();
    let mut found = None;
    for (i, _) in title.match_indices(['H', 'h']) {
        if i == 0 || !matches!(bytes[i - 1], b'-' | b'_') {
            continue;
        }
        let rest = &title[i + 1..];
        let end = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let number = rest[..end].trim_end_matches('.');
        let followed = rest[end..]
            .chars()
            .next()
            .is_none_or(|c| matches!(c, '-' | '_' | ' ' | '('));
        if let Ok(mm) = number.parse::<f64>()
            && followed
            && mm > 0.0
            && mm < 1000.0
        {
            found = Some(Nm((mm * 1e6).round() as i64));
        }
    }
    found
}

/// `name` made usable as an element name, which is also a file stem.
fn file_name(name: &str) -> String {
    const RESERVED: &[char] = &['/', '\\', '<', '>', ':', '"', '|', '?', '*'];
    let mut out: String = name
        .trim()
        .chars()
        .map(|c| {
            if RESERVED.contains(&c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    while out.ends_with(['.', ' ']) {
        out.pop();
    }
    if out.trim().is_empty() || out == "." || out == ".." {
        return "Imported".into();
    }
    out
}

/// The designator prefix: `U?` and `U1` both give `U`; nothing gives `U`.
fn designator_prefix(pre: &str) -> String {
    let prefix = pre
        .trim()
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(|c: char| c == '?' || c.is_ascii_digit());
    if prefix.is_empty() {
        "U".into()
    } else {
        prefix.into()
    }
}

fn unit_name(n: usize) -> String {
    match n {
        1..=26 => char::from(b'A' + (n - 1) as u8).to_string(),
        _ => format!("U{n}"),
    }
}

pub fn build(
    device: &Device,
    options: &ImportOptions,
    new_id: &mut dyn FnMut() -> Uuid,
) -> Result<Imported, ImportError> {
    let source = &device.part;
    let provenance = Provenance {
        service: SERVICE.into(),
        terms_url: TERMS_URL.into(),
        copyright: Vec::new(),
    };
    let name = match &options.name {
        Some(name) => {
            check_element_name(name).map_err(|why| {
                ImportError::new(format!("the Part name {name:?} cannot be used: {why}"))
            })?;
            name.clone()
        }
        None => file_name(&device.title),
    };

    // The Symbol: one Unit per document, Pins and drawing on theirs.
    let symbol_uuid = new_id();
    let unit_count = source.symbol.units.len().max(1);
    let units: Vec<Unit> = (1..=unit_count)
        .map(|n| Unit {
            uuid: new_id(),
            name: unit_name(n),
        })
        .collect();
    let mut pins = Vec::new();
    let mut graphics = Vec::new();
    for (unit, drawn) in units.iter().zip(&source.symbol.units) {
        for p in &drawn.pins {
            pins.push(Pin {
                uuid: new_id(),
                unit: unit.uuid,
                name: p.name.clone(),
                number: p.number.clone(),
                electrical_type: p.electrical_type,
                at: p.at,
                rotation: p.rotation,
                length: p.length,
                name_visible: p.name_visible,
                number_visible: p.number_visible,
                description: String::new(),
                inside_edge: p.inside_edge,
                outside_edge: p.outside_edge,
            });
        }
        for g in &drawn.graphics {
            graphics.push(SymbolGraphic {
                uuid: new_id(),
                unit: unit.uuid,
                shape: g.shape.clone(),
                width: g.width,
                fill: g.fill,
            });
        }
    }
    pins.sort_by_key(|p| p.uuid);
    graphics.sort_by_key(|g| g.uuid);
    let symbol = Symbol {
        uuid: symbol_uuid,
        name: name.clone(),
        description: String::new(),
        designator_prefix: designator_prefix(&source.prefix),
        units,
        pins,
        graphics,
        provenance: Some(Box::new(provenance.clone())),
    };

    // The Footprint, with its Courtyard.
    let fp = &source.footprint;
    let footprint_uuid = new_id();
    let mut pads: Vec<_> = fp
        .pads
        .iter()
        .map(|p| reda_model::Pad {
            uuid: new_id(),
            ..p.clone()
        })
        .collect();
    pads.sort_by_key(|p| p.uuid);
    let mut footprint_graphics: Vec<FootprintGraphic> = fp
        .graphics
        .iter()
        .map(|(layer, g)| FootprintGraphic {
            uuid: new_id(),
            layer: *layer,
            shape: g.shape.clone(),
            width: g.width,
            fill: g.fill,
        })
        .collect();
    let courtyard = crate::courtyard::rect(&fp.pads, &fp.component_shape);
    let courtyard_note = match &courtyard {
        Some(_) => COURTYARD_NOTE,
        None => NO_COURTYARD_NOTE,
    };
    if let Some(shape) = courtyard {
        footprint_graphics.push(FootprintGraphic {
            uuid: new_id(),
            layer: FootprintLayer::CourtyardTop,
            shape,
            width: crate::courtyard::WIDTH,
            fill: false,
        });
    }
    footprint_graphics.sort_by_key(|g| g.uuid);
    let mut texts = vec![
        FootprintText {
            uuid: new_id(),
            ..fp.designator
                .clone()
                .unwrap_or_else(|| FootprintText::designator(Uuid::NIL))
        },
        FootprintText {
            uuid: new_id(),
            ..fp.value
                .clone()
                .unwrap_or_else(|| FootprintText::value(Uuid::NIL))
        },
    ];
    texts.sort_by_key(|t| t.uuid);
    let title_height = device
        .model
        .as_ref()
        .and_then(|m| height_from_title(&m.title));
    let footprint = Footprint {
        uuid: footprint_uuid,
        name: file_name(&fp.name),
        description: String::new(),
        height: title_height,
        pads,
        graphics: footprint_graphics,
        texts,
        guides: Vec::new(),
        bodies: Vec::new(),
        generator: None,
        provenance: Some(Box::new(provenance.clone())),
    };

    let fields = crate::fields::map(&source.attributes);
    let part = Part {
        uuid: new_id(),
        name,
        component_type: ComponentType::Standard,
        in_bom: ComponentType::Standard.default_in_bom(),
        in_cpl: ComponentType::Standard.default_in_cpl(),
        symbol: Some(symbol.uuid),
        footprints: vec![footprint.uuid],
        fields,
        pin_map: PinMap::default(),
        provenance: Some(Box::new(provenance)),
        appearance: None,
    };

    let report = Report {
        dropped: source
            .dropped
            .0
            .iter()
            .map(|(what, count)| Dropped {
                what: what.clone(),
                count: *count,
            })
            .collect(),
        anchor_pads: fp.anchor_pads.clone(),
        courtyard: courtyard_note.into(),
        height: Height {
            source: if title_height.is_some() {
                HeightSource::ModelTitle
            } else {
                HeightSource::Unset
            },
            value: title_height,
        },
        model: device.model.as_ref().map(|m| ModelReport {
            title: m.title.clone(),
            status: ModelStatus::NotFound,
            file: None,
            reason: None,
            scale_mismatches: Vec::new(),
        }),
        warnings: source.warnings.clone(),
    };
    Ok(Imported {
        symbol,
        footprint,
        part,
        model: device.model.clone(),
        report,
    })
}

pub fn attach_model(imported: &mut Imported, model: AttachedModel, uuid: Uuid) {
    let reference = imported.model.clone().unwrap_or_else(|| ModelRef {
        title: String::new(),
        uuid: String::new(),
        transform: crate::placement::EasyedaTransform::NONE,
    });
    let bounds = model.info.bounds;
    let placed = crate::placement::place(&reference.transform, bounds.as_ref());
    let body = ModelBody {
        uuid,
        model: model.hash,
        file_name: model.file_name.clone(),
        offset: placed.offset,
        rotation: placed.rotation,
        material: None,
        native: None,
    };
    if let Some(bounds) = &bounds {
        let top = body.top(bounds);
        imported.footprint.height = Some(top);
        imported.report.height = Height {
            source: HeightSource::Model,
            value: Some(top),
        };
    }
    imported.footprint.bodies.push(Body::Model(body));
    imported.report.model = Some(ModelReport {
        title: reference.title,
        status: model.status,
        file: Some(model.file_name),
        reason: None,
        scale_mismatches: placed.mismatches,
    });
}

pub fn model_missing(imported: &mut Imported, refused: Option<String>) {
    if let Some(report) = &mut imported.report.model {
        report.status = if refused.is_some() {
            ModelStatus::Refused
        } else {
            ModelStatus::NotFound
        };
        report.reason = refused;
    }
}
