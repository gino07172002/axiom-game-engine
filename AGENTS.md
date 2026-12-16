# Axiom contributor and agent guide

This is a Rust workspace. Do not add Bevy. Preserve the separation between transactional authoring (`axiom-core`) and fixed-step simulation (`axiom-runtime`). FPS schemas, legacy migration, and content adapters belong in `axiom-fps`. Native gameplay lives in plugin crates, not in `axiom-runtime` (see "Engine and gameplay boundary" below).

## Engine and gameplay boundary

The engine provides mechanisms, not game rules. Core and generic runtime must not depend on gameplay, demo, or editor crates. Genre systems belong to explicitly selected plugins, and demo rules belong to examples or game content. Do not add genre-specific state, callbacks, event dispatch, or special cases to the generic `RuntimeSystem`/`RuntimeState`. Add only the smallest reusable SDK capability when a plugin cannot implement its behavior through public APIs, and only with two unrelated use cases. Preserve authoring/runtime boundaries, headless/editor parity, stable IDs, transaction semantics, hot reload, deterministic same-build scenario replay, and explicit checkpoint compatibility. Do not write the user's DB directly. Maintain the optional all-official composition host (`axiom_official::official_registry`, alias `installed_registry`) while migrating existing games. Run the dependency-boundary check (`node scripts/dep-closure.cjs`) and the external plugin fixture along with the existing tests. Do not remove egui until the separate Axiom UI project passes its parity gates. Do not claim performance or token savings without measured evidence.

The migration plan, ADRs and acceptance table live in `docs/plans/engine-separation/` (`M0-BASELINE.md`, `CONFORMANCE.csv`). Official gameplay lives in plugin crates under `crates/plugins/` (`fps`, `rts`, `action`, `combat`, `rhythm`, `showcase`), composed by `axiom-official`; developer tools live in `axiom-devtools`. `axiom-runtime` depends on no genre crate (`node scripts/dep-closure.cjs <metadata.json> axiom-runtime --forbid ...`). New gameplay goes into a plugin crate that depends on `axiom-runtime` and is composed by the host that needs it. Plugins share state through runtime extensions (`axiom_runtime::extension`, `RuntimeRegistry::extension`) and the generic tick hooks (`world_ready`, `begin_tick`, `resolve_tick`, `commit_tick`), and reach another plugin's shared types through its pure crate (for example `axiom_combat::session`), never through that plugin's crate. Plugin sources must not use `crate::` paths into the runtime and must stay compilable inside the runtime's `#[cfg(test)] test_support` composition.

## Windows environment

Run `. .\scripts\env.ps1` before Cargo. It selects this workspace's toolchain/cache/temp directories on D: and the portable GNU linker in `.tools/mingw64/bin`. Run `scripts/setup.ps1` to bootstrap a fresh checkout. Do not move build caches to C:; space is limited.

## Change the game without changing Rust

1. `target/debug/axiom.exe schema`
2. `target/debug/axiom.exe query` to get current revision.
3. Submit one `apply` JSON request with `expected_rev` and a bounded list of typed edits.
4. `verify`; `observe` through `--connect 127.0.0.1:4242` to confirm live revision.
5. Use `undo REV --expected-rev R` (R = the revision you last checked) to append a restoration revision if needed; it is a write and is refused if anything was committed after R.

Examples live in `examples/`. World IR v2 content packages live in `content/`; `assets/worlds/` retains the v1 migration fixture. `import` validates a full world; the runtime never reparses asset files each frame. Use `preview` to validate an edit batch without committing it. Do not directly modify SQLite with unrelated tools.

Shared behavior, narrative, and UI authoring types live in `axiom-core/src/gameplay.rs`; execution, bindings, and checkpoints live in the runtime's corresponding modules. UI, scenarios, and loopback commands share typed gameplay commands. Checkpoints are separate from authoring revisions and require explicit native-system support; never silently drop unsupported simulation state.

## Engine changes

Run `cargo fmt --all`, `cargo test --workspace`, and `cargo clippy --workspace --all-targets -- -D warnings`. For renderer changes, run the GPU smoke examples from `docs/user-guide.zh-TW.md` and inspect the generated screenshots. `scripts/m0-smoke-test.ps1` covers FPS, empty worlds, multiple cameras, content switching, and transactional edits with the same executable. Do not claim GPU timing or token efficiency improvements without measurement. Keep request errors recoverable and protocol output compact.

Every feature that edits content must be reachable headless with the same result (the parity contract, `docs/editor-parity.zh-TW.md`): a pure ops function in `axiom-core/src/ops.rs`, an ACL verb that compiles to it, the editor command that calls the same ops function, and a parity test (`crates/axiom-runtime/src/editor/parity.rs`, plus `crates/axiom-core/tests/ops.rs`) that compares the resulting worlds. Add the row to the parity table. A GUI-only edit path is not done.

`scripts/m1-smoke-test.ps1` includes M0 plus ADV endings, localization, image bindings, checkpoints, live commands, and data-only edits. Use isolated QA databases; preserve the user's default world and saves.

RTS schemas, planar navigation, economy, pure simulation, and content recipes belong in `axiom-rts`; native integration is the optional plugin `axiom-plugin-rts` (`crates/plugins/rts`). Use registered capability actions and generic pointer rays rather than genre branches in the app. RTS HUD uses shared `ui.document` bindings. Runtime-produced entities are separate from authoring revisions; preserve typed columns and generation handles.

Shared RTS/Action planar collision and damage primitives belong in `axiom-combat`; native orchestration is the optional plugin `axiom-plugin-combat` (`crates/plugins/combat`). Opt in with `combat.session` and `combat.resolve`. Controllers snapshot bodies in `begin_tick`, submit hits through the shared state `axiom_combat::session::Combat` in the extension slot `combat`, and apply receipts in `commit_tick`; never add combat-specific methods to the generic `RuntimeSystem`; damage commits once before cross-package event delivery. Preserve owner and generation checks, friendly-fire exclusion, dodge windows, resource conservation, and single death transitions. `scripts/combat-smoke-test.ps1` validates actual hero/squad focus fire, the joint ADV ending, hot reload and AI protocol retries using isolated databases.

Effects Atlas lives in `content/effects-tour`; its inventory pins the official Flax scene revision and records implementation differences. Procedural geometry, seeded VFX, bone sockets and depth/color post effects use generic runtime systems. GUI parameter edits must use the same transactional protocol as AI edits. GPU particle observations are CPU reference values; validate actual compute output with `cargo run -p axiom-runtime --example verify_vfx_gpu`. `scripts/effects-smoke-test.ps1` captures all 36 stations and checks live edits, retries and vertex-pipeline recovery. Never label CPU subdivision, thin-surface transmission, or forward material diagnostics as GPU tessellation, full SSS, or deferred G-buffer sampling.

For AI authoring prefer `discover`, stable-ID `select`/`set_field`, projected `observe_delta`, and `execute` retries. Authoring receipts are durable; runtime receipts require the observed host session. Never equate serialized bytes with tokens.

`scripts/m15-smoke-test.ps1` includes M1 plus local edits, diagnostics, deltas, retries, and benchmark checks. `scripts/m2-smoke-test.ps1` includes all previous milestones plus RTS native rendering/functions and release stress. Build release first with `cargo build --release -p axiom -j1`; `scripts/m2-stress-test.ps1` measures fresh headless processes for 64/128/256 units. Keep CPU measurements distinct from GPU screenshot validation. Unsupported private-system checkpoints must fail explicitly.

## Responsiveness and performance rules

Never block the editor or game main thread with long work (budget 16 ms per operation). Long work runs as a background job that is bounded, cancellable, reports countable progress, has a watchdog timeout, logs its duration and is joined with a timeout on shutdown. Never trigger heavy work implicitly (bakes, imports, thumbnails, navigation): use explicit commands. Rebuild incrementally and cache derived data by content hash outside revisions; never invalidate everything and rebuild synchronously. Bound and measure shader/pipeline variants. Surface running jobs and slow operations in the status bar and `observe`. Design for minimal memory and CPU: no per-frame allocations or large clones in hot paths, typed runtime storage instead of JSON, explicit budgets. See `docs/lessons-editor-stalls.zh-TW.md`. Do not claim performance or memory improvements without a recorded A/B measurement (label debug vs release).
