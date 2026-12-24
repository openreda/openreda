//! One of REDA's own Models from its folder, for a Model Body to place.

use std::path::{Path, PathBuf};

use reda_3d::{ContactShapes, Footings, Placeable, Proofs};
use reda_command::{CommandError, Context};
use reda_model::{Footprint, ModelBody, ModelHash, ModelUse, Native, PinnedVariant, Uuid};
use reda_package::{Document, PackageFiles};

use super::ModelWarning;
use crate::commands::model_package::accepted_with_files;
use crate::contacts::{contact_pads, numbered_faults, placement};

/// A package read and checked for attaching, in the configuration and finish chosen.
#[derive(Clone, Debug)]
pub struct AttachedPackage {
    /// The digest of its `package.json`.
    pub hash: ModelHash,
    /// The name of its folder, which the Model Body shows.
    pub file_name: String,
    placed: Placeable,
    files: PackageFiles,
}

/// The package folder `path` means: a folder, or the `package.json` in one.
pub fn package_folder(path: &Path) -> Option<PathBuf> {
    match path
        .file_name()
        .is_some_and(|name| name == Document::Package.file_name())
    {
        true => path.parent().map(Path::to_owned),
        false => path.is_dir().then(|| path.to_owned()),
    }
}

impl AttachedPackage {
    /// Reads the package in `folder`. One REDA doesn't take is `rejected` with the reason,
    /// and a configuration or finish it hasn't got is `not_found`. Left out, the
    /// configuration is its first and the finish its base one.
    pub fn read(
        folder: &Path,
        configuration: Option<Uuid>,
        finish: Option<Uuid>,
        proofs: &Proofs,
    ) -> Result<AttachedPackage, CommandError> {
        let (package, files) = accepted_with_files(folder, proofs)?;
        let lacks = |what: &str| CommandError::not_found(format!("the Model has no such {what}"));
        let configuration =
            (package.configuration(configuration)).map_err(|_| lacks("configuration"))?;
        let configuration = configuration.id;
        package.variant(finish).map_err(|_| lacks("finish"))?;
        let whole = std::path::absolute(folder).unwrap_or_else(|_| folder.to_owned());
        let name = whole.file_name().unwrap_or_default().to_string_lossy();
        Ok(AttachedPackage {
            hash: ModelHash::new(package.revision.clone()),
            file_name: match name.is_empty() {
                true => "model".into(),
                false => name.into_owned(),
            },
            placed: Placeable {
                package,
                configuration,
                finish,
            },
            files,
        })
    }

    /// Its contacts where `body` puts it on its Footprint.
    pub fn footings(&self, body: &ModelBody) -> Footings {
        ContactShapes::of(&self.placed.package).placed(&placement(body))
    }

    /// What a Body on `footprint` that puts its contacts at `footings` keeps of it, each
    /// contact on the Pads with its number.
    pub fn native(&self, footings: &Footings, footprint: &Footprint) -> Native {
        let package = &self.placed.package;
        Native {
            id: package.manifest.id,
            configuration: self.placed.configuration,
            variants: (package.variant_digests.iter())
                .map(|(id, digest)| PinnedVariant {
                    id: *id,
                    record: digest.as_str().into(),
                })
                .collect(),
            finish: self.placed.finish,
            contacts: contact_pads(footings, footprint),
        }
    }

    /// Why its contacts at `footings` don't sit on the Pads of `footprint`. A Model without
    /// contacts, such as a heatsink, has none that could.
    pub fn warnings(&self, footings: &Footings, footprint: &Footprint) -> Vec<ModelWarning> {
        if footings.contacts.is_empty() {
            return Vec::new();
        }
        (numbered_faults(footings, footprint).into_iter())
            .map(|message| ModelWarning {
                code: "contact_off_pad".into(),
                message,
            })
            .collect()
    }

    /// Keeps its records in the session for the save that embeds them.
    pub fn keep(&self, cx: &Context<'_>) {
        for (digest, bytes) in self.files.records() {
            cx.keep_record(&digest, bytes.into());
        }
    }
}

/// The files of the native Model that `model` is, with every finish `native` has at hand.
pub fn stored(
    native: &Native,
    model: &ModelUse,
    find: super::Find<'_>,
) -> Result<PackageFiles, CommandError> {
    let variants: Vec<(String, String)> = (native.variants.iter())
        .map(|v| (v.id.to_string(), v.record.to_string()))
        .collect();
    PackageFiles::of_records(&model.model, &variants, find)
        .map_err(|lost| CommandError::not_found(format!("Model {}: {lost}", native.id)))
}
