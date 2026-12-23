//! `pcb.stackup.set`: the board's thickness, copper and dielectric entries, finish and
//! colours; and `pcb.fab_notes.set`, the free text for the Fab Notes, which sits beside
//! them on the Stackup page of Board Setup.

mod construction;
pub(super) mod preview;
mod profile;
mod sheets;

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, CopperThickness, Kind, Length, Meta,
    Registry, Unavailable,
};
use reda_model::geom::Nm;
use reda_model::{
    BoardSetup, InDocument, Object, SolderMask, Stackup, StackupEntry, StackupTotals, Uuid,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::{needs_pcb, nullable, pcb};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(StackupSet);
    registry.add(Info);
    registry.add(construction::Save);
    registry.add(super::layer_count::construction::Apply);
    registry.add(preview::Preview);
    registry.add(sheets::SheetAdd);
    registry.add(sheets::SheetRemove);
    registry.add(FabNotesSet);
    profile::register_all(registry);
}

pub struct StackupSet;

/// The Stackup values to change; those left out keep their value.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct StackupSetParams {
    /// The finished thickness you order, such as `"1.6mm"`.
    #[serde(default)]
    pub thickness: Option<Length>,
    /// New copper thicknesses, by copper Layer.
    #[serde(default)]
    pub copper: Vec<CopperParam>,
    /// Sheets to update, by dielectric UUID. Omit each field to retain its value.
    #[serde(default)]
    pub dielectrics: Vec<DielectricParam>,
    /// The surface finish, as free text such as `"ENIG"`; `null` or empty clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<String>")]
    pub finish: Option<Option<String>>,
    /// The finish's thickness, such as `"5um"`, which the impedance solver adds to a
    /// Track with finish on; `null` clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub finish_thickness: Option<Option<Length>>,
    /// The solder mask the impedance solver reads, per side. Omitted fields retain their
    /// values. It does not count towards the board thickness.
    #[serde(default)]
    pub mask: Option<MaskParam>,
    /// The solder mask colour, as free text; `null` or empty clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<String>")]
    pub mask_color: Option<Option<String>>,
    /// The silkscreen colour, as free text; `null` or empty clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<String>")]
    pub silk_color: Option<Option<String>>,
}

/// A patch to one copper Layer's entry. Omitted fields retain their values.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CopperParam {
    /// The copper Layer's UUID.
    pub layer: Uuid,
    /// Its copper, such as `"1oz"` or `"35um"`; 1 oz is exactly 35 µm.
    #[serde(default)]
    pub thickness: Option<CopperThickness>,
    /// The etch factor `0.5 × (W1 − W2) / T` in thousandths, W1 being the wide face, the
    /// width a Track stores; 0 is a rectangle.
    #[serde(default)]
    pub etch: Option<u32>,
    /// Turns the etch trapezoid over, so the narrow face lies against the copper's base.
    #[serde(default)]
    pub etch_inverted: Option<bool>,
}

/// Patches to the solder mask on each side.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MaskParam {
    #[serde(default)]
    pub top: Option<MaskSideParam>,
    #[serde(default)]
    pub bottom: Option<MaskSideParam>,
}

/// A patch to one side's solder mask. Omitted fields retain their values.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MaskSideParam {
    /// Its thickness over bare laminate, such as `"30um"`.
    #[serde(default)]
    pub thickness: Option<Length>,
    /// Its thickness over the top face of copper, such as `"15um"`.
    #[serde(default)]
    pub thickness_over_copper: Option<Length>,
    /// Relative permittivity in milli-units, at least 1000.
    #[serde(default)]
    pub dk: Option<u32>,
    /// Loss tangent in micro-units.
    #[serde(default)]
    pub df: Option<u32>,
    /// The measurement frequency for Dk and Df, in Hz; `null` clears it, and it is then
    /// taken as 1 GHz.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<u64>")]
    pub test_frequency: Option<Option<u64>>,
}

impl MaskSideParam {
    /// Applies the patch to `mask`, refusing a value that cannot be stored.
    fn apply(self, at: &str, mask: &mut SolderMask) -> Result<(), CommandError> {
        if let Some(t) = self.thickness {
            mask.thickness = positive(format!("{at}/thickness"), t.nm(), "mask thickness")?;
        }
        if let Some(t) = self.thickness_over_copper {
            mask.thickness_over_copper = positive(
                format!("{at}/thickness_over_copper"),
                t.nm(),
                "mask thickness over copper",
            )?;
        }
        if let Some(dk) = self.dk {
            if dk < 1_000 {
                return Err(CommandError::invalid_params(
                    &format!("{at}/dk"),
                    "the mask's Dk is in milli-units and must be at least 1000",
                ));
            }
            mask.dk = dk;
        }
        if let Some(df) = self.df {
            mask.df = df;
        }
        if let Some(frequency) = self.test_frequency {
            if frequency == Some(0) {
                return Err(CommandError::invalid_params(
                    &format!("{at}/test_frequency"),
                    "the test frequency must be positive",
                ));
            }
            mask.test_frequency = frequency;
        }
        Ok(())
    }
}

/// A patch to one dielectric. Omitted fields retain their stored values.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DielectricParam {
    /// The dielectric entry's UUID.
    pub uuid: Uuid,
    /// Core or Prepreg.
    pub kind: Option<reda_model::DielectricKind>,
    /// The optional name shown in the Stackup.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<String>")]
    pub name: Option<Option<String>>,
    /// Finished thickness, or null to share the remainder.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub thickness: Option<Option<Length>>,
    /// The material or glass style as specified by the fab.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<String>")]
    pub material: Option<Option<String>>,
    /// Relative permittivity in milli-units.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<u32>")]
    pub dk: Option<Option<u32>>,
    /// Loss tangent in micro-units.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<u32>")]
    pub df: Option<Option<u32>>,
    /// The measurement frequency for Dk and Df, in Hz.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<u64>")]
    pub test_frequency: Option<Option<u64>>,
}

#[derive(Debug, Serialize, JsonSchema)]
pub struct StackupSetOutput {
    /// The Stackup as set.
    pub stackup: Stackup,
    /// Its thicknesses added up.
    pub totals: StackupTotals,
    /// Problems that do not stop the edit, such as dielectrics that do not add up to the
    /// thickness.
    pub warnings: Vec<String>,
}

/// A thickness that must be positive.
fn positive(pointer: String, nm: Nm, what: &str) -> Result<Nm, CommandError> {
    if nm <= Nm::ZERO {
        return Err(CommandError::invalid_params(
            &pointer,
            format!("the {what} must be positive"),
        ));
    }
    Ok(nm)
}

/// Free text with nothing in it is no value.
fn text(value: Option<String>) -> Option<String> {
    value.filter(|t| !t.trim().is_empty())
}

impl Command for StackupSet {
    const META: Meta = Meta {
        id: "pcb.stackup.set",
        title: "Set Stackup",
        description: "Sets the ordered thickness, copper thicknesses and etch, dielectric \
                      materials and electrical properties, the solder mask the impedance \
                      solver reads, finish, finish thickness and colours. Omitted fields \
                      retain their values. A null dielectric thickness shares the unassigned \
                      thickness. The mask does not count towards the board thickness. \
                      Refuses a negative remainder and reports the totals and any mismatch \
                      when every sheet has a specified thickness.",
        category: "pcb",
        icon: "layers",
        kind: Kind::Edit,
    };
    type Params = StackupSetParams;
    type Output = StackupSetOutput;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: StackupSetParams,
    ) -> Result<StackupSetOutput, CommandError> {
        let pcb = pcb(cx)?;
        let document = pcb.uuid;
        let mut stackup = pcb.stackup().clone();
        if let Some(thickness) = p.thickness {
            stackup.thickness = positive("/thickness".into(), thickness.nm(), "thickness")?;
        }
        for (i, copper) in p.copper.into_iter().enumerate() {
            let thickness = copper
                .thickness
                .map(|t| positive(format!("/copper/{i}/thickness"), t.nm(), "copper thickness"))
                .transpose()?;
            let entry = stackup.entries.iter_mut().find_map(|e| match e {
                StackupEntry::Copper(c) if c.layer == copper.layer => Some(c),
                _ => None,
            });
            let Some(entry) = entry else {
                return Err(CommandError::invalid_params(
                    &format!("/copper/{i}/layer"),
                    format!("{} is not a copper Layer of the Stackup", copper.layer),
                ));
            };
            if let Some(thickness) = thickness {
                entry.thickness = thickness;
            }
            if let Some(etch) = copper.etch {
                entry.etch = etch;
            }
            if let Some(inverted) = copper.etch_inverted {
                entry.etch_inverted = inverted;
            }
        }
        if let Some(mask) = p.mask {
            if let Some(top) = mask.top {
                top.apply("/mask/top", &mut stackup.mask.top)?;
            }
            if let Some(bottom) = mask.bottom {
                bottom.apply("/mask/bottom", &mut stackup.mask.bottom)?;
            }
        }
        if let Some(value) = p.finish_thickness {
            stackup.finish_thickness = value
                .map(|t| positive("/finish_thickness".into(), t.nm(), "finish thickness"))
                .transpose()?;
        }
        for (i, dielectric) in p.dielectrics.into_iter().enumerate() {
            let entry = stackup.entries.iter_mut().find_map(|e| match e {
                StackupEntry::Dielectric(d) if d.uuid == dielectric.uuid => Some(d),
                _ => None,
            });
            let Some(entry) = entry else {
                return Err(CommandError::invalid_params(
                    &format!("/dielectrics/{i}/uuid"),
                    format!("{} is not a dielectric of the Stackup", dielectric.uuid),
                ));
            };
            if let Some(kind) = dielectric.kind {
                entry.kind = kind;
            }
            if let Some(value) = dielectric.thickness {
                entry.thickness = value
                    .map(|t| {
                        positive(
                            format!("/dielectrics/{i}/thickness"),
                            t.nm(),
                            "dielectric thickness",
                        )
                    })
                    .transpose()?;
            }
            if let Some(value) = dielectric.name {
                entry.name = text(value);
            }
            if let Some(value) = dielectric.material {
                entry.material = text(value);
            }
            if let Some(value) = dielectric.dk {
                entry.dk = value;
            }
            if let Some(value) = dielectric.df {
                entry.df = value;
            }
            if let Some(value) = dielectric.test_frequency {
                entry.test_frequency = value;
            }
        }
        for (value, field) in [
            (p.finish, &mut stackup.finish),
            (p.mask_color, &mut stackup.mask_color),
            (p.silk_color, &mut stackup.silk_color),
        ] {
            if let Some(value) = value {
                *field = text(value);
            }
        }
        let totals = stackup.checked_totals().ok_or_else(|| {
            CommandError::invalid_params(
                "/thickness",
                "the sum of Stackup thicknesses exceeds the supported range",
            )
        })?;
        if let Some(remainder) = totals.remainder
            && remainder < Nm::ZERO
        {
            return Err(CommandError::invalid_params(
                "/thickness",
                format!(
                    "the copper and the dielectrics typed in come to {} nm, more than the \
                     {} nm thickness, so a blank dielectric would be {} nm",
                    (totals.copper + totals.dielectric).0,
                    stackup.thickness.0,
                    remainder.0
                ),
            ));
        }
        let warnings = stackup.mismatch().into_iter().collect();
        cx.tx()?
            .replace(Object::Stackup(InDocument::new(document, stackup)))?;
        // The rows' records as this edit leaves them, not from before it.
        profile::settle(cx.tx()?)?;
        let stackup = super::pcb(cx)?.stackup().clone();
        Ok(StackupSetOutput {
            stackup,
            totals,
            warnings,
        })
    }
}

struct Info;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InfoParams {
    /// The PCB Document whose Stackup to inspect.
    pub document: Uuid,
}

#[derive(Serialize, JsonSchema)]
pub struct InfoOutput {
    #[serde(flatten)]
    physical: reda_model::StackupInfo,
    /// The Z0 column: each copper Layer's single-ended impedance from the field solver,
    /// at the Default Net Class's Track width there, with the nearest references, mask on,
    /// finish off, quoted at 1 GHz, with the delay per length there, which is the
    /// Layer's default for delay rules.
    impedance: Vec<crate::impedance::LayerImpedance>,
    /// The Impedance Profiles, each row solved live: its solved or held dimensions,
    /// impedance and deviation, common-mode impedance, delay per length and the widths at
    /// the tolerance's ends, or why it has no solution.
    profiles: Vec<crate::impedance::profiles::ProfileInfo>,
    /// Original Construction name, including while the Stackup is modified.
    construction: Option<String>,
    /// Whether a Project copy still offers the named physical build.
    construction_matches: bool,
}

impl Command for Info {
    const META: Meta = Meta {
        id: "pcb.stackup.info",
        title: "Stackup Information",
        description: "Reports physical thickness, symmetry, the ordered-thickness check, Construction match, each copper Layer's single-ended Track impedance and delay per length at the Default Net Class width, and the Impedance Profiles with each row's solved figures.",
        category: "pcb",
        icon: "inspect",
        kind: Kind::Query,
    };
    type Params = InfoParams;
    type Output = InfoOutput;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: Self::Params) -> Result<Self::Output, CommandError> {
        let pcb = cx.project()?.pcb_document(p.document).ok_or_else(|| {
            CommandError::not_found(format!("no PCB Document has UUID {}", p.document))
        })?;
        let stack = pcb.stackup();
        let physical = stack.info();
        Ok(InfoOutput {
            impedance: crate::impedance::layers(pcb, &physical),
            profiles: crate::impedance::profiles::infos(pcb, &physical),
            physical,
            construction: stack.construction.clone(),
            construction_matches: cx.project()?.construction_matches(stack),
        })
    }
}

pub struct FabNotesSet;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FabNotesSetParams {
    /// The free text, kept as typed; `null` or blank clears it.
    pub text: Option<String>,
}

impl Command for FabNotesSet {
    const META: Meta = Meta {
        id: "pcb.fab_notes.set",
        title: "Set Fab Notes Text",
        description: "Sets the board's `fab_notes`: free text for a person at the fab, \
                      copied as typed to the end of the Fab Notes that `output.job.run` \
                      writes. `null` or blank text clears it.",
        category: "pcb",
        icon: "layers",
        kind: Kind::Edit,
    };
    type Params = FabNotesSetParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: FabNotesSetParams) -> Result<(), CommandError> {
        let pcb = pcb(cx)?;
        let document = pcb.uuid;
        let fab_notes = text(p.text);
        if pcb.setup().fab_notes == fab_notes {
            return Ok(());
        }
        let setup = BoardSetup {
            fab_notes,
            ..pcb.setup().clone()
        };
        cx.tx()?
            .replace(Object::BoardSetup(InDocument::new(document, setup)))?;
        Ok(())
    }
}
