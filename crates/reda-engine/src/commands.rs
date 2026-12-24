//! The engine's own Commands: Project files, undo and redo, and, later, cross-Document
//! work.

pub mod appearance;
pub mod authoring;
pub mod backups;
pub mod board_template;
pub mod checks_report;
pub mod collection;
pub mod compatibility;
pub mod contact_sheet;
pub mod contacts;
pub mod document;
pub mod element_copy;
pub mod element_delete;
pub mod elements;
pub mod export_dxf;
pub mod export_pdf;
pub mod export_step;
pub mod extract;
pub mod fab_preset;
pub mod free_pad_edit;
pub mod history;
pub mod import_part;
pub mod inspection;
pub mod library;
pub mod library_check;
pub mod local_edits;
pub mod measure_package;
pub mod migration;
pub mod model_package;
pub mod model_picks;
pub mod models;
pub mod net_info;
pub mod object_defaults;
pub mod output_run;
pub mod package;
pub mod pcb_update;
mod permission;
pub mod port_partners;
pub mod preferences;
pub mod project;
mod project_recover;
pub mod properties;
pub mod query;
pub mod reannotate;
pub mod recovery;
pub mod relink;
pub mod rules_file;
mod settings;
pub mod silkscreen;
pub mod similar;
pub mod symbol_wizard;
pub mod sync;
pub mod unused_layers;
pub mod waiver_reason;
pub mod where_used;
pub mod write_through;
pub mod zone_fill;

use reda_command::Registry;
use reda_model::{Scope, Uuid};
use serde::{Deserialize, Deserializer};

/// Adds every Command defined in `reda-engine`.
pub fn register_all(registry: &mut Registry) {
    permission::register_all(registry);
    board_template::register_all(registry);
    checks_report::register_all(registry);
    document::register_all(registry);
    relink::register_all(registry);
    fab_preset::register_all(registry);
    elements::register_all(registry);
    export_dxf::register_all(registry);
    export_step::register_all(registry);
    export_pdf::register_all(registry);
    history::register_all(registry);
    import_part::register_all(registry);
    library::register_all(registry);
    collection::register_all(registry);
    contact_sheet::register_all(registry);
    inspection::register_all(registry);
    models::register_all(registry);
    appearance::register_all(registry);
    authoring::register_all(registry);
    contacts::register_all(registry);
    backups::register_all(registry);
    settings::register_all(registry);
    compatibility::register_all(registry);
    migration::register_all(registry);
    model_package::register_all(registry);
    measure_package::register_all(registry);
    where_used::register_all(registry);
    element_copy::register_all(registry);
    element_delete::register_all(registry);
    extract::register_all(registry);
    library_check::register_all(registry);
    local_edits::register_all(registry);
    free_pad_edit::register_all(registry);
    registry.add(unused_layers::Set);
    silkscreen::register_all(registry);
    net_info::register_all(registry);
    output_run::register_all(registry);
    pcb_update::register_all(registry);
    port_partners::register_all(registry);
    preferences::register_all(registry);
    object_defaults::register_all(registry);
    project::register_all(registry);
    package::register_all(registry);
    properties::register_all(registry);
    query::register_all(registry);
    reannotate::register_all(registry);
    rules_file::register_all(registry);
    similar::register_all(registry);
    symbol_wizard::register_all(registry);
    recovery::register_all(registry);
    sync::register_all(registry);
    zone_fill::register_all(registry);
    write_through::register_all(registry);
    waiver_reason::register_all(registry);
}

/// A param naming one file of the Project: `"project"` for the Project file, or a
/// Document's UUID. The same keys name the scopes of the edit result envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocumentRef(pub Scope);

impl<'de> Deserialize<'de> for DocumentRef {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<DocumentRef, D::Error> {
        let s = String::deserialize(d)?;
        if s == "project" {
            return Ok(DocumentRef(Scope::Project));
        }
        let uuid: Uuid = s.parse().map_err(|_| {
            serde::de::Error::custom(format!(
                "`document` must be \"project\" or a Document UUID, not {s:?}"
            ))
        })?;
        Ok(DocumentRef(Scope::Document(uuid)))
    }
}

impl schemars::JsonSchema for DocumentRef {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "DocumentRef".into()
    }

    fn json_schema(_: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "One file of the Project: \"project\" for the Project file, or a Document's UUID.",
            "anyOf": [
                { "const": "project", "type": "string" },
                { "type": "string", "format": "uuid" }
            ]
        })
    }
}
