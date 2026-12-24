//! What a check of a package finds. Every finding has a stable code (the rule), and names
//! the Document or resource and the row it is about and the JSON path inside that row, so
//! a script can act on it. The codes are listed in
//! the design notes.

use std::fmt;

use serde::Serialize;

/// Whether what was found makes the package wrong, or REDA unable to say.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    /// The package breaks a rule of its format.
    Invalid,
    /// The package asks for something this version of REDA doesn't know. It may be fine.
    Unsupported,
    /// The rule could be neither proved nor disproved. Never refuses a package by itself.
    Inconclusive,
    /// Allowed, but seldom meant. Never refuses a package.
    Warning,
}

macro_rules! codes {
    ($($(#[$doc:meta])* $name:ident = $code:literal, $kind:ident;)+) => {
        /// A rule of the format, by the stable code that names it.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Code {
            $($(#[$doc])* $name,)+
        }

        impl Code {
            /// Every code, in the order a check meets them.
            pub const ALL: &[Code] = &[$(Code::$name,)+];

            /// The code as it is written. Never changes for a rule.
            pub fn as_str(self) -> &'static str {
                match self { $(Code::$name => $code,)+ }
            }

            pub fn kind(self) -> IssueKind {
                match self { $(Code::$name => IssueKind::$kind,)+ }
            }
        }
    };
}

codes! {
    /// A file couldn't be read from disk.
    FileUnreadable = "file.unreadable", Invalid;
    /// One of the seven Documents is not there.
    FileMissing = "file.missing", Invalid;
    /// A file whose name says nothing the format knows, in `variants/` or `resources/`.
    FileUnexpected = "file.unexpected", Invalid;
    /// A record, a resource or the whole snapshot is over its size limit.
    BudgetBytes = "budget.bytes", Invalid;
    BudgetDepth = "budget.depth", Invalid;
    BudgetNodes = "budget.nodes", Invalid;
    /// A configuration places more solids than allowed.
    BudgetOccurrences = "budget.occurrences", Invalid;
    JsonSyntax = "json.syntax", Invalid;
    /// The bytes are not the canonical ones for the same data.
    JsonNotCanonical = "json.not_canonical", Invalid;
    /// The rows of a Document, or a list inside one, are out of order.
    JsonOrder = "json.order", Invalid;
    FormatUnsupported = "format.unsupported", Unsupported;
    /// The Documents' formats don't belong together, such as evidence 1 with variants 2.
    FormatMixed = "format.mixed", Invalid;
    CapabilityUnsupported = "capability.unsupported", Unsupported;
    StructureType = "structure.type", Invalid;
    StructureMissing = "structure.missing_field", Invalid;
    StructureUnknown = "structure.unknown_field", Invalid;
    StructureValue = "structure.value", Invalid;
    StructureLength = "structure.length", Invalid;
    /// A `type`, `scope` or `op` this version doesn't know.
    StructureKind = "structure.kind_unsupported", Unsupported;
    NumberInvalid = "number.invalid", Invalid;
    IdDuplicate = "id.duplicate", Invalid;
    DigestMismatch = "digest.mismatch", Invalid;
    PackageTolerance = "package.tolerance", Invalid;
    ReferenceMissing = "reference.missing", Invalid;
    /// A reference names a row of the wrong kind, such as an instance of a material.
    ReferenceKind = "reference.kind", Invalid;
    GeometryCycle = "geometry.cycle", Invalid;
    GeometryUnreachable = "geometry.unreachable", Invalid;
    GeometryFrame = "geometry.frame", Invalid;
    GeometryProfile = "geometry.profile", Invalid;
    /// A radius, an interval, a sweep or a vector that makes no solid.
    GeometryDimension = "geometry.dimension", Invalid;
    /// A `brep` whose vertices, edges, loops and faces don't fit together.
    GeometryTopology = "geometry.topology", Invalid;
    /// An edge that doesn't run where its face or its vertex says, or a collapsed side
    /// that leaves its vertex.
    GeometryEdge = "geometry.edge", Invalid;
    /// A loop, a face or a shell that is turned the wrong way.
    GeometryOrientation = "geometry.orientation", Invalid;
    /// Edges, faces or shells that meet where they share nothing, or a void that isn't
    /// inside its solid.
    GeometryContact = "geometry.contact", Invalid;
    /// A solid REDA reads but can't prove closed and free of self-intersection.
    GeometryUnproven = "geometry.unproven", Inconclusive;
    /// Two solids of a configuration that run into each other.
    GeometryOverlap = "geometry.overlap", Warning;
    ConfigurationMaximum = "configuration.maximum", Invalid;
    ConfigurationUnproven = "configuration.unproven", Inconclusive;
    ContactNumber = "contact.number", Invalid;
    ContactState = "contact.state", Invalid;
    /// A path that leads to no solid in its configuration.
    PathUnknown = "path.unknown", Invalid;
    /// A region that isn't on the solid the path leads to.
    PathRegion = "path.region", Invalid;
    ContactSeat = "contact.seat", Invalid;
    ContactUnproven = "contact.unproven", Inconclusive;
    /// Not exactly one `all` region on a solid.
    SurfaceDefault = "surface.default", Invalid;
    SurfaceOverlap = "surface.overlap", Invalid;
    SurfaceUnproven = "surface.unproven", Inconclusive;
    SurfacePlane = "surface.plane", Invalid;
    /// A region that lies on something that can't hold it.
    SurfaceAnchor = "surface.anchor", Invalid;
    SurfaceRole = "surface.role", Invalid;
    /// A wrap or ring off its body, or round it more than once.
    SurfaceBand = "surface.band", Invalid;
    BandPalette = "band.palette", Invalid;
    BandIndex = "band.index", Invalid;
    /// A `kind` that isn't in the list this version has.
    MaterialKind = "material.kind", Unsupported;
    MaterialRange = "material.range", Invalid;
    MaterialMap = "material.map", Invalid;
    MaterialProfile = "material.profile", Invalid;
    ResourceMissing = "resource.missing", Invalid;
    ResourceUnlisted = "resource.unlisted", Invalid;
    ResourceMedia = "resource.media_unsupported", Unsupported;
    ResourceMalformed = "resource.malformed", Invalid;
    RecipeGraph = "recipe.graph", Invalid;
    VariantShape = "variant.shape", Invalid;
    VariantRevision = "variant.revision", Invalid;
    VariantOrder = "variant.order", Invalid;
    VariantBinding = "variant.binding", Invalid;
    /// A request for a configuration, variant or solid the package doesn't have.
    SelectionUnknown = "selection.unknown", Invalid;
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for Code {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

/// One finding.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Issue {
    /// The rule.
    pub code: Code,
    pub kind: IssueKind,
    /// The file, relative to the package's folder: `geometry.json`,
    /// `variants/<uuid>.json` or `resources/<sha256>`.
    pub file: String,
    /// The UUID of the row it is about, when it is about one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row: Option<String>,
    /// The JSON pointer to the value: inside the row when there is one, else in the file.
    pub path: String,
    /// What is wrong, in one sentence.
    pub message: String,
}

impl Issue {
    pub fn new(code: Code, file: impl Into<String>, message: impl Into<String>) -> Issue {
        Issue {
            code,
            kind: code.kind(),
            file: file.into(),
            row: None,
            path: String::new(),
            message: message.into(),
        }
    }

    pub fn row(mut self, row: impl fmt::Display) -> Issue {
        self.row = Some(row.to_string());
        self
    }

    pub fn path(mut self, path: impl Into<String>) -> Issue {
        self.path = path.into();
        self
    }

    /// Whether it refuses the package.
    pub fn refuses(&self) -> bool {
        !matches!(self.kind, IssueKind::Inconclusive | IssueKind::Warning)
    }
}

/// `geometry.json, row 5e…, /profile/2: the profile crosses itself (geometry.profile)`.
impl fmt::Display for Issue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.file)?;
        if let Some(row) = &self.row {
            write!(f, ", row {row}")?;
        }
        if !self.path.is_empty() {
            write!(f, ", {}", self.path)?;
        }
        write!(f, ": {} ({})", self.message, self.code)
    }
}
