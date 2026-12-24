//! What checks report: [`Violation`]s and their [`Severity`].
//!
//! ERC, DRC and the Library check all report through the same Violation shape
//! ([checks]). A Violation carries no text:
//! the UI turns its check id and arguments into a message, and agents read the same
//! structured list from the Command result.

use std::collections::BTreeMap;

use reda_geom::{Nm, Point};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Uuid;

mod pin_matrix;
mod waiver;

pub use pin_matrix::{Cell, ErcSettings, MatrixType, PinMatrix};
pub use waiver::{Waived, Waiver, apply_waivers, ran_fully};

// A check set to `Off` does not run, so it reports nothing. (Kept out of the doc comment,
// which is the file schemas' description.)
/// How a check's Violations are reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
    Off,
}

/// The Violation arguments that are lengths in nm, which front ends show as lengths.
pub const LENGTH_ARGS: &[&str] = &[
    "x",
    "y",
    "actual",
    "required",
    "minimum",
    "grid",
    "board",
    "length",
    "max_length",
    "width",
    "gap",
    "top",
    "height",
];

/// One breach of a rule found by a check, naming the objects involved.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Violation {
    /// Which check found it, such as `duplicate_pin_number` or `clearance`. Together with
    /// `args` it picks the message the UI shows.
    pub check: String,
    /// Error or Warning; never Off, because a check set to Off reports nothing.
    pub severity: Severity,
    /// The values the message is built from, by name, such as `{"number": "3"}`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub args: BTreeMap<String, ViolationArg>,
    /// The UUIDs of the objects involved, the most specific last: for a Pin of a Symbol,
    /// the Symbol then the Pin. The UI selects these when the Violation is clicked.
    pub objects: Vec<Uuid>,
    /// The Waiver that waives it. Only waived Violations carry one, and a run lists them
    /// only when asked to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiver: Option<Uuid>,
    /// A measured length in nm or area in square nm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured: Option<Measurement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<Measurement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<Limit>,
    /// The check's marker point, retained even when an object is deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<Point>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub document: Option<Uuid>,
    /// The closest points on a distance check's two objects, in object order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<[Point; 2]>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layers: Vec<Uuid>,
    /// The record that supplied the limit, including a board-wide record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<Uuid>,
    /// The stretch at fault, along the centreline of the copper it names, for a check
    /// that is drawn along part of an object rather than over the whole of it
    /// (`return_path`). Empty for every other check.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<Point>,
}

impl Violation {
    /// A Violation of `check` with no arguments and no objects yet.
    pub fn new(check: impl Into<String>, severity: Severity) -> Violation {
        Violation {
            check: check.into(),
            severity,
            args: BTreeMap::new(),
            objects: vec![],
            waiver: None,
            measured: None,
            required: None,
            limit: None,
            at: None,
            document: None,
            points: None,
            layers: vec![],
            rule: None,
            path: vec![],
        }
    }

    /// Records a length comparison and the rule record that supplied the limit.
    pub fn length(self, measured: Nm, required: Nm, limit: Limit, rule: Uuid) -> Self {
        self.comparison(
            Measurement::Length(measured),
            Measurement::Length(required),
            limit,
            rule,
        )
    }

    /// Records measurements in the units of the rule field.
    pub fn comparison(
        mut self,
        measured: Measurement,
        required: Measurement,
        limit: Limit,
        rule: Uuid,
    ) -> Self {
        self.measured = Some(measured);
        self.required = Some(required);
        self.limit = Some(limit);
        self.rule = Some(rule);
        self
    }

    /// Whether a message argument holds a length in nanometres: the limit arguments
    /// follow the measurement, or the requirement where nothing was measured.
    pub fn arg_is_length(&self, name: &str) -> bool {
        if Self::measured_arg(name)
            && let Some(measured) = self.measured.or(self.required)
        {
            return matches!(measured, Measurement::Length(_));
        }
        LENGTH_ARGS.contains(&name)
    }

    /// Whether a message argument holds a delay in femtoseconds: a measured figure of a
    /// check that measured a delay.
    pub fn arg_is_delay(&self, name: &str) -> bool {
        Self::measured_arg(name) && matches!(self.measured, Some(Measurement::Delay(_)))
    }

    /// Whether a message argument holds an angle in millidegrees: a measured figure of a
    /// check that measured an angle.
    pub fn arg_is_angle(&self, name: &str) -> bool {
        Self::measured_arg(name) && matches!(self.measured, Some(Measurement::Angle(_)))
    }

    /// The arguments in the unit of the Violation's measurement.
    fn measured_arg(name: &str) -> bool {
        matches!(
            name,
            "board" | "actual" | "minimum" | "maximum" | "required" | "preset_limit" | "outside"
        )
    }

    /// Names the rule record the Violation is about, with no measurement.
    pub fn with_rule(mut self, rule: Uuid) -> Self {
        self.rule = Some(rule);
        self
    }

    /// Records an area comparison in square nanometres.
    pub fn area(self, measured: i64, required: i64, limit: Limit, rule: Uuid) -> Self {
        self.comparison(
            Measurement::Area(measured),
            Measurement::Area(required),
            limit,
            rule,
        )
    }

    pub fn located(mut self, document: Uuid, at: Point) -> Self {
        self.document = Some(document);
        self.at = Some(at);
        self
    }

    pub fn on_layers(mut self, layers: impl IntoIterator<Item = Uuid>) -> Self {
        self.layers.extend(layers);
        self.layers.sort();
        self.layers.dedup();
        self
    }

    /// Records the closest points and places the marker midway between them.
    pub fn distance_points(mut self, a: Point, b: Point) -> Self {
        self.points = Some([a, b]);
        self.at = Some(a.midpoint(b));
        self
    }

    /// Adds the message argument `name`.
    pub fn arg(mut self, name: &str, value: impl Into<ViolationArg>) -> Violation {
        self.args.insert(name.to_owned(), value.into());
        self
    }

    /// Adds an object involved.
    pub fn object(mut self, uuid: Uuid) -> Violation {
        self.objects.push(uuid);
        self
    }

    /// Adds several objects involved, in order.
    pub fn objects(mut self, uuids: impl IntoIterator<Item = Uuid>) -> Violation {
        self.objects.extend(uuids);
        self
    }
}

/// A measured quantity, tagged by dimension. Lengths use nm; areas use square nm; angles
/// millidegrees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Measurement {
    Length(Nm),
    Area(i64),
    /// Dimensionless depth-to-hole ratio in millionths.
    RatioMillionths(i64),
    /// A number of things, such as Vias.
    Count(u32),
    /// A delay in whole femtoseconds.
    Delay(i64),
    /// An angle in millidegrees.
    Angle(reda_geom::Millideg),
}

/// Which limit the measured value violates.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Limit {
    Min,
    Max,
}

/// One message argument: a string, or an integer (lengths in nanometres, angles in
/// millidegrees, counts).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ViolationArg {
    Int(i64),
    Text(String),
}

impl From<&str> for ViolationArg {
    fn from(s: &str) -> ViolationArg {
        ViolationArg::Text(s.to_owned())
    }
}

impl From<String> for ViolationArg {
    fn from(s: String) -> ViolationArg {
        ViolationArg::Text(s)
    }
}

impl From<i64> for ViolationArg {
    fn from(n: i64) -> ViolationArg {
        ViolationArg::Int(n)
    }
}

impl From<Nm> for ViolationArg {
    fn from(n: Nm) -> ViolationArg {
        ViolationArg::Int(n.0)
    }
}

impl From<Uuid> for ViolationArg {
    fn from(u: Uuid) -> ViolationArg {
        ViolationArg::Text(u.to_string())
    }
}

/// A check enum: every check of its table, and the id Violations and Waivers carry.
pub trait CheckKind: Copy + 'static {
    /// Every check, in the order of its table.
    const ALL: &'static [Self];

    /// The check id, such as `clearance`.
    fn id(self) -> &'static str;

    /// The check with id `id`, if the table has one.
    fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.id() == id)
    }
}

/// Defines a check enum and the struct holding one [`Severity`] per check, from one table
/// of `field => Variant = DefaultSeverity` rows. The field name is the check id that
/// Violations and Waivers carry.
macro_rules! severities {
    // The [`CheckKind`] impl, from the check enum's inherent `ALL` and `id`.
    (@kind $check:ident) => {
        impl $crate::check::CheckKind for $check {
            const ALL: &'static [$check] = $check::ALL;

            fn id(self) -> &'static str {
                $check::id(self)
            }
        }
    };
    // A table whose first checks are set by the Pin Matrix: they are in the check enum but
    // have no field in the severities struct.
    (
        $(#[$emeta:meta])* enum $check:ident;
        $(#[$smeta:meta])* struct $severities:ident;
        matrix { $($(#[$mdoc:meta])* $mfield:ident => $mvariant:ident,)* }
        $($(#[$doc:meta])* $field:ident => $variant:ident = $default:ident,)*
    ) => {
        $(#[$emeta])*
        #[derive(
            Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
            JsonSchema,
        )]
        #[serde(rename_all = "snake_case")]
        pub enum $check {
            $($(#[$mdoc])* $mvariant,)*
            $($(#[$doc])* $variant,)*
        }

        impl $check {
            /// Every check, in the order of its table.
            pub const ALL: &[$check] = &[$($check::$mvariant,)* $($check::$variant,)*];

            /// The check id Violations and Waivers carry, such as `pin_conflict`.
            pub const fn id(self) -> &'static str {
                match self {
                    $($check::$mvariant => stringify!($mfield),)*
                    $($check::$variant => stringify!($field),)*
                }
            }

            /// Whether the Pin Matrix sets this check's severity, one cell at a time, so
            /// it has no severity of its own.
            pub const fn is_matrix(self) -> bool {
                matches!(self, $($check::$mvariant)|*)
            }
        }

        $crate::check::severities!(@kind $check);

        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        $(#[$smeta])*
        #[serde(deny_unknown_fields)]
        pub struct $severities {
            $($(#[$doc])* pub $field: Severity,)*
        }

        impl $severities {
            /// The defaults of the table.
            pub const DEFAULT: $severities = $severities {
                $($field: Severity::$default,)*
            };

            /// The severity of `check`; `None` for a check the Pin Matrix sets.
            pub fn get(&self, check: $check) -> Option<Severity> {
                match check {
                    $($check::$mvariant => None,)*
                    $($check::$variant => Some(self.$field),)*
                }
            }

            /// Sets the severity of `check`; false, changing nothing, for a check the Pin
            /// Matrix sets.
            pub fn set(&mut self, check: $check, severity: Severity) -> bool {
                match check {
                    $($check::$mvariant => false,)*
                    $($check::$variant => {
                        self.$field = severity;
                        true
                    })*
                }
            }

            /// Whether every check has its default severity.
            pub fn is_default(&self) -> bool {
                *self == $severities::DEFAULT
            }
        }

        impl Default for $severities {
            fn default() -> $severities {
                $severities::DEFAULT
            }
        }
    };
    (
        $(#[$emeta:meta])* enum $check:ident;
        $(#[$smeta:meta])* struct $severities:ident;
        $($(#[$doc:meta])* $field:ident => $variant:ident = $default:ident,)*
    ) => {
        $(#[$emeta])*
        #[derive(
            Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
            JsonSchema,
        )]
        #[serde(rename_all = "snake_case")]
        pub enum $check {
            $($(#[$doc])* $variant,)*
        }

        impl $check {
            /// Every check, in the order of its table.
            pub const ALL: &[$check] = &[$($check::$variant,)*];

            /// The check id Violations and Waivers carry, such as `clearance`.
            pub const fn id(self) -> &'static str {
                match self {
                    $($check::$variant => stringify!($field),)*
                }
            }
        }

        $crate::check::severities!(@kind $check);

        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
        $(#[$smeta])*
        #[serde(deny_unknown_fields)]
        pub struct $severities {
            $($(#[$doc])* pub $field: Severity,)*
        }

        impl $severities {
            /// The defaults of the table.
            pub const DEFAULT: $severities = $severities {
                $($field: Severity::$default,)*
            };

            pub fn get(&self, check: $check) -> Severity {
                match check {
                    $($check::$variant => self.$field,)*
                }
            }

            pub fn set(&mut self, check: $check, severity: Severity) {
                match check {
                    $($check::$variant => self.$field = severity,)*
                }
            }

            /// Whether every check has its default severity.
            pub fn is_default(&self) -> bool {
                *self == $severities::DEFAULT
            }
        }

        impl Default for $severities {
            fn default() -> $severities {
                $severities::DEFAULT
            }
        }
    };
}

pub(crate) use severities;

severities! {
    /// One ERC check, named as in [`ErcSeverities`].
    enum ErcCheck;
    /// The severity of every ERC check, stored in the Project. A check left out has its
    /// default.
    #[serde(default)]
    struct ErcSeverities;
    matrix {
        /// A Pin connected to nothing. Pins with a No-Connect Marker are exempt. Its
        /// severity is the Pin Matrix cell of the Pin's type and Unconnected.
        unconnected_pin => UnconnectedPin,
        /// Two Pins or Ports on a Net whose types conflict. Its severity is the Pin
        /// Matrix cell of the two types.
        pin_conflict => PinConflict,
    }
    /// A Net with Power In Pins and no Power Out Pin or Power Port.
    undriven_power => UndrivenPower = Warning,
    /// A Net with Input Pins and no Output, Bidirectional, Tri-state, Open Collector, Open
    /// Emitter or Power Out Pin, and no Power Port.
    no_driving_source => NoDrivingSource = Off,
    /// A wired Net with only one Pin.
    single_pin_net => SinglePinNet = Warning,
    /// A Wire end that touches nothing.
    dangling_wire => DanglingWire = Warning,
    /// A Net Label, Port or Power Port attached to nothing.
    unattached_label => UnattachedLabel = Warning,
    /// A No-Connect Marker on a Pin that is connected.
    no_connect_connected => NoConnectConnected = Warning,
    /// One Net with different names on one sheet; names differing only in case are one
    /// name.
    net_names_on_sheet => NetNamesOnSheet = Error,
    /// One Net with different names on different sheets.
    net_names_across_sheets => NetNamesAcrossSheets = Warning,
    /// Different Nets with the same board name, such as one Net Label on two sheets. It
    /// blocks Sync.
    duplicate_nets => DuplicateNets = Error,
    /// A Port whose name no other sheet has.
    single_sheet_port => SingleSheetPort = Warning,
    /// A Net whose Ports are all `in`, so nothing drives it.
    port_no_driver => PortNoDriver = Off,
    /// Several Components with the same Designator.
    duplicate_designator => DuplicateDesignator = Error,
    /// Units of a placed multi-unit Component left unplaced.
    unplaced_units => UnplacedUnits = Warning,
    /// One Unit of a Component placed more than once.
    unit_placed_twice => UnitPlacedTwice = Error,
    /// A Standard or Net Tie Component with no Footprint choice.
    no_footprint_choice => NoFootprintChoice = Warning,
    /// A Net Tie with all its Pins on one Net, so the tie does nothing.
    net_tie_one_net => NetTieOneNet = Warning,
    /// Units of one Component whose Component data differ.
    unit_data_mismatch => UnitDataMismatch = Error,
    /// A Pin or Wire vertex off the 50 mil connection grid.
    off_grid => OffGrid = Warning,
    /// An object outside the sheet border.
    off_sheet => OffSheet = Warning,
    /// A placed Component whose Library Status is Library Differs: its Part, Symbol or
    /// Footprints in the Libraries no longer match the copy in the part table.
    library_out_of_date => LibraryOutOfDate = Off,
}

severities! {
    /// One Library check, named as in [`LibrarySeverities`].
    enum LibraryCheck;
    /// The severity of every Library check, set per user in Preferences. A check left out
    /// has its default.
    #[serde(default)]
    struct LibrarySeverities;
    /// Two Pins of a Symbol with one number.
    duplicate_pin_number => DuplicatePinNumber = Error,
    /// A Pin with no Pad in some alternate Footprint of its Part.
    pin_without_pad => PinWithoutPad = Error,
    /// A reference that resolves to nothing.
    broken_reference => BrokenReference = Error,
    /// Touching Pads with different numbers on a Part's Footprint.
    shorted_copper => ShortedCopper = Error,
    /// A Net Tie Part's Footprint that does not join its Pads.
    net_tie_not_joined => NetTieNotJoined = Error,
    /// A Pad with no number on a Part's Footprint. Non-plated Pads, and any Pad of a
    /// Mechanical Part, are exempt.
    missing_pad_number => MissingPadNumber = Error,
    /// A Footprint with SMD copper only on the bottom and no through-hole Pads.
    mirrored_footprint => MirroredFootprint = Error,
    /// A Footprint origin outside its body box.
    origin_outside_body => OriginOutsideBody = Error,
    /// A Symbol with no Designator prefix.
    missing_designator_prefix => MissingDesignatorPrefix = Error,
    /// A Pin with no number.
    missing_pin_number => MissingPinNumber = Error,
    /// A plated Pad whose offset leaves its hole outside the copper.
    hole_outside_copper => HoleOutsideCopper = Error,
    /// A Pin off the 50 mil grid.
    off_grid_pin => OffGridPin = Warning,
    /// A Pad mapped to no Pin and not marked unconnected.
    unmapped_pad => UnmappedPad = Warning,
    /// A Footprint with no courtyard.
    missing_courtyard => MissingCourtyard = Warning,
    /// A paste window not fully on its Pad's copper.
    paste_window_outside_copper => PasteWindowOutsideCopper = Warning,
    /// The same graphic, place and Layer twice.
    duplicate_primitives => DuplicatePrimitives = Warning,
    /// A Footprint origin more than 0.1 mm from its body box's centre.
    origin_off_centroid => OriginOffCentroid = Warning,
    /// A Symbol, Footprint or Part with no description.
    missing_description => MissingDescription = Warning,
    /// A gap in a Symbol's numeric Pin numbers, not counting the absent pins of its Parts'
    /// generated Footprints.
    missing_pins_in_sequence => MissingPinsInSequence = Warning,
    /// Two Parts with one name across the registered Libraries.
    duplicate_part_name => DuplicatePartName = Warning,
    /// Two Parts with one MPN across the registered Libraries.
    duplicate_mpn => DuplicateMpn = Warning,
    /// A generated Footprint whose stored parameters no longer produce it, from a hand edit
    /// or a changed generator.
    generator_out_of_date => GeneratorOutOfDate = Warning,
    /// A Footprint whose Bodies top out at other than its stored `height`, or that has
    /// Bodies and no `height`.
    body_height_mismatch => BodyHeightMismatch = Warning,
    /// A Model Body whose embedded Model is missing or draws nothing, so that Body is not
    /// shown in 3D.
    model_unreadable => ModelUnreadable = Warning,
    /// An Extruded Body whose outline crosses or touches itself, which has no exact solid.
    body_outline_crossing => BodyOutlineCrossing = Warning,
    /// A Pin with no name.
    missing_pin_name => MissingPinName = Off,
}
