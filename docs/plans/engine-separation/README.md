# Axiom Engine separation — Agent handoff

1. Read `SPECIFICATION.md` completely, then `CONFORMANCE.csv`.
2. Copy this directory into the target repository, e.g. `docs/plans/engine-separation/`.
3. Run M0 against the actual checkout before changing code. Record commit SHA, current architecture and baseline results. The research reviewed public `main` on 2026-12-16; it did not run repository tests or modify source.
4. Use `AGENT_TASK.md` as the execution prompt. Complete M1–M7 incrementally. Update the acceptance table with reproducible evidence. All entries start NOT_RUN.
5. If also developing Axiom UI, consult the separate Axiom UI 1.0-pre specification and coordinate public UI extension contracts. Neither project requires the other to be complete before starting.

Files: `SPECIFICATION.md` is normative at the architecture/acceptance level; illustrative API names may change after M0. `CONFORMANCE.csv` is the tracking table. `make_conformance.py` regenerates the original NOT_RUN template only: **do not run over a populated tracker**. `AGENT_TASK.md` is the copyable instruction.
