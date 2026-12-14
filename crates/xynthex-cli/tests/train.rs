//! `xynthex train block` (XM6-11; DES-MARL 7.4): the six declared specs of
//! the XM6-11 runs build valid blocks before any episode; a spec a field
//! of which the validation refuses fails, naming it.

use std::path::{Path, PathBuf};
use std::process::Command;
use xynthex_registry::training2::TrainingBlock2;
use xynthex_rl::options_env::OPTIONS_F32_UNIT;
use xynthex_types::Decimal;
use xynthex_types::xenc::from_bytes;

fn specs() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../xynthex-rl-py/specs")
}

fn with_packages(path: &Path) -> serde_json::Value {
    let mut v: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path).expect("spec")).expect("json");
    let pkgs: Vec<serde_json::Value> = [
        "gymnasium",
        "pettingzoo",
        "stable-baselines3",
        "torch",
        "xynthex-rl-py",
    ]
    .iter()
    .map(|n| serde_json::json!({"name": n, "version": "1.0", "sha256": "ab".repeat(32)}))
    .collect();
    v["packages"] = serde_json::Value::Array(pkgs);
    v
}

fn block(dir: &Path, spec: &serde_json::Value) -> std::process::Output {
    std::fs::create_dir_all(dir).expect("dir");
    let p = dir.join("spec.json");
    std::fs::write(&p, serde_json::to_vec(spec).expect("encode")).expect("write");
    Command::new(env!("CARGO_BIN_EXE_xynthex"))
        .args(["train", "block"])
        .arg(&p)
        .arg(dir)
        .output()
        .expect("runs")
}

#[test]
fn the_declared_specs_build_valid_blocks() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("train-specs");
    let mut names: Vec<_> = std::fs::read_dir(specs())
        .expect("specs")
        .map(|e| e.expect("entry").path())
        .collect();
    names.sort();
    assert_eq!(names.len(), 6, "five benchmark rows and the feedback run");
    for path in names {
        let stem = path
            .file_stem()
            .expect("stem")
            .to_string_lossy()
            .into_owned();
        let out = block(&root.join(&stem), &with_packages(&path));
        assert!(
            out.status.success(),
            "{stem}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.starts_with("training_ref "), "{stem}: {text}");
        let bytes = std::fs::read(root.join(&stem).join("block.xm")).expect("block.xm");
        let b: TrainingBlock2 = from_bytes(&bytes).expect("decodes");
        assert_eq!(
            b.profile.f32_unit, OPTIONS_F32_UNIT,
            "{stem}: the options reward's unit"
        );
        assert_eq!(b.profile.penalty, Decimal::ZERO, "{stem}: penalty");
        assert_eq!(b.score, "account.trading_net", "{stem}: score");
        assert_eq!(
            b.instances * b.episodes_per_instance,
            1024,
            "{stem}: budget"
        );
        assert_eq!(b.agents.len(), 2, "{stem}: A");
        assert_eq!((b.n_act, b.n_fill), (0, 0), "{stem}: no evidence floor");
        assert_eq!(
            b.bench.is_none(),
            stem.starts_with("feedback"),
            "{stem}: bench"
        );
        assert!(
            text.lines().nth(1).is_some_and(|l| l.starts_with("build ")),
            "{stem}: {text}"
        );
    }
}

#[test]
fn a_refused_field_fails_before_any_episode() {
    let root = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("train-refused");
    let base = with_packages(&specs().join("jump-crash.json"));
    let mut cases: Vec<(&str, serde_json::Value)> = Vec::new();
    let mut v = base.clone();
    v["ppo"]["batch_size"] = serde_json::json!(100);
    cases.push(("batch_size", v));
    let mut v = base.clone();
    v["max_steps"] = serde_json::json!(17);
    cases.push(("max_steps", v));
    let mut v = base.clone();
    v["ppo"]["learning_rate"] = serde_json::json!(0.0003);
    cases.push(("learning_rate", v));
    let mut v = base.clone();
    v["packages"].as_array_mut().expect("list").pop();
    cases.push(("package", v));
    let mut v = base.clone();
    v["feedback"] = serde_json::json!({"lambda": "0", "cap": "0.01"});
    cases.push(("feedback", v));
    let mut v = base;
    v["scenario"] = serde_json::json!("no-such-row");
    cases.push(("scenario", v));
    for (k, (what, spec)) in cases.iter().enumerate() {
        let out = block(&root.join(k.to_string()), spec);
        assert!(!out.status.success(), "{what}: accepted");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.starts_with("train block:"), "{what}: {err}");
    }
}
