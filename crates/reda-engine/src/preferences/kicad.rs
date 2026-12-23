//! Finding the user's KiCad 3D model library, which fills in the default of
//! `import.kicad_3d_models_dir`. Import
//! part resolves KiCad's model path variables to that folder; nothing else reads it.
//!
//! The first folder that exists, in this order:
//!
//! 1. a KiCad model variable set in the environment, newest KiCad first
//!    (`KICAD10_3DMODEL_DIR` … `KICAD6_3DMODEL_DIR`, then KiCad 5's `KISYS3DMOD`), as KiCad
//!    itself lets the environment override its paths;
//! 2. beside a `kicad` program found on `PATH`: `<prefix>/share/kicad/3dmodels` for a
//!    `<prefix>/bin/kicad` (Linux, BSD, Windows), `Contents/SharedSupport/3dmodels` for a
//!    macOS bundle's `Contents/MacOS/kicad`, and KiCad 5's `modules/packages3d`;
//! 3. KiCad's standard install folders: on Windows `KiCad\<version>\share\kicad\3dmodels`
//!    under Program Files (and a per-user install's), newest version first; on macOS the
//!    bundle in `/Applications`; elsewhere `/usr/share`, `/usr/local/share`, Flatpak and
//!    Snap.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The variables, newest KiCad first.
const VARIABLES: &[&str] = &[
    "KICAD10_3DMODEL_DIR",
    "KICAD9_3DMODEL_DIR",
    "KICAD8_3DMODEL_DIR",
    "KICAD7_3DMODEL_DIR",
    "KICAD6_3DMODEL_DIR",
    "KISYS3DMOD",
];

/// Which install layout to expect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Linux,
    MacOs,
    Windows,
}

impl Platform {
    /// The platform REDA was built for; other Unixes install as Linux does.
    pub fn current() -> Platform {
        if cfg!(target_os = "windows") {
            Platform::Windows
        } else if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::Linux
        }
    }
}

/// What detection looks at.
pub struct Probe<'a> {
    pub platform: Platform,
    /// An environment variable, by name.
    pub var: &'a dyn Fn(&str) -> Option<OsString>,
    /// The fixed standard folders, tried after the ones found through the variables.
    pub standard: Vec<PathBuf>,
}

impl Probe<'_> {
    /// The process's own environment and the platform's standard folders.
    pub fn system() -> Probe<'static> {
        let platform = Platform::current();
        Probe {
            platform,
            var: &|name| std::env::var_os(name),
            standard: standard_folders(platform),
        }
    }
}

/// The fixed folders KiCad's installers use for its 3D models on `platform`.
pub fn standard_folders(platform: Platform) -> Vec<PathBuf> {
    let paths: &[&str] = match platform {
        Platform::Linux => &[
            "/usr/share/kicad/3dmodels",
            "/usr/local/share/kicad/3dmodels",
            "/var/lib/flatpak/app/org.kicad.KiCad/current/active/files/share/kicad/3dmodels",
            "/snap/kicad/current/usr/share/kicad/3dmodels",
            "/usr/share/kicad/modules/packages3d",
        ],
        Platform::MacOs => &[
            "/Applications/KiCad/KiCad.app/Contents/SharedSupport/3dmodels",
            "/Applications/KiCad.app/Contents/SharedSupport/3dmodels",
            "/Library/Application Support/kicad/3dmodels",
            "/Library/Application Support/kicad/packages3d",
        ],
        Platform::Windows => &[],
    };
    paths.iter().map(PathBuf::from).collect()
}

/// The folders to try, in order (see the module comment).
fn candidates(probe: &Probe<'_>) -> Vec<PathBuf> {
    let var = |name: &str| (probe.var)(name).filter(|v| !v.is_empty());
    let mut out: Vec<PathBuf> = VARIABLES
        .iter()
        .filter_map(|name| var(name).map(PathBuf::from))
        .collect();
    let program = if probe.platform == Platform::Windows {
        "kicad.exe"
    } else {
        "kicad"
    };
    if let Some(path) = var("PATH") {
        for dir in std::env::split_paths(&path) {
            let exe = dir.join(program);
            if !exe.is_file() {
                continue;
            }
            // The program as `PATH` spells it first, so the folder reads as the user's own
            // path does (macOS's `/var` is `/private/var`); then, for a symlink such as
            // /usr/local/bin/kicad, the real install it leads to.
            let mut exes = vec![exe.clone()];
            if let Ok(real) = std::fs::canonicalize(&exe)
                && real != exe
            {
                exes.push(real);
            }
            for exe in exes {
                let Some(prefix) = exe.parent().and_then(Path::parent) else {
                    continue;
                };
                out.push(prefix.join("SharedSupport/3dmodels"));
                out.push(prefix.join("share/kicad/3dmodels"));
                out.push(prefix.join("share/kicad/modules/packages3d"));
            }
        }
    }
    match probe.platform {
        Platform::Windows => {
            // A machine-wide install, then a per-user one.
            for (root, under) in [
                ("ProgramFiles", "KiCad"),
                ("ProgramW6432", "KiCad"),
                ("LOCALAPPDATA", "Programs/KiCad"),
            ] {
                let Some(root) = var(root).map(PathBuf::from) else {
                    continue;
                };
                for version in versions(&root.join(under)) {
                    out.push(version.join("share/kicad/3dmodels"));
                }
            }
        }
        Platform::Linux => {
            if let Some(home) = var("HOME").map(PathBuf::from) {
                out.push(home.join(
                    ".local/share/flatpak/app/org.kicad.KiCad/current/active/files/share/kicad/3dmodels",
                ));
            }
        }
        Platform::MacOs => {}
    }
    out.extend(probe.standard.iter().cloned());
    out
}

/// The version folders under a Windows `KiCad` folder (`8.0`, `9.0`, …), newest first.
fn versions(kicad: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(kicad) else {
        return Vec::new();
    };
    let mut found: Vec<(Vec<u64>, PathBuf)> = entries
        .filter_map(Result::ok)
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let number: Vec<u64> = name
                .split('.')
                .map(|p| p.parse().ok())
                .collect::<Option<_>>()?;
            Some((number, e.path()))
        })
        .collect();
    found.sort();
    found.into_iter().rev().map(|(_, path)| path).collect()
}

/// The KiCad 3D models folder `probe` finds, if any.
pub fn detect_with(probe: &Probe<'_>) -> Option<PathBuf> {
    candidates(probe).into_iter().find(|p| p.is_dir())
}

/// The KiCad 3D models folder on this machine, found once per run.
pub fn detect() -> Option<PathBuf> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND.get_or_init(|| detect_with(&Probe::system())).clone()
}
