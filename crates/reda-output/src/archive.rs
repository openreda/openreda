//! The zip a job run writes: every file at the top level, deflated, in the order given,
//! each dated 1980-01-01 00:00 (the earliest date a zip holds), so the same files give the
//! same bytes on every run and platform. The run's date is in the Output Manifest alone.

use std::io::{Cursor, Write};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, System, ZipWriter};

use crate::plot::OutputFile;

/// The zip of `files`, every entry dated 1980-01-01 00:00.
pub fn zip(files: &[OutputFile]) -> Vec<u8> {
    let stamp = DateTime::default();
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(stamp)
        // The zip crate's default origin is the platform it was built for (DOS on Windows),
        // which changes the bytes; every platform says Unix, with its permissions.
        .system(System::Unix)
        .unix_permissions(0o644);
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for file in files {
        writer
            .start_file(file.name.as_str(), options)
            .and_then(|()| writer.write_all(&file.bytes).map_err(Into::into))
            .expect("writing a zip in memory does not fail");
    }
    writer
        .finish()
        .expect("writing a zip in memory does not fail")
        .into_inner()
}
