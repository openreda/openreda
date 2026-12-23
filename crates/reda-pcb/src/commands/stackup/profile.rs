//! Impedance Profiles: `pcb.stackup.profile.add`, `.set`, `.set_row` and `.remove`,
//! and the settle step that keeps every
//! profile's rows fitted to the copper Layers and their stored records solved.

use reda_command::{
    AvailabilityContext, Command, CommandError, Context, Kind, Length, Meta, Registry, Unavailable,
};
use reda_model::geom::Nm;
use reda_model::{
    DEFAULT_FREQUENCY, DEFAULT_TOLERANCE, DesignRule, ImpedanceProfile, InDocument, Object,
    PcbDocument, ProfileKind, ProfileSolve, Stackup, Transaction, Uuid,
};
use schemars::JsonSchema;
use serde::Deserialize;

use super::super::layer::LayerRef;
use super::super::{needs_pcb, nullable, pcb};
use crate::impedance::profiles::{ProfileInfo, default_row, profile_info, settled};

pub(super) fn register_all(registry: &mut Registry) {
    registry.add(ProfileAdd);
    registry.add(ProfileSet);
    registry.add(ProfileSetRow);
    registry.add(ProfileRemove);
    registry.add_settle(settle);
}

/// Keeps every profile's rows one per copper Layer and writes each row's `solved` record
/// from a fresh solve, after any edit and before it commits. Unchanged inputs cost no
/// solve: the searches are remembered.
pub fn settle(tx: &mut Transaction<'_>) -> Result<(), CommandError> {
    let Some(pcb) = tx.project().pcb() else {
        return Ok(());
    };
    let document = pcb.uuid;
    if let Some(stack) = settled(pcb) {
        tx.replace(Object::Stackup(InDocument::new(document, stack)))?;
    }
    Ok(())
}

/// Where `profile` is among `stack`'s profiles.
fn find(stack: &Stackup, profile: Uuid) -> Result<usize, CommandError> {
    stack
        .impedance_profiles
        .iter()
        .position(|p| p.uuid == profile)
        .ok_or_else(|| {
            CommandError::not_found(format!("the Stackup has no Impedance Profile {profile}"))
        })
}

/// A trimmed name no other profile of `stack` has, ignoring case.
fn free_name(stack: &Stackup, name: &str, except: Option<Uuid>) -> Result<String, CommandError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(CommandError::invalid_params(
            "/name",
            "an Impedance Profile needs a name",
        ));
    }
    if stack
        .impedance_profiles
        .iter()
        .any(|p| Some(p.uuid) != except && p.name.trim().eq_ignore_ascii_case(name))
    {
        return Err(CommandError::invalid_params(
            "/name",
            format!("an Impedance Profile is already named {name:?}"),
        ));
    }
    Ok(name.to_owned())
}

/// A target in Ω, as mΩ.
fn target(ohms: f64) -> Result<u64, CommandError> {
    let milli = (ohms * 1e3).round();
    if !(ohms.is_finite() && (1.0..1e12).contains(&milli)) {
        return Err(CommandError::invalid_params(
            "/target",
            "the target must be a positive impedance in Ω",
        ));
    }
    Ok(milli as u64)
}

/// Writes `profile` into the Stackup and reports it, solved live.
fn write(cx: &mut Context<'_>, profile: ImpedanceProfile) -> Result<ProfileInfo, CommandError> {
    let pcb = pcb(cx)?;
    let document = pcb.uuid;
    let mut stack = pcb.stackup().clone();
    let at = stack
        .impedance_profiles
        .iter()
        .position(|p| p.uuid == profile.uuid);
    match at {
        Some(at) => stack.impedance_profiles[at] = profile.clone(),
        None => stack.impedance_profiles.push(profile.clone()),
    }
    let shown = profile_info(pcb, &stack.info(), &profile);
    cx.tx()?
        .replace(Object::Stackup(InDocument::new(document, stack)))?;
    Ok(shown)
}

pub struct ProfileAdd;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileAddParams {
    /// Unique in the board, such as `S50` or `D90`.
    pub name: String,
    /// `single`, `differential`, `coplanar_single` or `coplanar_differential`; fixed once
    /// the profile is made.
    pub kind: ProfileKind,
    /// The target in Ω; the differential impedance for the differential kinds.
    pub target: f64,
    /// The new profile's UUID. Omit to allocate one.
    #[serde(default)]
    pub uuid: Option<Uuid>,
}

impl Command for ProfileAdd {
    const META: Meta = Meta {
        id: "pcb.stackup.profile.add",
        title: "Add Impedance Profile",
        description: "Adds an Impedance Profile to the Stackup with one default row per \
                      copper Layer: included for a signal or mixed Layer that has a \
                      reference, with the nearest plane or mixed Layer each way as \
                      references, mask on and finish off. Tolerance 10%, quoted at 1 GHz, \
                      solving the width. Returns the profile with each row solved.",
        category: "pcb",
        icon: "layers",
        kind: Kind::Edit,
    };
    type Params = ProfileAddParams;
    type Output = ProfileInfo;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: Self::Params) -> Result<ProfileInfo, CommandError> {
        let uuid = p.uuid.unwrap_or_else(|| cx.new_id());
        if cx.project()?.identity_in_use(uuid) {
            return Err(CommandError::invalid_params(
                "/uuid",
                "that UUID is already in use",
            ));
        }
        let pcb = pcb(cx)?;
        let stack = pcb.stackup();
        let profile = ImpedanceProfile {
            uuid,
            name: free_name(stack, &p.name, None)?,
            kind: p.kind,
            target: target(p.target)?,
            tolerance: DEFAULT_TOLERANCE,
            frequency: DEFAULT_FREQUENCY,
            solve: ProfileSolve::Width,
            rows: stack.copper().map(|c| default_row(pcb, c.layer)).collect(),
        };
        write(cx, profile)
    }
}

pub struct ProfileSet;

/// The profile values to change; those left out keep their value. The kind is fixed.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileSetParams {
    /// The profile's UUID.
    pub profile: Uuid,
    /// A new name, unique in the board.
    #[serde(default)]
    pub name: Option<String>,
    /// The target in Ω.
    #[serde(default)]
    pub target: Option<f64>,
    /// In percent, above 0 and below 100.
    #[serde(default)]
    pub tolerance: Option<f64>,
    /// The frequency the impedance is quoted at, in Hz.
    #[serde(default)]
    pub frequency: Option<u64>,
    /// `width`, `gap` (the differential kinds) or `side_gap` (the coplanar kinds).
    #[serde(default)]
    pub solve: Option<ProfileSolve>,
}

impl Command for ProfileSet {
    const META: Meta = Meta {
        id: "pcb.stackup.profile.set",
        title: "Set Impedance Profile",
        description: "Sets an Impedance Profile's name, target (Ω), tolerance (%), quoting \
                      frequency (Hz) and solved dimension. Omitted fields keep their \
                      values; the kind is fixed once the profile is made. A new name is \
                      written into the rule records that name the profile. Returns the \
                      profile with each row solved again.",
        category: "pcb",
        icon: "layers",
        kind: Kind::Edit,
    };
    type Params = ProfileSetParams;
    type Output = ProfileInfo;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: Self::Params) -> Result<ProfileInfo, CommandError> {
        let stack = pcb(cx)?.stackup();
        let mut profile = stack.impedance_profiles[find(stack, p.profile)?].clone();
        let old = profile.name.clone();
        if let Some(name) = p.name {
            profile.name = free_name(stack, &name, Some(profile.uuid))?;
        }
        if let Some(ohms) = p.target {
            profile.target = target(ohms)?;
        }
        if let Some(percent) = p.tolerance {
            let hundredths = (percent * 100.0).round();
            if !(percent.is_finite() && (1.0..10_000.0).contains(&hundredths)) {
                return Err(CommandError::invalid_params(
                    "/tolerance",
                    "the tolerance is a percentage above 0 and below 100",
                ));
            }
            profile.tolerance = hundredths as u32;
        }
        if let Some(frequency) = p.frequency {
            if frequency == 0 {
                return Err(CommandError::invalid_params(
                    "/frequency",
                    "the frequency must be positive",
                ));
            }
            profile.frequency = frequency;
        }
        if let Some(solve) = p.solve {
            if !profile.kind.has(solve) {
                return Err(CommandError::invalid_params(
                    "/solve",
                    "a gap is solved only for a differential kind, a side gap only for a \
                     coplanar kind",
                ));
            }
            profile.solve = solve;
        }
        let renamed = (profile.name != old).then(|| profile.name.clone());
        let shown = write(cx, profile)?;
        if let Some(name) = renamed {
            rename_in_records(cx, &old, &name)?;
        }
        Ok(shown)
    }
}

/// Writes `name` into every rule record that names the profile called `old`.
fn rename_in_records(cx: &mut Context<'_>, old: &str, name: &str) -> Result<(), CommandError> {
    let pcb = pcb(cx)?;
    let document = pcb.uuid;
    let records: Vec<DesignRule> = pcb
        .rules()
        .filter(|r| {
            r.values
                .profile
                .as_deref()
                .is_some_and(|p| p.trim().eq_ignore_ascii_case(old.trim()))
        })
        .cloned()
        .collect();
    let tx = cx.tx()?;
    for mut record in records {
        record.values.profile = Some(name.to_owned());
        tx.replace(Object::DesignRule(InDocument::new(document, record)))?;
    }
    Ok(())
}

pub struct ProfileSetRow;

/// The row values to change; those left out keep their value.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileSetRowParams {
    /// The profile's UUID.
    pub profile: Uuid,
    /// The row's copper Layer.
    pub layer: LayerRef,
    /// Whether the profile covers this Layer.
    #[serde(default)]
    pub included: Option<bool>,
    /// The Reference Layer above: any copper Layer above this one; `null` for none. A
    /// signal Layer named here is taken to be solid copper.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<LayerRef>")]
    pub top_reference: Option<Option<LayerRef>>,
    /// The Reference Layer below: any copper Layer below this one; `null` for none.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<LayerRef>")]
    pub bottom_reference: Option<Option<LayerRef>>,
    /// The width, typed and held; `null` clears it. A typed value of the profile's solved
    /// dimension holds the whole row: it shows the impedance that value gives, and
    /// nothing is solved for it.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub width: Option<Option<Length>>,
    /// The differential kinds' edge-to-edge gap, typed and held; `null` clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub gap: Option<Option<Length>>,
    /// The coplanar kinds' gap to same-Layer reference copper, typed and held; `null`
    /// clears it.
    #[serde(default, deserialize_with = "nullable")]
    #[schemars(with = "Option<Length>")]
    pub side_gap: Option<Option<Length>>,
    /// Outer Layers: whether the Track is under solder mask.
    #[serde(default)]
    pub mask: Option<bool>,
    /// Outer Layers: whether the finish thickness adds to the copper.
    #[serde(default)]
    pub finish: Option<bool>,
}

/// A typed length that must be positive.
fn typed(pointer: &str, value: Option<Length>) -> Result<Option<Nm>, CommandError> {
    match value.map(Length::nm) {
        Some(nm) if nm <= Nm::ZERO => Err(CommandError::invalid_params(
            pointer,
            format!("the {} must be positive", pointer[1..].replace('_', " ")),
        )),
        nm => Ok(nm),
    }
}

/// The copper Layer `reference` names, refused unless it is on the `above` side of
/// `layer`.
fn reference(
    pcb: &PcbDocument,
    reference: Option<LayerRef>,
    layer: Uuid,
    above: bool,
    pointer: &str,
) -> Result<Option<Uuid>, CommandError> {
    let Some(reference) = reference else {
        return Ok(None);
    };
    let uuid = reference.resolve(pcb, pointer)?.uuid;
    let copper: Vec<Uuid> = pcb.stackup().copper().map(|c| c.layer).collect();
    let at = |l: Uuid| copper.iter().position(|c| *c == l);
    let fits = match (at(uuid), at(layer)) {
        (Some(r), Some(l)) => (above && r < l) || (!above && r > l),
        _ => false,
    };
    if !fits {
        let side = if above { "above" } else { "below" };
        return Err(CommandError::invalid_params(
            pointer,
            format!("the reference must be a copper Layer {side} the row's"),
        ));
    }
    Ok(Some(uuid))
}

impl Command for ProfileSetRow {
    const META: Meta = Meta {
        id: "pcb.stackup.profile.set_row",
        title: "Set Impedance Profile Row",
        description: "Sets one copper Layer's row of an Impedance Profile: whether it is \
                      included, its Reference Layers (any other copper Layer on that side, \
                      or null), its typed width, gap and side gap (null to clear), and, on \
                      an outer Layer, mask and finish. A typed value of the solved \
                      dimension holds the row. Returns the profile with each row solved.",
        category: "pcb",
        icon: "layers",
        kind: Kind::Edit,
    };
    type Params = ProfileSetRowParams;
    type Output = ProfileInfo;

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: Self::Params) -> Result<ProfileInfo, CommandError> {
        let pcb = pcb(cx)?;
        let stack = pcb.stackup();
        let mut profile = stack.impedance_profiles[find(stack, p.profile)?].clone();
        let layer = p.layer.resolve(pcb, "/layer")?.uuid;
        let at = profile
            .rows
            .iter()
            .position(|r| r.layer == layer)
            .ok_or_else(|| CommandError::invalid_params("/layer", "that is not a copper Layer"))?;
        let copper = profile.rows.len();
        let outer = at == 0 || at + 1 == copper;
        let kind = profile.kind;
        let row = &mut profile.rows[at];
        if let Some(included) = p.included {
            row.included = included;
        }
        if let Some(r) = p.top_reference {
            row.top_reference = reference(pcb, r, layer, true, "/top_reference")?;
        }
        if let Some(r) = p.bottom_reference {
            row.bottom_reference = reference(pcb, r, layer, false, "/bottom_reference")?;
        }
        if let Some(width) = p.width {
            row.width = typed("/width", width)?;
        }
        if let Some(gap) = p.gap {
            if !kind.is_pair() {
                return Err(CommandError::invalid_params(
                    "/gap",
                    "only the differential kinds have a gap",
                ));
            }
            row.gap = typed("/gap", gap)?;
        }
        if let Some(side_gap) = p.side_gap {
            if !kind.is_coplanar() {
                return Err(CommandError::invalid_params(
                    "/side_gap",
                    "only the coplanar kinds have a side gap",
                ));
            }
            row.side_gap = typed("/side_gap", side_gap)?;
        }
        for (value, field, pointer) in [
            (p.mask, &mut row.mask, "/mask"),
            (p.finish, &mut row.finish, "/finish"),
        ] {
            if let Some(value) = value {
                if !outer {
                    return Err(CommandError::invalid_params(
                        pointer,
                        "mask and finish apply to outer Layers only",
                    ));
                }
                *field = value;
            }
        }
        write(cx, profile)
    }
}

pub struct ProfileRemove;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfileRemoveParams {
    /// The profile's UUID.
    pub profile: Uuid,
}

impl Command for ProfileRemove {
    const META: Meta = Meta {
        id: "pcb.stackup.profile.remove",
        title: "Remove Impedance Profile",
        description: "Removes an Impedance Profile from the Stackup. Rule records naming \
                      it keep the name and set no preferred value from it.",
        category: "pcb",
        icon: "layers",
        kind: Kind::Edit,
    };
    type Params = ProfileRemoveParams;
    type Output = ();

    fn available(&self, cx: &AvailabilityContext<'_>) -> Result<(), Unavailable> {
        needs_pcb(cx)
    }

    fn run(&self, cx: &mut Context<'_>, p: Self::Params) -> Result<(), CommandError> {
        let pcb = pcb(cx)?;
        let document = pcb.uuid;
        let mut stack = pcb.stackup().clone();
        let at = find(&stack, p.profile)?;
        stack.impedance_profiles.remove(at);
        cx.tx()?
            .replace(Object::Stackup(InDocument::new(document, stack)))?;
        Ok(())
    }
}
