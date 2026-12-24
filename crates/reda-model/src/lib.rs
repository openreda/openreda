//! Every persisted design-data type. Data only.
//!
//! A [`Project`] owns per-Document tables keyed by [`Uuid`]. It changes only through a
//! [`Transaction`], which records a [`ChangeSet`] of before/after states per object. The
//! file format is not defined here: the engine maps these types to canonical JSON.

pub mod annotate;
mod appearance;
pub mod auto_increment;
mod board_grid;
mod board_template;
mod body;
mod change;
mod check;
pub mod derived;
pub use derived::Since as DerivedSince;
mod document;
pub mod footprint_copper;
mod guide;
mod library;
pub mod library_update;
pub mod local_edit;
mod local_grid;
pub mod look;
pub mod net_name;
mod openings;
mod output;
pub use openings::{Mask, MaskSide, Paste, PasteMode, PasteWindow, Tenting, opening_problem};
mod pad;
mod pcb;
#[cfg(feature = "test-objects")]
mod probe;
mod project;
mod schematic;
pub mod text;
mod transaction;
pub mod typed_length;
mod uuid;

pub use appearance::{Appearance, BodyChoice, FinishChoice};
pub use board_grid::BoardGrid;
pub use board_template::{
    BoardTemplate, ChoiceOption, ChoiceParameter, DisplayUnit, DrawingKind, LengthParameter,
    TemplateBevel, TemplateBoard, TemplateContour, TemplateCopperLayer, TemplateDimensionEnd,
    TemplateDrawing, TemplateDrawingGroup, TemplateDrill, TemplateEdgeConnector, TemplateFollow,
    TemplateHole, TemplateKeepout, TemplateNumber, TemplatePad, TemplateParameter, TemplatePart,
    TemplatePlacement, TemplatePoint, TemplateVertex, When,
};
pub use body::{
    Body, BodyOutline, ContactPads, CustomMaterial, ExtrudedBody, Material, ModelBody, ModelBox,
    ModelHash, ModelInfo, ModelUse, NamedMaterial, Native, NativeUse, Offset3, PinnedVariant, Rgb,
    Rotation3, file_name_problem, is_digest,
};
pub use change::{Change, ChangeSet, Object, ObjectType, Scope, ScopeSummary};
pub use check::{
    Cell, CheckKind, ErcCheck, ErcSettings, ErcSeverities, LENGTH_ARGS, LibraryCheck,
    LibrarySeverities, Limit, MatrixType, Measurement, PinMatrix, Severity, Violation,
    ViolationArg, Waived, Waiver, apply_waivers, ran_fully,
};
pub use document::{DocumentEntry, DocumentKind, ListedDocument};
pub use guide::{Guide, GuideKind, line_angle};
pub use library::{
    ComponentType, DESIGNATOR_FIELD, ElementSource, Field, Fields, Footprint, FootprintGenerator,
    FootprintGraphic, FootprintLayer, FootprintText, InsideEdge, LibraryElement, LibraryInfo,
    OutsideEdge, Package, Part, Pin, PinMap, PinPads, PinType, Provenance, Shape, Symbol,
    SymbolGraphic, TextFrame, TextHJustify, TextJustify, TextKnockout, TextStyle, TextVJustify,
    Unit, VALUE_FIELD, field_text,
};
pub use local_grid::{AppliesTo, CartesianGrid, LocalGrid, LocalGridShape, PolarGrid};
pub use output::{
    Antialiasing, BoardImagesOptions, DEFAULT_BOARD_IMAGE_SIZE, DEFAULT_VIEWS, FULL_OPACITY,
    FaceView, RenderBackground, RenderShow, Shadows, ShowKind, ShowRow, opacity_fraction,
    opacity_percent,
};
pub use output::{
    BomGroup, BomLayout, BomSettings, BottomPosition, BottomRotation, Column, ColumnSource,
    Construction, ConstructionEntry, ConstructionViaType, CplSettings, CplUnits, DxfEntry,
    DxfOptions, DxfUnit, FabPreset, FabRules, FabSizeLimits, FileNaming, FileOrigin,
    GerberFileNames, GerberSettings, HoleClearance, InnerFabRules, LayerFileName, LineNumbers,
    MicroviaLimits, MountValues, NAME_TEMPLATE_TOKENS, NameTemplate, NameTemplateError,
    NotFittedBom, NotFittedPaste, OutputJob, Outputs, PdfColour, PlacementAdjustment,
    PlacementCorrection, PlacementMatch, PreferredSeeds, ProjectFabPreset, SideValues, SlotCommand,
    StackupSuggestions, StepOptions,
};
pub use pad::{
    ConnectionStyle, Corner, Corners, Hole, HoleTolerance, MaskExpansion, Pad, PadCopperShape,
    PadForm, PadKind, PadRole, PadShape, PasteExpansion, Ratio, ZoneConnection,
};
pub use pcb::plated;
pub use pcb::{
    ACUTE_ANGLE_MIN, AccordionSettings, Amplitude, ArrowPosition, AspectRatioLimit, BoardCutout,
    BoardOutline, BoardSetup, Bounds, ConnectionTarget, ConnectionValue, CopperEntry, CopperRole,
    CornerStyle, DEFAULT_BOARD_THICKNESS, DEFAULT_COPPER, DEFAULT_FREQUENCY, DEFAULT_TOLERANCE,
    DesignRule, DielectricEntry, DielectricKind, DiffPair, Dimension, DimensionEnd,
    DimensionFormat, DimensionTextPosition, DimensionUnits, DrcCheck, DrcSeverities, EdgeBevel,
    EdgeConnector, FillShape, FootprintInstance, FootprintTextRef, FreePad, GraphicShape,
    GroupMember, HERSHEY_FONT, HoleRuleValues, Hop, Hotspot, HotspotRef, ImpedanceProfile,
    InDocument, Keepout, KeepoutRecord, KeepoutShape, KeepoutShapeKind, Layer, LayerGroup,
    LayerKind, LayerSet, LayerSpan, LengthMax, MatchedGroup, MeasureBounds, MeasureMax, Member,
    MemberKind, NOTO_SANS_FONT, Net, NetClass, NetRouting, NoSolution, OutputOrigin, PadEnd,
    PadNet, PadRef, PairOrigin, PathEnd, PatternPartner, PcbDocument, PcbGraphic, PcbText,
    PlatedEdge, PlatedEdges, PortableClass, PortableGroup, PortableLayers, PortableRule,
    PortableSpan, PourOver, ProfileKind, ProfileRow, ProfileSolve, Purpose,
    RETURN_PATH_IGNORE_LENGTH, Reachable, RememberedVia, ResolvedEntry, Restriction, RowFigures,
    RowSolved, RuleArea, RuleAreaShape, RuleField, RuleKind, RuleLayers, RuleScope, RuleSet,
    RuleValue, RuleValues, SawtoothSettings, Side, SignalPath, SilkMaskMode, SolderMask,
    SolderMasks, Stackup, StackupEntry, StackupInfo, StackupSeeds, StackupTotals, TeardropField,
    TeardropFill, TeardropKind, TeardropLocation, TeardropTarget, TeardropValues, TextAutoposition,
    TextOverride, Track, TrackGeometry, TromboneSettings, TuningAim, TuningPattern, TuningSettings,
    TuningShape, UnusedLayers, Via, ViaDiameter, ViaEnd, ViaRuleValues, ViaType, ViaTypeName, Zone,
    ZoneCutout, ZoneFill, ZoneFills, ZoneNameScheme, grids_and_guides_problem,
};
#[cfg(feature = "test-objects")]
pub use probe::Probe;
pub use project::{
    CrossReferenceStyles, LocationStyle, NotFittedDisplay, PairDetection, Project,
    ProjectProperties, ProjectProps, SHIPPED_PAIR_SUFFIXES, SchematicOptions, SheetStyle,
};
pub use schematic::{
    BorderZones, ComponentRef, EditedFrom, FieldText, FootprintCopy, FrameSize, Justify,
    JustifyAxis, NetLabel, NoConnect, Orientation, PartEntry, Port, PortDirection, PowerPort,
    PowerPortStyle, SchematicSheet, SheetFrame, SheetGraphic, SheetShape, SheetSize, SheetText,
    UnitInstance, UnitSuffix, Wire,
};
pub use transaction::{Transaction, TxError};
pub use typed_length::{LengthUnit, TypedLength};
pub use uuid::{ParseUuidError, Uuid};

/// Geometry types, re-exported so model users need no direct `reda-geom` dependency.
pub use reda_geom as geom;
