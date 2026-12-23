//! `checks.report`: runs ERC or DRC with its run Command's parameters, takes the Sync
//! Change List, or measures the board's lengths, and writes it to a JSON or HTML file (and
//! the length report to CSV too). It spans the schematic, the board and Sync, so it lives
//! in the engine. `erc.run`, `drc.run` and `pcb.length.report` stay pure queries.
//!
//! A report depends only on the design and the Clock, so it is the same file byte for
//! byte under a fixed Clock.

mod html;
mod length;

use std::path::PathBuf;

use reda_command::{Command, CommandError, Context, Kind, Meta, Registry};
use reda_model::{DrcCheck, Project, Severity, Uuid, Violation, Waiver};
use reda_pcb::DrcRunParams;
use reda_schematic::erc::ErcRunParams;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::fs::write_atomic;
use crate::sync::{self, NO_PCB};

pub(crate) fn register_all(registry: &mut Registry) {
    registry.add(ChecksReport);
}

pub struct ChecksReport;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ChecksReportParams {
    /// Where to write the report. A relative path is taken from the Project folder.
    pub path: PathBuf,
    pub format: ReportFormat,
    #[serde(flatten)]
    pub of: ReportOf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReportFormat {
    /// The run's result, with a per-check summary and the stale Waivers.
    Json,
    /// A page with a per-check summary and sections for the Violations, the waived
    /// Violations, the stale Waivers and (for DRC) the health checks.
    Html,
    /// The length report only: one line per member, and per group for a member of
    /// several, with the group's name repeated.
    Csv,
}

/// What the report is of, with the parameters of its run Command.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReportOf {
    /// ERC, with `erc.run`'s parameters.
    Erc(ErcRunParams),
    /// DRC, with `drc.run`'s parameters.
    Drc(DrcRunParams),
    /// The Change List `sync.preview` returns.
    Sync(SyncReportParams),
    /// Each Matched Group with its members, then every member under a `length` record
    /// that is in no group, with what `pcb.length.report` returns for each and a pair's
    /// skew.
    Length(LengthReportParams),
}

/// What a length report lists beyond the groups and the members under a record.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LengthReportParams {
    /// Every other Net of the board too, with its lengths and delay and no limits.
    #[serde(default)]
    pub all: bool,
}

/// A Sync report takes no further parameters.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SyncReportParams {}

#[derive(Debug, Serialize, JsonSchema)]
pub struct ChecksReportResult {
    /// The file written.
    pub path: PathBuf,
    /// ERC and DRC: the Errors and Warnings listed, waived ones left out. Sync: the
    /// out-of-sync count. Length: the members listed.
    pub count: usize,
}

impl Command for ChecksReport {
    const META: Meta = Meta {
        id: "checks.report",
        title: "Write Check Report",
        description: "Runs ERC (`kind: erc`) or DRC (`kind: drc`) with the same parameters \
                      as `erc.run` or `drc.run`, or takes the Change List of \
                      `sync.preview` (`kind: sync`), and writes it to `path` as JSON or \
                      HTML. Waived Violations are always listed, each naming its Waiver. \
                      The JSON is the run's result with `kind`, `project`, `generated` \
                      (the Clock, ms), a per-check `summary` and the `stale_waivers`; the \
                      HTML has a per-check summary and Violations, waived, stale-Waiver \
                      and (DRC) health sections. `kind: length` writes the board's \
                      lengths for review: each Matched Group (`groups`, by name) with its \
                      members, then every Signal Path, Differential Pair and Net under a \
                      `length` record that is in no group, and with `all: true` every \
                      other Net. Its JSON `members` are what `pcb.length.report` returns \
                      for them, each once, a pair's with its `skew` and the `diff_pair` \
                      skew limit; it is also written as HTML, or as CSV (`format: csv`, \
                      this kind only) with one line per member and the group's name \
                      repeated, lengths in mm and delays in ps. Nothing in the design \
                      changes.",
        category: "checks",
        icon: "drc",
        kind: Kind::File,
    };
    type Params = ChecksReportParams;
    type Output = ChecksReportResult;

    fn run(
        &self,
        cx: &mut Context<'_>,
        p: ChecksReportParams,
    ) -> Result<ChecksReportResult, CommandError> {
        let generated = cx.now();
        let location = cx.session()?.location.clone();
        let path = match location {
            Some(folder) if p.path.is_relative() => folder.join(&p.path),
            None if p.path.is_relative() => {
                return Err(CommandError::rejected(
                    "the Project has no folder yet: give an absolute path",
                ));
            }
            _ => p.path.clone(),
        };
        let (bytes, count) = build(cx, p.of, p.format, generated)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| write_error(&path, &e))?;
        }
        write_atomic(&path, &bytes).map_err(|e| write_error(&path, &e))?;
        Ok(ChecksReportResult { path, count })
    }
}

/// The report of `of` in `format`, stamped `generated`, and its count.
fn build(
    cx: &mut Context<'_>,
    of: ReportOf,
    format: ReportFormat,
    generated: reda_command::Timestamp,
) -> Result<(Vec<u8>, usize), CommandError> {
    let project = cx.project()?;
    let header = Header {
        project: project.props().name.clone(),
        generated: generated.0,
        utc: generated.utc(),
    };
    if format == ReportFormat::Csv && !matches!(of, ReportOf::Length(_)) {
        return Err(CommandError::invalid_params(
            "/format",
            "CSV is written for the length report only (`kind: length`)",
        ));
    }
    let (report, count) = match of {
        ReportOf::Erc(mut params) => {
            params.include_waived = true;
            let library = |uuids: &[Uuid]| cx.library_parts(uuids);
            let run = reda_schematic::erc::run(project, &library, &params)?;
            let count = unwaived(&run.violations);
            (Report::checks("erc", project, to_value(&run)?), count)
        }
        ReportOf::Drc(mut params) => {
            params.include_waived = true;
            let run = reda_pcb::drc_run(project, cx.fonts(), sync::drc_state, &params)?;
            let count = unwaived(&run.violations);
            (Report::checks("drc", project, to_value(&run)?), count)
        }
        ReportOf::Sync(SyncReportParams {}) => {
            let list = sync::plan(project).ok_or_else(|| CommandError::unavailable(NO_PCB))?;
            let count = list.count;
            (Report::Sync(to_value(&list)?), count)
        }
        ReportOf::Length(LengthReportParams { all }) => {
            let pcb = project
                .pcb()
                .ok_or_else(|| CommandError::unavailable(NO_PCB))?;
            let copper = reda_pcb::Copper::of_with_fonts(project, cx.fonts())
                .ok_or_else(|| CommandError::unavailable(NO_PCB))?;
            let report = reda_pcb::length::report::board(pcb, &copper, all);
            let count = report.members.len();
            (Report::Length(report), count)
        }
    };
    let bytes = match format {
        ReportFormat::Json => {
            let mut text = serde_json::to_string_pretty(&report.json(&header))
                .map_err(|e| CommandError::internal(e.to_string()))?;
            text.push('\n');
            text.into_bytes()
        }
        ReportFormat::Html => html::page(&report, &header).into_bytes(),
        ReportFormat::Csv => match &report {
            Report::Length(lengths) => length::csv(lengths).into_bytes(),
            _ => unreachable!("refused above"),
        },
    };
    Ok((bytes, count))
}

/// The reports an Output Job run writes to `reports/`.
#[derive(Clone, Copy, Debug)]
pub(crate) enum JobReport {
    Erc,
    Drc,
    ChangeList,
    /// Only when the board has a Matched Group or a `length` record: see
    /// [`JobReport::applies`].
    Length,
}

impl JobReport {
    pub(crate) const ALL: [JobReport; 4] = [
        JobReport::Erc,
        JobReport::Drc,
        JobReport::ChangeList,
        JobReport::Length,
    ];

    /// Whether a run writes it for `project`: the length report only when the board has
    /// a Matched Group or a `length` record, since it is empty otherwise.
    pub(crate) fn applies(self, project: &Project) -> bool {
        match self {
            JobReport::Length => project.pcb().is_some_and(|pcb| {
                pcb.matched_groups().next().is_some()
                    || pcb.rules().any(|r| r.kind == reda_model::RuleKind::Length)
            }),
            _ => true,
        }
    }

    /// The file name, such as `Demo-drc.json`.
    pub(crate) fn file_name(self, project: &str) -> String {
        let kind = match self {
            JobReport::Erc => "erc",
            JobReport::Drc => "drc",
            JobReport::ChangeList => "change-list",
            JobReport::Length => "length",
        };
        format!("{project}-{kind}.json")
    }

    /// The run report's function for it.
    pub(crate) fn function(self) -> &'static str {
        match self {
            JobReport::Erc => "erc_report",
            JobReport::Drc => "drc_report",
            JobReport::ChangeList => "change_list_report",
            JobReport::Length => "length_report",
        }
    }
}

/// The JSON report a job run writes, as `checks.report` writes it, stamped `generated`.
/// The run's `design` fingerprint is left out: it only means something inside one session,
/// and it would change the report with every build of REDA.
pub(crate) fn job_report(
    cx: &mut Context<'_>,
    which: JobReport,
    generated: reda_command::Timestamp,
) -> Result<Vec<u8>, CommandError> {
    let of = match which {
        JobReport::Erc => ReportOf::Erc(ErcRunParams::default()),
        JobReport::Drc => ReportOf::Drc(DrcRunParams::default()),
        JobReport::ChangeList => ReportOf::Sync(SyncReportParams {}),
        JobReport::Length => ReportOf::Length(LengthReportParams::default()),
    };
    let (bytes, _) = build(cx, of, ReportFormat::Json, generated)?;
    let mut value: Value =
        serde_json::from_slice(&bytes).map_err(|e| CommandError::internal(e.to_string()))?;
    if let Some(map) = value.as_object_mut() {
        map.remove("design");
    }
    let mut text =
        serde_json::to_string_pretty(&value).map_err(|e| CommandError::internal(e.to_string()))?;
    text.push('\n');
    Ok(text.into_bytes())
}

fn write_error(path: &std::path::Path, e: &std::io::Error) -> CommandError {
    CommandError::rejected(format!("could not write {}: {e}", path.display()))
}

fn to_value(value: &impl Serialize) -> Result<Value, CommandError> {
    serde_json::to_value(value).map_err(|e| CommandError::internal(e.to_string()))
}

fn unwaived(violations: &[Violation]) -> usize {
    violations.iter().filter(|v| v.waiver.is_none()).count()
}

/// What every report starts with.
pub(super) struct Header {
    project: String,
    /// Milliseconds since the Unix epoch, from the Clock.
    generated: i64,
    utc: String,
}

/// One check's line of the summary.
#[derive(Debug, Serialize)]
struct Summary {
    check: String,
    severity: Severity,
    /// The Violations listed, waived ones left out.
    count: usize,
    waived: usize,
}

/// A report's content, before it is written out.
enum Report {
    Checks {
        kind: &'static str,
        /// The run Command's result.
        run: Value,
        violations: Vec<Violation>,
        stale_waivers: Vec<Waiver>,
        /// Waivers by UUID, for the waived Violations' reasons.
        waivers: Vec<Waiver>,
    },
    /// The Change List.
    Sync(Value),
    /// The board's lengths.
    Length(reda_pcb::length::report::BoardReport),
}

impl Report {
    fn checks(kind: &'static str, project: &Project, run: Value) -> Report {
        let violations: Vec<Violation> =
            serde_json::from_value(run["violations"].clone()).unwrap_or_default();
        let waivers: Vec<Waiver> = project
            .documents()
            .flat_map(|d| {
                let sheet = project.schematic_sheet(d.uuid).into_iter();
                let board = project.pcb_document(d.uuid).into_iter();
                sheet
                    .flat_map(|s| s.waivers())
                    .chain(board.flat_map(|b| b.waivers()))
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .collect();
        let unmatched: Vec<Uuid> =
            serde_json::from_value(run["unmatched_waivers"].clone()).unwrap_or_default();
        let stale_waivers = (unmatched.iter())
            .filter_map(|u| waivers.iter().find(|w| w.uuid == *u).cloned())
            .collect();
        Report::Checks {
            kind,
            run,
            violations,
            stale_waivers,
            waivers,
        }
    }

    /// The per-check summary, in the order the checks first appear in the run.
    fn summary(violations: &[Violation]) -> Vec<Summary> {
        let mut out: Vec<Summary> = Vec::new();
        for v in violations {
            let line = match out.iter_mut().position(|s| s.check == v.check) {
                Some(i) => &mut out[i],
                None => {
                    out.push(Summary {
                        check: v.check.clone(),
                        severity: v.severity,
                        count: 0,
                        waived: 0,
                    });
                    out.last_mut().expect("just pushed")
                }
            };
            if v.waiver.is_some() {
                line.waived += 1;
            } else {
                line.count += 1;
            }
        }
        out
    }

    fn json(&self, header: &Header) -> Value {
        let mut out = match self {
            Report::Checks {
                kind,
                run,
                violations,
                stale_waivers,
                ..
            } => {
                let mut out = run.clone();
                out["kind"] = json!(kind);
                out["summary"] = json!(Report::summary(violations));
                out["stale_waivers"] = json!(stale_waivers);
                out
            }
            Report::Sync(list) => json!({"kind": "sync", "change_list": list}),
            Report::Length(lengths) => {
                let mut out = serde_json::to_value(lengths).unwrap_or_default();
                out["kind"] = json!("length");
                out
            }
        };
        out["project"] = json!(header.project);
        out["generated"] = json!(header.generated);
        out
    }
}

/// Whether `check` is one of DRC's health checks.
fn is_health(check: &str) -> bool {
    DrcCheck::HEALTH.iter().any(|c| c.id() == check)
}
