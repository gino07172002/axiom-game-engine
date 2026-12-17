//! `--seed-pack DIR`: the world a NEW database starts from. Unlike `--pack` it never changes an
//! existing database, so launchers can pass it unconditionally (no check-then-act on the file).
use serde_json::Value;
use std::{path::PathBuf, process::Command};

fn root() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

fn axiom(args: &[&str]) -> (bool, Value, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_axiom"))
        .current_dir(root())
        .args(args)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    let json = serde_json::from_str(stdout.trim()).unwrap_or(Value::Null);
    (
        out.status.success(),
        json,
        String::from_utf8_lossy(&out.stderr).to_string(),
    )
}

#[test]
fn seed_pack_initializes_only_a_new_database() {
    let dir = std::env::temp_dir().join(format!("axiom-seed-pack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let db = |name: &str| dir.join(name).to_string_lossy().to_string();

    // A new database starts from the seed pack.
    let fresh = db("fresh.sqlite");
    let (ok, world, err) = axiom(&["--db", &fresh, "--seed-pack", "content/fps", "query"]);
    assert!(ok, "{err}");
    assert_eq!(
        (world["id"].as_str(), world["rev"].as_i64()),
        (Some("proving-ground"), Some(1))
    );

    // An existing database (here: the neutral empty world) is left exactly as it is.
    let existing = db("existing.sqlite");
    let (ok, before, err) = axiom(&["--db", &existing, "query"]);
    assert!(ok, "{err}");
    assert_eq!(before["id"], "empty");
    let (ok, after, err) = axiom(&["--db", &existing, "--seed-pack", "content/fps", "query"]);
    assert!(ok, "{err}");
    assert_eq!(after, before);
    // ...and opens even when the seed pack is missing (it is only read for a new database).
    let (ok, missing, err) = axiom(&[
        "--db",
        &existing,
        "--seed-pack",
        "content/does-not-exist",
        "query",
    ]);
    assert!(ok, "{err}");
    assert_eq!(missing, before);

    // --pack and --seed-pack contradict each other.
    let (ok, _, err) = axiom(&[
        "--db",
        &fresh,
        "--pack",
        "content/fps",
        "--seed-pack",
        "content/fps",
        "query",
    ]);
    assert!(!ok && err.contains("seed-pack"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}
