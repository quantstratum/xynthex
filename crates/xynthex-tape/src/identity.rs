//! The scenario hash and the run identity (CORE 7.1;
//! `docs/design/scenarios.md` 6.1, DES-SCEN; `docs/design/registry.md` 2.1,
//! DES-REG).
//!
//! The scenario hash is BLAKE3 over [`SCENARIO_DOMAIN`], one 0 byte, then
//! the canonical scenario bytes of the manifest:
//!
//! 1. the simulated start instant and the stop condition, `xenc` encoded as
//!    the run group encodes them;
//! 2. the controlled agent ids of the lockstep group, ascending, as an
//!    `Option` of a sequence: a run with no group encodes `None`, so it
//!    never hashes like a run with one;
//! 3. the number of configuration blocks, `u32`, then every block in
//!    ascending schema id, each as it stands in `manifest.xm` (schema id,
//!    version, body), but the occurrence block ([`SCHEMA_OCCURRENCE`]).
//!
//! The bytes are injective because every part is self delimiting (fixed
//! size, tagged or length prefixed) and the block list carries its count:
//! a reader always knows where each part ends, so no block list can be
//! read as another list plus a lockstep group.
//!
//! The library scenario block and the occurrence block (DES-SCEN 6.2) are
//! the manifest's library extension ([`Manifest::library`], XM5-10); the
//! hash reads the scenario block from there and drops the occurrence
//! block.
//!
//! Nothing else enters: not the seed, the `RunId`, the clock mode, the
//! speed factor, the tier, the build, nor the group's `max_commands`,
//! `role`, `training_ref` or `policy_hash`. The baseline, control and
//! trained runs of one seed share the hash and so the `RunId`.
//!
//! `RunId` is UUIDv5 under [`ROOT_NAMESPACE`] over the 32 bytes of the
//! scenario hash followed by the seed as 8 bytes little endian. Both are
//! functions of the manifest alone (DES-REG 8).
//!
//! The `ExecutionId` is not here: it is random, written by the driver to
//! `diag/` and never hashed (CORE 7.1).

use crate::error::{Result, TapeError};
use crate::manifest::{Block, Manifest, StopCondition};
use uuid::Uuid;
use xynthex_types::SimTime;
use xynthex_types::xenc::{Encode, SortedVec, XencError};

/// The domain of the scenario hash; one 0 byte follows it.
pub const SCENARIO_DOMAIN: &[u8] = b"xynthex-scenario/1";

/// The Xynthex root namespace of `RunId` (CORE 7.1). Fixed by XM5-06; never
/// changes, since every `RunId` derives from it.
pub const ROOT_NAMESPACE: Uuid = Uuid::from_bytes([
    0x03, 0xc0, 0x18, 0x91, 0xd7, 0xb3, 0x41, 0xaa, 0xbc, 0x1d, 0xf7, 0x42, 0x89, 0xb5, 0x39, 0xc3,
]);

/// Schema id of the library scenario block, kind `scenario`, version 1
/// (DES-SCEN 6.2). Enters the scenario hash.
pub const SCHEMA_SCENARIO: u16 = 7;

/// Schema id of the occurrence block (DES-SCEN 6.2). Never enters the
/// scenario hash: changing a threshold does not change what runs.
pub const SCHEMA_OCCURRENCE: u16 = 8;

/// Schema id of the refusals block of a lockstep run (ADR 0016 section
/// 15). Never a configuration block; never enters the scenario hash.
pub const SCHEMA_REFUSALS: u16 = 9;

/// Version of the refusals block.
pub const REFUSALS_VERSION: u16 = 1;

/// Schema id of the benchmark group block of a baseline or tuning run
/// (`docs/design/registry.md` 12.2). Never a configuration block; never
/// enters the scenario hash.
pub const SCHEMA_BENCHMARK: u16 = 10;

/// Version of the benchmark group block.
pub const BENCHMARK_VERSION: u16 = 2;

/// Schema id of the trigger block (XM8-15a): the cascade cap of a run
/// whose cap is not the default. A configuration block: it enters the
/// scenario hash, since the cap decides which triggers fire in an input.
pub const SCHEMA_TRIGGERS: u16 = 11;

/// Version of the trigger block.
pub const TRIGGERS_VERSION: u16 = 1;

/// Schema id of the carry block (ADR 0025): the positions a run carries
/// from the previous one, present only when there are some. A
/// configuration block: it enters the scenario hash, since the positions
/// are part of the run's initial state. Its body belongs to the host that
/// writes it (`xynthex_scenarios::run_files`).
pub const SCHEMA_CARRY: u16 = 12;

/// The canonical scenario bytes of `manifest`.
///
/// # Errors
///
/// [`XencError`] for a block with a reserved schema id (7 or 8) among the
/// fixed blocks, two blocks with one schema id, or an encoding error.
pub fn scenario_bytes(manifest: &Manifest) -> core::result::Result<Vec<u8>, XencError> {
    let controlled: Option<Vec<u32>> = manifest
        .lockstep
        .as_ref()
        .map(|group| group.controlled().collect());
    canonical(
        manifest.run.start,
        manifest.run.stop,
        controlled,
        [
            &manifest.initial_config,
            &manifest.agents,
            &manifest.fundamental,
        ],
        &library_blocks(manifest),
    )
}

/// The manifest's library blocks (DES-SCEN 6.2), empty for a scenario
/// outside the library. The occurrence block is dropped by [`canonical`].
fn library_blocks(manifest: &Manifest) -> Vec<Block> {
    manifest
        .library
        .iter()
        .flat_map(|l| [l.scenario.clone(), l.occurrence.clone()])
        .chain(manifest.trigger_cap.map(crate::manifest::triggers_block))
        .chain(manifest.carry.iter().cloned())
        .collect()
}

/// The canonical bytes from their parts: `fixed` are the manifest's three
/// configuration blocks, `extra` the blocks of DES-SCEN 6.2 from the
/// manifest's library extension. The occurrence block is dropped only from
/// `extra`; a fixed block with schema id 7 or 8 is refused.
fn canonical(
    start: SimTime,
    stop: StopCondition,
    controlled: Option<Vec<u32>>,
    fixed: [&Block; 3],
    extra: &[Block],
) -> core::result::Result<Vec<u8>, XencError> {
    if fixed
        .iter()
        .any(|b| b.schema == SCHEMA_SCENARIO || b.schema == SCHEMA_OCCURRENCE)
    {
        return Err(XencError::Invalid {
            what: "a fixed configuration block with a reserved schema id",
        });
    }
    let mut blocks: Vec<&Block> = fixed
        .into_iter()
        .chain(extra.iter().filter(|b| b.schema != SCHEMA_OCCURRENCE))
        .collect();
    blocks.sort_by_key(|b| b.schema);
    if blocks.windows(2).any(|w| w[0].schema == w[1].schema) {
        return Err(XencError::Invalid {
            what: "two configuration blocks with one schema id",
        });
    }
    let controlled = controlled.map(SortedVec::new).transpose()?;
    let count = u32::try_from(blocks.len()).map_err(|_| XencError::Invalid {
        what: "too many configuration blocks",
    })?;
    let mut out = Vec::new();
    start.encode(&mut out)?;
    stop.encode(&mut out)?;
    controlled.encode(&mut out)?;
    count.encode(&mut out)?;
    for b in blocks {
        b.encode(&mut out)?;
    }
    Ok(out)
}

/// BLAKE3 of the domain, a 0 byte and `bytes`.
fn hash_canonical(bytes: &[u8]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(SCENARIO_DOMAIN);
    h.update(&[0]);
    h.update(bytes);
    *h.finalize().as_bytes()
}

/// The scenario hash of `manifest`.
///
/// # Errors
///
/// As [`scenario_bytes`], as a [`TapeError::Xenc`].
pub fn scenario_hash(manifest: &Manifest) -> Result<[u8; 32]> {
    let bytes = scenario_bytes(manifest).map_err(TapeError::xenc("manifest.xm"))?;
    Ok(hash_canonical(&bytes))
}

/// `RunId`: UUIDv5 under [`ROOT_NAMESPACE`] over the scenario hash and the
/// seed, 8 bytes little endian.
#[must_use]
pub fn run_id(scenario_hash: &[u8; 32], seed: u64) -> Uuid {
    let mut name = [0u8; 40];
    name[..32].copy_from_slice(scenario_hash);
    name[32..].copy_from_slice(&seed.to_le_bytes());
    Uuid::new_v5(&ROOT_NAMESPACE, &name)
}

/// The `RunId` of `manifest` in text form (lower case, hyphenated), as the
/// run group records it.
///
/// # Errors
///
/// As [`scenario_hash`].
pub fn run_id_of(manifest: &Manifest) -> Result<String> {
    let hash = scenario_hash(manifest)?;
    Ok(run_id(&hash, manifest.run.seed).hyphenated().to_string())
}

/// Sets the run group's `run_id` to the `RunId` of `manifest`.
///
/// # Errors
///
/// As [`scenario_hash`].
pub fn assign_run_id(manifest: &mut Manifest) -> Result<()> {
    manifest.run.run_id = run_id_of(manifest)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(schema: u16, version: u16, bytes: Vec<u8>) -> Block {
        Block {
            schema,
            version,
            bytes,
        }
    }

    fn fixed() -> [Block; 3] {
        [
            block(1, 1, vec![1, 2, 3]),
            block(2, 1, vec![4, 5]),
            block(3, 1, vec![6]),
        ]
    }

    fn bytes(controlled: Option<Vec<u32>>, extra: &[Block]) -> Vec<u8> {
        let [a, b, c] = fixed();
        canonical(
            SimTime(5),
            StopCondition::Manual,
            controlled,
            [&a, &b, &c],
            extra,
        )
        .unwrap()
    }

    /// The known answer vector of the root namespace (DES-SCEN 6.1),
    /// checked on both CI targets.
    #[test]
    fn run_id_known_answer() {
        assert_eq!(
            ROOT_NAMESPACE.hyphenated().to_string(),
            "03c01891-d7b3-41aa-bc1d-f74289b539c3"
        );
        let hash: [u8; 32] = core::array::from_fn(|i| u8::try_from(i).unwrap());
        assert_eq!(
            run_id(&hash, 7).hyphenated().to_string(),
            "628c1552-0efe-5ec6-87f0-b4db27de42bd"
        );
        assert_ne!(run_id(&hash, 7), run_id(&hash, 8));
    }

    /// The two collisions of the encoding without the block count and with
    /// the group last: a group read as one more block, now distinct.
    #[test]
    fn a_lockstep_group_is_never_a_block() {
        let one = bytes(Some(vec![0]), &[]);
        let as_block = bytes(None, &[block(257, 0, Vec::new())]);
        assert_ne!(one, as_block);
        assert_ne!(hash_canonical(&one), hash_canonical(&as_block));
        let many = bytes(Some((4..=260).collect()), &[]);
        let as_block = bytes(None, &[block(257, 1, vec![0; 1024])]);
        assert_ne!(many, as_block);
        assert_ne!(hash_canonical(&many), hash_canonical(&as_block));
    }

    /// The library scenario block enters in its schema id's place; the
    /// occurrence block among the extra blocks never does; two blocks with
    /// one schema id are refused.
    #[test]
    fn the_extra_blocks() {
        let plain = bytes(None, &[]);
        let lib = block(SCHEMA_SCENARIO, 1, b"jump-crash".to_vec());
        let occ = |b: &[u8]| block(SCHEMA_OCCURRENCE, 1, b.to_vec());
        let with_lib = bytes(None, std::slice::from_ref(&lib));
        assert_ne!(with_lib, plain);
        assert_eq!(bytes(None, &[lib.clone(), occ(b"a")]), with_lib);
        assert_eq!(bytes(None, &[occ(b"b"), lib]), with_lib);
        let [a, b, c] = fixed();
        let dup = [block(2, 1, Vec::new())];
        assert!(canonical(SimTime(5), StopCondition::Manual, None, [&a, &b, &c], &dup).is_err());
    }

    /// A fixed block with a reserved schema id is refused, not filtered.
    #[test]
    fn a_fixed_block_with_a_reserved_id_is_refused() {
        let [a, b, _] = fixed();
        for schema in [SCHEMA_SCENARIO, SCHEMA_OCCURRENCE] {
            let c = block(schema, 1, Vec::new());
            assert!(canonical(SimTime(5), StopCondition::Manual, None, [&a, &b, &c], &[]).is_err());
        }
    }
}
