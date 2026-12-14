//! Compatibility checks of a recorded run (CORE 10.3 step 1, CORE 11).
//!
//! - The format (`tape_format`, `xenc`, hash algorithm) must be supported.
//!   Nothing relaxes this: a tape in an unknown format is never decoded.
//! - The core fingerprint must equal the running one. Only this check can
//!   be relaxed, with `allow_core_drift`, and then the result is
//!   [`Conformance::NonConforming`], which can never certify a run.
//! - Damage (a bad checksum, a wrong manifest hash) is
//!   [`TapeError::Corrupt`] and is never relaxed either.
//!
//! An incompatibility names the field, the recorded value and the running
//! value; a fingerprint mismatch names the first input of the fingerprint
//! that differs.

use crate::error::{Result, TapeError};
use crate::manifest::{
    Build, CrateRef, FingerprintInput, Format, HashAlgorithm, Manifest, TAPE_FORMAT, Tier,
};
use xynthex_types::XENC_VERSION;
use xynthex_types::xenc::SortedVec;

/// Whether a run can certify.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Conformance {
    /// The recorded core equals the running one.
    Conforming,
    /// The cores differ and the check was relaxed: diagnostics only.
    NonConforming {
        /// The first differing fingerprint input.
        drift: Box<TapeError>,
    },
}

fn incompatible(field: &str, recorded: impl ToString, running: impl ToString) -> TapeError {
    TapeError::Incompatible {
        field: field.to_owned(),
        recorded: recorded.to_string(),
        running: running.to_string(),
    }
}

/// Checks the format group.
///
/// # Errors
///
/// [`TapeError::Incompatible`] for an unsupported tape format, `xenc`
/// version or hash algorithm.
pub fn check_format(format: &Format) -> Result<()> {
    if format.tape_format != TAPE_FORMAT {
        return Err(incompatible(
            "format.tape_format",
            format.tape_format,
            TAPE_FORMAT,
        ));
    }
    if format.xenc != XENC_VERSION {
        return Err(incompatible("format.xenc", format.xenc, XENC_VERSION));
    }
    match format.hash {
        HashAlgorithm::Blake3 => Ok(()),
    }
}

fn crates(s: &SortedVec<CrateRef>) -> String {
    s.as_slice()
        .iter()
        .map(|c| format!("{} {} {}", c.name, c.version, c.checksum))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The first differing input of two fingerprints.
fn fingerprint_diff(recorded: &FingerprintInput, running: &FingerprintInput) -> TapeError {
    let f = "core_fingerprint";
    if recorded.tape_format != running.tape_format {
        return incompatible(
            &format!("{f}.tape_format"),
            recorded.tape_format,
            running.tape_format,
        );
    }
    if recorded.xenc != running.xenc {
        return incompatible(&format!("{f}.xenc"), recorded.xenc, running.xenc);
    }
    if recorded.source_trees != running.source_trees {
        // Name the first crate whose tree differs.
        let rec = recorded.source_trees.as_slice();
        let run = running.source_trees.as_slice();
        for (name, tree) in rec {
            let other = run.iter().find(|(n, _)| n == name).map(|(_, t)| t.as_str());
            if other != Some(tree.as_str()) {
                return incompatible(
                    &format!("{f}.source_trees.{name}"),
                    tree,
                    other.unwrap_or("absent"),
                );
            }
        }
        for (name, tree) in run {
            if !rec.iter().any(|(n, _)| n == name) {
                return incompatible(&format!("{f}.source_trees.{name}"), "absent", tree);
            }
        }
    }
    if recorded.core_set != running.core_set {
        return incompatible(
            &format!("{f}.core_set"),
            crates(&recorded.core_set),
            crates(&running.core_set),
        );
    }
    if recorded.rustc != running.rustc {
        return incompatible(&format!("{f}.rustc"), &recorded.rustc, &running.rustc);
    }
    if recorded.profile != running.profile {
        return incompatible(&format!("{f}.profile"), &recorded.profile, &running.profile);
    }
    if recorded.opt_level != running.opt_level {
        return incompatible(
            &format!("{f}.opt_level"),
            &recorded.opt_level,
            &running.opt_level,
        );
    }
    if recorded.features != running.features {
        return incompatible(
            &format!("{f}.features"),
            recorded.features.as_slice().join(","),
            running.features.as_slice().join(","),
        );
    }
    incompatible(
        &format!("{f}.config_schema"),
        recorded.config_schema,
        running.config_schema,
    )
}

/// Checks a recorded manifest against the running core (CORE 10.3 step 1;
/// the manifest hash and the frame checksums are checked when it is read).
///
/// # Errors
///
/// [`TapeError::Incompatible`] for an unsupported format or, unless
/// `allow_core_drift`, a different core fingerprint;
/// [`TapeError::Corrupt`] if the recorded fingerprint is not the hash of
/// its recorded inputs.
pub fn check(
    recorded: &Manifest,
    running: &FingerprintInput,
    allow_core_drift: bool,
) -> Result<Conformance> {
    check_format(&recorded.format)?;
    if recorded.fingerprint_input.fingerprint()? != recorded.core_fingerprint {
        return Err(TapeError::Corrupt {
            file: "manifest.xm",
            offset: 0,
            reason: "the core fingerprint is not the hash of its inputs",
        });
    }
    if recorded.core_fingerprint == running.fingerprint()? {
        return Ok(Conformance::Conforming);
    }
    let drift = fingerprint_diff(&recorded.fingerprint_input, running);
    if allow_core_drift {
        Ok(Conformance::NonConforming {
            drift: Box::new(drift),
        })
    } else {
        Err(drift)
    }
}

/// Checks that a run may be re-simulated here (CORE 10.3, 11): the agent
/// crates must be equal, and the tier must allow this build.
///
/// # Errors
///
/// [`TapeError::Incompatible`] naming the field that forbids it.
pub fn check_resim(
    recorded: &Manifest,
    running_build: &Build,
    running_agents: &SortedVec<CrateRef>,
) -> Result<()> {
    if &recorded.dependencies.agents != running_agents {
        return Err(incompatible(
            "dependencies.agents",
            crates(&recorded.dependencies.agents),
            crates(running_agents),
        ));
    }
    match recorded.run.tier {
        Tier::CrossPlatform => Ok(()),
        Tier::External => Err(incompatible(
            "run.tier",
            "External (reproducible only through the tape)",
            "re-simulation",
        )),
        Tier::SamePlatform => {
            let b = &recorded.build;
            let same = [
                (
                    "build.target_triple",
                    &b.target_triple,
                    &running_build.target_triple,
                ),
                ("build.git_commit", &b.git_commit, &running_build.git_commit),
                ("build.rustc", &b.rustc, &running_build.rustc),
                ("build.profile", &b.profile, &running_build.profile),
                ("build.opt_level", &b.opt_level, &running_build.opt_level),
            ];
            for (field, rec, run) in same {
                if rec != run {
                    return Err(incompatible(field, rec, run));
                }
            }
            if b.features != running_build.features || b.dirty || running_build.dirty {
                return Err(incompatible(
                    "build",
                    "the recorded SamePlatform build",
                    "a different or dirty build",
                ));
            }
            Ok(())
        }
    }
}
