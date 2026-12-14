//! The scenario hash and `RunId` (CORE 7.1; `docs/design/scenarios.md`
//! 6.1): what enters the hash, what does not, and the known answer vectors
//! checked on both CI targets.

#![allow(missing_docs)]

mod common;

use common::manifest;
use xynthex_tape::identity::{ROOT_NAMESPACE, run_id, run_id_of, scenario_bytes, scenario_hash};
use xynthex_tape::manifest::{Block, ClockMode, EvalRole, Lockstep, Manifest, StopCondition, Tier};
use xynthex_types::xenc::{Encode, SortedVec, from_bytes};
use xynthex_types::{Decimal, SimTime};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn block(schema: u16, bytes: &[u8]) -> Block {
    Block {
        schema,
        version: 1,
        bytes: bytes.to_vec(),
    }
}

/// The common manifest with three distinct blocks, schema ids 1, 2 and 3.
fn scenario() -> Manifest {
    let mut m = manifest();
    m.agents = block(2, &[4, 5]);
    m.fundamental = block(3, &[6]);
    m
}

fn group(ids: &[u32]) -> Lockstep {
    Lockstep {
        max_commands: 4,
        role: EvalRole::Training,
        training_ref: Some([1; 32]),
        agents: SortedVec::new(ids.iter().map(|id| (*id, [2; 32])).collect()).unwrap(),
    }
}

fn hash(m: &Manifest) -> [u8; 32] {
    scenario_hash(m).unwrap()
}

/// The known answer vectors: the root namespace, one `RunId` from a fixed
/// scenario hash and seed, and the scenario hash and `RunId` of a fixed
/// manifest. Never updated in place: every recorded `RunId` derives from
/// them.
#[test]
fn known_answer_vectors() {
    assert_eq!(
        ROOT_NAMESPACE.hyphenated().to_string(),
        "03c01891-d7b3-41aa-bc1d-f74289b539c3"
    );
    let fixed: [u8; 32] = core::array::from_fn(|i| u8::try_from(i).unwrap());
    assert_eq!(
        run_id(&fixed, 7).hyphenated().to_string(),
        "628c1552-0efe-5ec6-87f0-b4db27de42bd"
    );
    let m = scenario();
    assert_eq!(
        hex(&hash(&m)),
        "8691be18aae2228fcaef61a6cc96ac0c01f1ebb68bbeb5b7d109e68f9b9b10df"
    );
    assert_eq!(
        run_id_of(&m).unwrap(),
        "91ac68f0-b7b8-5ca2-ad69-6401860c8ffe"
    );
}

/// The canonical bytes are the start, the stop, the controlled ids, the
/// block count, then the blocks ascending by schema id; the hash is BLAKE3
/// of the domain, a 0 byte and those bytes.
#[test]
fn the_canonical_bytes_are_as_specified() {
    let mut m = scenario();
    // Blocks out of order in the manifest are sorted by schema id.
    std::mem::swap(&mut m.initial_config, &mut m.fundamental);
    let mut want = Vec::new();
    m.run.start.encode(&mut want).unwrap();
    m.run.stop.encode(&mut want).unwrap();
    want.push(0); // no lockstep group
    3u32.encode(&mut want).unwrap();
    for b in [block(1, &[1, 2, 3]), block(2, &[4, 5]), block(3, &[6])] {
        b.encode(&mut want).unwrap();
    }
    assert_eq!(scenario_bytes(&m).unwrap(), want);
    let mut h = blake3::Hasher::new();
    h.update(b"xynthex-scenario/1\0");
    h.update(&want);
    assert_eq!(hash(&m), *h.finalize().as_bytes());
    assert_eq!(hash(&m), hash(&scenario()));
}

/// The seed, the run id, the clock mode, the speed factor, the tier, the
/// external flag, the build and the results do not enter the hash.
#[test]
fn the_run_and_build_do_not_enter() {
    let base = hash(&scenario());
    let changes: [fn(&mut Manifest); 8] = [
        |m| m.run.seed = 43,
        |m| m.run.run_id = "other".to_owned(),
        |m| m.run.clock_mode = ClockMode::Paced,
        |m| m.run.speed_factor = Decimal::TWO,
        |m| m.run.tier = Tier::External,
        |m| m.run.external_participants = true,
        |m| m.build.git_commit = "other".to_owned(),
        |m| m.core_fingerprint = [0; 32],
    ];
    for change in changes {
        let mut m = scenario();
        change(&mut m);
        assert_eq!(hash(&m), base);
    }
}

/// The start, the stop and every block's id, version and body enter.
#[test]
fn the_start_stop_and_blocks_enter() {
    let base = hash(&scenario());
    let changes: [fn(&mut Manifest); 6] = [
        |m| m.run.start = SimTime(m.run.start.0 + 1),
        |m| m.run.stop = StopCondition::AtTime(SimTime(1)),
        |m| m.agents.bytes.push(0),
        |m| m.fundamental.version = 2,
        |m| m.initial_config.schema = 9,
        |m| m.initial_config.bytes.clear(),
    ];
    for change in changes {
        let mut m = scenario();
        change(&mut m);
        assert_ne!(hash(&m), base);
    }
}

/// The controlled ids enter; `max_commands`, `role`, `training_ref` and
/// `policy_hash` do not, so the baseline, control and trained runs of one
/// seed share the `RunId`. No group differs from a group with no
/// controlled agent.
#[test]
fn the_lockstep_group_enters_by_its_controlled_ids_only() {
    let plain = hash(&scenario());
    let mut m = scenario();
    m.lockstep = Some(group(&[3, 5]));
    let controlled = hash(&m);
    assert_ne!(controlled, plain);
    let rid = run_id_of(&m).unwrap();
    for role in [
        EvalRole::Baseline,
        EvalRole::Control,
        EvalRole::Trained,
        EvalRole::None,
    ] {
        let mut other = m.clone();
        let g = other.lockstep.as_mut().unwrap();
        g.role = role;
        g.max_commands = 9;
        g.training_ref = None;
        g.agents = SortedVec::new(vec![(3, [7; 32]), (5, [8; 32])]).unwrap();
        assert_eq!(hash(&other), controlled);
        assert_eq!(run_id_of(&other).unwrap(), rid);
    }
    let mut fewer = scenario();
    fewer.lockstep = Some(group(&[3]));
    assert_ne!(hash(&fewer), controlled);
    // A fixed block with a reserved schema id is refused.
    let mut reserved = scenario();
    reserved.fundamental.schema = 8;
    assert!(scenario_hash(&reserved).is_err());
    let mut empty = scenario();
    empty.lockstep = Some(group(&[]));
    assert_ne!(hash(&empty), plain);
    assert_ne!(hash(&empty), controlled);
}

/// `RunId` is a function of the scenario hash and the seed only.
#[test]
fn run_id_is_the_scenario_and_the_seed() {
    let a = scenario();
    let mut b = scenario();
    b.run.clock_mode = ClockMode::Lockstep;
    assert_eq!(run_id_of(&a).unwrap(), run_id_of(&b).unwrap());
    b.run.seed += 1;
    assert_ne!(run_id_of(&a).unwrap(), run_id_of(&b).unwrap());
    let h = hash(&a);
    assert_eq!(
        run_id_of(&a).unwrap(),
        run_id(&h, a.run.seed).hyphenated().to_string()
    );
}

/// The canonical bytes parse back into their parts; `from_bytes` refuses a
/// trailing byte, so nothing follows them:
/// every part is self delimiting.
#[test]
fn the_canonical_bytes_parse_back() {
    let mut m = scenario();
    m.lockstep = Some(group(&[3, 5]));
    for m in [scenario(), m] {
        let bytes = scenario_bytes(&m).unwrap();
        let (start, stop, controlled, blocks) =
            from_bytes::<(SimTime, StopCondition, Option<SortedVec<u32>>, Vec<Block>)>(&bytes)
                .unwrap();
        assert_eq!((start, stop), (m.run.start, m.run.stop));
        let want = m
            .lockstep
            .as_ref()
            .map(|g| SortedVec::new(g.controlled().collect()).unwrap());
        assert_eq!(controlled, want);
        assert_eq!(blocks, vec![m.initial_config, m.agents, m.fundamental]);
    }
}

/// XM5-10: the hash reads the library blocks from the manifest's trailing
/// extension; the scenario block changes it, the occurrence block does not.
/// The extension round trips alone and after a lockstep group, and a
/// manifest without it keeps its bytes.
#[test]
fn the_library_extension_of_a_manifest() {
    use xynthex_tape::identity::{SCHEMA_OCCURRENCE, SCHEMA_SCENARIO};
    use xynthex_tape::manifest::Library;
    use xynthex_types::xenc::to_bytes;
    let lib = |name: &[u8], occ: &[u8]| Library {
        scenario: block(SCHEMA_SCENARIO, name),
        occurrence: block(SCHEMA_OCCURRENCE, occ),
    };
    let mut m = scenario();
    let plain = scenario_hash(&m).unwrap();
    let bytes = to_bytes(&m).unwrap();
    m.library = Some(lib(b"jump-crash", b"a"));
    let crash = scenario_hash(&m).unwrap();
    assert_ne!(crash, plain);
    let with = to_bytes(&m).unwrap();
    assert!(with.starts_with(&bytes));
    // The empty lockstep extension, then the two blocks.
    assert_eq!(with[bytes.len()..bytes.len() + 2], [0, 0]);
    assert_eq!(from_bytes::<Manifest>(&with).unwrap(), m);
    m.library = Some(lib(b"jump-crash", b"another threshold"));
    assert_eq!(scenario_hash(&m).unwrap(), crash);
    m.library = Some(lib(b"vol-spike", b"a"));
    assert_ne!(scenario_hash(&m).unwrap(), crash);
    // With a lockstep group too.
    m.lockstep = Some(Lockstep {
        max_commands: 4,
        role: EvalRole::Baseline,
        training_ref: None,
        agents: SortedVec::new(vec![(3, [0; 32])]).unwrap(),
    });
    let both = to_bytes(&m).unwrap();
    assert_eq!(from_bytes::<Manifest>(&both).unwrap(), m);
    // Wrong schema ids are refused both ways.
    m.library = Some(Library {
        scenario: block(SCHEMA_OCCURRENCE, b""),
        occurrence: block(SCHEMA_SCENARIO, b""),
    });
    assert!(to_bytes(&m).is_err());
    m.lockstep = None;
    m.library = None;
    let mut bad = to_bytes(&m).unwrap();
    bad.extend([0, 0]);
    assert!(
        from_bytes::<Manifest>(&bad).is_err(),
        "an empty extension alone"
    );
    bad.extend(
        to_bytes(&Library {
            scenario: block(SCHEMA_OCCURRENCE, b""),
            occurrence: block(SCHEMA_SCENARIO, b""),
        })
        .unwrap(),
    );
    assert!(from_bytes::<Manifest>(&bad).is_err());
}
