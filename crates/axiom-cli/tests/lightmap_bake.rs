//! `lightmap-bake`: a package in, a package with lightmaps out.
use serde_json::{json, Value};
use std::process::Command;

#[test]
fn a_model_and_a_floor_get_a_new_map_beside_the_old_ones() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let dir = std::env::temp_dir().join(format!("axiom-lightmap-bake-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (job, out) = (dir.join("bake.json"), dir.join("out"));
    let text = json!({"targets": ["floor/control", "panel/left"], "texels_per_meter": 4,
        "samples": 16, "layers": [{"map": "fresh", "environment": true}]});
    std::fs::write(&job, text.to_string()).unwrap();
    let axiom = |args: &[&str]| {
        let run = Command::new(env!("CARGO_BIN_EXE_axiom"))
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&run.stderr).to_string();
        let shown: Value = serde_json::from_slice(&run.stdout).unwrap_or_default();
        (run.status.success(), shown, error)
    };
    let (job, to) = (job.to_string_lossy(), out.to_string_lossy());
    let bake = [
        "--pack",
        "content/lightmap-lab",
        "lightmap-bake",
        "--job",
        &job,
        "--out",
        &to,
    ];
    let (done, report, error) = axiom(&bake);
    assert!(done, "{error}");
    assert!(error.contains("(100 %)"), "{error}");
    assert_eq!(report["targets"].as_array().unwrap().len(), 2);
    assert!(out.join("lightmaps/fresh.hdr").is_file());
    assert!(out.join("lightmaps/room.hdr").is_file());

    // The new package opens, and nothing is written over.
    let db = dir.join("new.sqlite");
    let (opens, _, error) = axiom(&["--db", &db.to_string_lossy(), "--pack", &to, "verify"]);
    assert!(opens, "{error}");
    let (again, _, error) = axiom(&bake);
    assert!(!again && error.contains("exists already"), "{error}");
    let _ = std::fs::remove_dir_all(&dir);
}
