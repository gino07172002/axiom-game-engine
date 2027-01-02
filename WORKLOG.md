# WORKLOG

## 2027-01-02 — Claude (Opus 5.6) — A test guards the coverage of cut-outs (E-50; branch `lightmap-bake`)

**NOT REVIEWED BY CODEX**, self-reviewed only. A test, no change of behaviour.

**Done:** `a_cut_out_covers_as_much_from_afar` draws a cut-out of which a fifth is there, at 1.5 to 47.3 texels per pixel, and asks for 18 to 22 % each time. Three mutants of `mesh_base` (averaged alpha, a coarser level, always there) are caught.

**Checked:** clippy, the 22 tests of `mesh_render`; not the full gate. **Not covered:** custom surface shaders (`mesh_surface.wgsl` has its own alpha) and BC7-compressed textures.

**Decided:** a nested `for` over a field of the outer item (`for x in @row.list`) is a limit of Axiom UI that nobody asked for; not built.

**Next:** nothing open in the gap lists but what was measured and put off (E-04, E-15). Waiting: Codex reviews of the batches since 2026-12-27, and typing with an input method in the editor.

## 2027-01-02 — Claude (Opus 5.6) — Static models keep one copy of their vertices (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Commit: `f6fc70b`.

**Done:** `bake_static_asset` drops `asset.vertices` once the baked vertices exist. A frame of a `render.static_mesh` therefore has an asset without vertices; read `MeshFrame.vertices`. The renderer still refuses a frame whose vertex count differs from its model for everything else.

**Measured** (release, MX150, the campus, old and new alternating twice): peak working set 1,360/1,356 -> 1,239/1,241 MB. Private bytes at the end 967/966 -> 820/946 MB: the two new runs differ by 126 MB, so how much is saved at the end is not settled. Details: `docs/perf-baseline.zh-TW.md`.

**Checked:** full gate (debug) 2168 passed / 0 failed / 14 ignored, fmt, clippy, doc, external plugin fixture, B1-B3; 4 of 4 mutants caught; m2, combat, effects and editor smoke scripts pass.

**Correction to the two entries below:** light maps take 64 MB of main memory (two atlases of 32 MB, traced), not about 190 MB, and nothing is held twice. Packing them would save 32 MB and touch the image cache; decided not to do it.

**Next:** small leftovers (nested `for` over a field of the outer item, automatic test for cut-out coverage), then clean up build files. E-15 (streaming) and E-04 (occlusion) were measured and put off.

## 2027-01-02 — Claude (Opus 5.6) — Texture pixels leave main memory once compressed (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Commit: `a692034`.

**Done:** `Texture.rgba` is now `Texture.pixels` (`axiom_animation::Pixels`). It keeps the picture file when that is at most half as large, `release()` lets go of the decoded pixels, `read()` decodes them again (shared while somebody has them). `MeshTextures` releases them when all uses of an image are compressed. Such textures rest on the GPU when no mesh has them, up to 128 MB. `observe`: `mesh_textures.from_file`. The probe signature takes the content hash of a texture and not 64 samples of it.

**Measured** (release, MX150, the campus, old and new alternating twice): private bytes at the end 1,355/1,596 -> 1,078/952 MB; peak working set 1,469/1,428 -> 1,367/1,359 MB. 545 pictures: 483 MB decoded, 47 MB as PNG. Pictures differ as much between two runs of one version (a few dozen bytes by 1). Details: `docs/perf-baseline.zh-TW.md`.

**Checked:** full gate (debug) 2167 passed / 0 failed / 14 ignored, fmt, clippy, doc, external plugin fixture, B1-B3; 9 of 9 mutants caught (one only after a test was added); m2, combat, effects and editor smoke scripts pass; 37 of 38 effects pictures are the same (`live-repaired.png` differs between runs).

**Limits:** everything is still decoded while loading, so the peak hardly changes. A texture over the 128 MB that comes back is decoded on the main thread in that frame (not measured). Textures that are not compressed keep their pixels.

**Next:** light maps in main memory (about 190 MB, estimated). Do not drop the decode after the upload: switching light states would wait for the file again. Keep it in the packed form that is uploaded (half the size).

## 2027-01-02 — Claude (Opus 5.6) — Memory of a large world, and turning back (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Commit: `58bc20e`.

**Done:** mesh textures of one frame go to the GPU in portions of 32 MB, waiting for each, so their copies do not pile up in main memory. Shared models out of view stay on the GPU, newest first, up to 256 MB (`observe`: `mesh_textures.spare_models`).

**Measured** (release, MX150, a large campus world, old and new alternating twice): peak working set 1,945/1,953 -> 1,442/1,383 MB; at the end 1,633/1,635 -> 1,411/1,366 MB; preparing models in the frame that turns back 9.6-11.2 -> 4.0-4.9 ms. **Slower:** preparing the first frame 663/702 -> 866/814 ms. GPU textures 151-153 -> 154 MB; 12 pictures identical. Details: `docs/perf-baseline.zh-TW.md`.

**Checked:** full gate (debug) 2162 passed / 0 failed / 14 ignored, fmt, clippy, doc, external plugin fixture, B1-B3; m2, combat, effects and editor smoke scripts pass. 10 of 10 mutants caught, before the driver workaround below was added; the workaround itself was not mutated, 12 stress runs pass with it.

**Trap:** with two or more devices in the process (MX150, Vulkan) the first texture created after waiting for a submission can stay blank (66 of about 1,800). `gpu_idle::take_dead_texture` creates a 1x1 texture first: 0 of about 600. Use it after every new wait. Likely the same as G-131.

**Limits:** the first frame after loading still stalls for about 0.85 s. Spare models are all dropped when the draw buffer grows.

**E-15 (streaming): measured, put off.** The campus needs only about 154 MB of GPU textures, and nearly every model is needed from every view.

**Next:** the engine itself still keeps about 790 MB for that world: 460 MB decoded texture pixels, about 190 MB for light maps (estimated), 152 MB vertices. Start with the pixels.

## 2027-01-02 — Claude (Opus 5.6) — `render.static_mesh.lods`: simpler models by distance (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Commit: `00b9f94`.

**Done:** up to four `{distance, mesh?, lightmap_scale_offsets?}`, nearest first; the last one may have no mesh (nothing is drawn from there on). Distance: nearest camera to the box of all the models, as through 60 degrees; back at 0.9 of it. `MeshFrame::drawn_by` says which pictures have a mesh: with a simpler model shown the frame has it for the cameras and the full one for the probes that need it, so no probe captures again. Documented in `docs/lighting.zh-TW.md`.

**Checked:** full gate (debug) 2160 passed / 0 failed / 14 ignored, fmt, clippy, doc, external plugin fixture, B1-B3; 21 of 21 mutants caught; m2 (with the earlier milestones), combat, effects and editor smoke scripts pass; 37 of 38 effects pictures are the same as before (`live-repaired.png` differs between runs). Release pictures: the switched world equals one with the simpler models placed by hand, pixel for pixel; a mirror ball next to a switched model still shows the full one.

**Self-review found:** the first reload after only a simpler model's file changed said "unchanged" and did not take it. Fixed, tested.

**Limits:** the switch is not faded; all models are loaded at the start; a model that no picture needs leaves the GPU and is uploaded again when it comes back. How much drawing it saves in a large scene is not measured.

**Next:** E-15 (streaming): measure loading time and memory of a large world first, and keep models on the GPU for a while.

## 2027-01-02 — Claude (Opus 5.6) — Editor: tooltips of panels over the whole window; Axiom UI da98797 (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only (the Axiom UI commit too). Commit: `c630e2c`.

**Done:** Axiom UI pinned to `da98797` (splitters, drops and menus in floating docks; faster lists of lines). A panel no longer draws its tooltip: `Panels::tip` gives it in window points and the bars, which cover the window, draw it (`Bars::show_tip`), not while a menu is open or they have one of their own. GAPS.md: G-84, G-100, G-140, G-141 updated.

**Checked:** full gate (debug) 2156 passed / 0 failed / 14 ignored, fmt, clippy, doc, external plugin fixture, B1-B3; 7 of 7 mutants caught; m2 (with the earlier milestones), combat, effects and editor smoke scripts pass, the first three with waits of 500 to 900 s. In the real editor window two tooltips were looked at; one reaches over the next panel. The pointer was simulated with window messages, in a throwaway build that ignores "pointer left the window" and prints the tooltip.

**Measured:** `measure_lines_that_move`, release, three runs, medians: 1000 lines 0.75-0.94 ms, 5000 lines 3.12-3.23 ms. The goal of 3 ms for 5000 is NOT met (3.67-4.69 ms before, measured on another day).

**Traps:** the shell counts a frame when it ends, so after `ctx.run` a panel shown in it has `pass + 1 == now`. Mouse messages posted from PowerShell are scaled by the display's DPI.

**Next:** G-131 (the engine's own readbacks); G-141 if 5000 moving lines ever matter.

## 2027-01-02 — Claude (Opus 5.6) — Editor: exact colours, bars beside overridden JSON lines; Axiom UI 97f2002 (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only (the Axiom UI commit too). Commit: `ea44583`.

**Done:** Axiom UI pinned to `97f2002`. The colour picker of the Inspector works on the numbers themselves: a pick changes only the components that moved, the others keep their digits. In JSON mode of the Inspector, lines overridden on a prefab instance have a coloured bar beside them. GAPS.md: G-101, G-102, G-137, G-138, G-139, G-142 updated.

**Checked:** full gate (debug) 2154 passed / 0 failed / 14 ignored, fmt, clippy, doc, external plugin fixture, B1-B3; 11 of 11 mutants caught; pictures of the picker and the bars looked at; editor smoke script passes; 37 of 37 effects pictures identical to the batch before.

**Not clean:** `m2-smoke-test.ps1 -TimeoutSec 240`, `combat-smoke-test.ps1` and `effects-smoke-test.ps1` FAILED in the first run, each waiting for a fixed number of window frames. A debug executable of 2026-12-30 was as slow in the same minutes (120 frames, two runs each: rts-bench 27 and 30 s against 32 and 30 s; effects-tour 30 and 41 s against 38 and 38 s), so this change is not the cause. Run again with longer waits all three passed: m2 with `-SkipEarlier -TimeoutSec 900` (m0, m1, m15 had passed in the first run), combat and effects as copies waiting 500 s, effects without the station pictures, which the first run had taken.

**Next:** remaining Axiom UI gaps: G-140, G-141, G-84, G-131.

## 2027-01-02 — Claude (Opus 5.6) — E-31: echo of a room, walls and occlusion (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Commit: `faeb5ef`.

**Done:** component `audio.zone` (echo while the listener is inside, `walls` that muffle sound between inside and outside) and `occlusion` of a spatial `audio.source` (a collider or a closed door between it and the listener muffles it).

**Checked:** full gate (debug) 2153 passed / 0 failed / 14 ignored, fmt, clippy, doc, external plugin fixture, B1-B3; 24 of 24 mutants caught; smoke scripts m2 (with m0, m1, m15) and editor pass; 37 of 37 effects pictures identical to the batch before. Release executable on copies of `audio-lab`: the room is reported, the sound behind the wall is fully muffled, no underruns; longest mix with echo 0.46 ms in both runs, without it 0.31 and 1.02 ms (two voices, one machine, a maximum and not a mean).

**Not clean:** the scripts `combat-smoke-test.ps1` and `effects-smoke-test.ps1` FAILED as committed: both wait 60 s for a fixed number of window frames, and the window got about 4 frames a second. A debug executable of 2026-12-30 was as slow in the same minutes (effects 80 frames: 23 and 39 s against 25 and 26 s; combat 120 frames: 33 and 33 s against 29 and 33 s), so this change is not the cause. Copies of both scripts that wait 400 s passed, for effects without the station pictures, which the first run had already taken. Why the window is that slow at night was not found out.

**Not measured:** cost of the echo with many voices. Nobody listened to it.

**Next:** the named engine gaps are done apart from the deferred ones (E-05 level of detail, E-15 streaming); then the remaining Axiom UI gaps.

## 2027-01-02 — Claude (Opus 5.6) — E-30: full-rate stereo and streamed file clips (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Commit: `ed9b363`.

**Done:** `file.quality` of an audio clip: `compact` (default, as before), `full` (own rate and channels), `stream` (the same, decoded while it plays by its own thread, up to 30 minutes). The output mixes at 48 kHz instead of 22,050 Hz.

**Checked:** full gate (debug) 2140 passed / 0 failed / 14 ignored, fmt, clippy, doc, external plugin fixture, B1-B3; 18 of 18 mutants caught; smoke scripts m2 (with m0, m1, m15), combat and editor pass; 37 of 37 effects pictures identical to the batch before. The release executable streamed the song of `audio-lab` through the audio device: one stream opened, no underruns, no errors, longest mix 0.25 ms (one voice, 510 buffers).

**Not clean:** the script `effects-smoke-test.ps1` itself FAILED twice: its live step has 60 s for 900 frames, and the window got about 4 frames a second (80 frames took 20-28 s). An executable from before this change was just as slow at the same time (21-24 s against 20-21 s, debug), so the cause is the display of this machine at that hour. All checks of that step passed in a copy of the script that waits 400 s.

**Not measured:** CPU cost of the 48 kHz mix with many voices and of decoding a stream. Nobody listened to it.

**Next:** E-31 (echo of a room, walls and occlusion): written in the `tex` worktree, not built yet.

## 2027-01-01 — Claude (Opus 5.6) — E-10: flat mirrors (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Commit: `9e014e3`.

**Done:** `render.planar_reflection` shows the real mirrored scene on a flat mirror, shiny floor or water surface: the world is drawn once more from the camera mirrored at the pane, with an oblique near plane, and the pane samples that picture. One per frame (the nearest one the first camera sees).

**Checked:** full gate (debug) 2125 passed / 0 failed / 14 ignored, fmt, clippy, doc, external plugin fixture, B1-B3; 14 of 14 mutants caught; smoke scripts m2 (with m0, m1, m15), combat, effects, editor pass; 37 of 38 effects pictures identical to the batch before (`live-repaired.png` differs in a small area, as it did the batch before; cause not looked into); pictures of a mirror, a water surface and a mirror with HDR looked at.

**Measured** (MX150, release, a copy of `render-lab`, 1805x950, no post effects, `AXIOM_GPU_TIMING`, only runs whose clock stayed at 1480 MHz): GPU time of a frame 1.85-1.87 ms without (3 runs), 2.15 ms with a mirror (2 runs), 2.23 ms with a water surface (2 runs). The scene has nine entities: a large one costs about another drawing of its world, which was not measured. CPU time not measured.

**Pitfall:** wall time per frame is useless when the window does not get its turns from the display (170 ms per frame at an idle GPU); use `AXIOM_GPU_TIMING=1` and drop runs with `clock.steady` false.

**Next:** E-30 (stereo, streamed music; written in the `tex` worktree, not tested), E-31 (reverb, occlusion).

## 2027-01-01 — Claude (Opus 5.6) — E-29: environments of different modes fade (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Commit: `0336320`.

**Done:** `render.set_environment` with a `duration` also fades between a gradient and a procedural sky (both drawn, mixed in `axiom_sky`), between procedural skies, between ambients of different modes, and exposure and bloom. A call during a fade goes on to where the first went for the fields it leaves out. `RenderFrame.environment_fade` carries the two ends; `Globals` of the WGSL has `sky_from` at its end and a slot is 8704 bytes.

**Checked:** full gate (debug) 2119 passed / 0 failed / 14 ignored, fmt, clippy, doc, external plugin fixture, B1-B3; 20 of 20 mutants caught (4 only after tests were added); smoke scripts m2 (with m0, m1, m15), combat, effects, editor pass; pictures of `render-lab` before, in the middle of, after and into a second fade looked at.

**Caught by the tests:** a first version took the start of the fade after the override was set, so nothing faded.

**Limits** (`docs/lighting.zh-TW.md`): a sky from a picture, no sky on one side, `hdr` on one side only and antialiasing switch at once; a fade that interrupts a mix of two skies begins with the one that shows more, so the sky jumps. CPU and GPU time of a fade not measured.

**Next:** E-10 (planar reflection), E-30 (stereo, streamed music), E-31 (reverb, occlusion).

## 2027-01-01 — Claude (Opus 5.6) — E-19 and Axiom UI `13301c8` (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Commit: `45449cb`.

**Done:** a stored world that this build cannot read no longer keeps `--pack` and the release player from starting: `Store::open_replacing` appends the world of the pack as a new revision (`replace`) and keeps the old one. Axiom UI moved to `13301c8` (G-80, G-87, G-127, G-128 closed). `scripts/env.ps1` sets the console to UTF-8, so the smoke scripts read JSON by themselves.

**Checked:** full gate (debug) 2117 passed / 0 failed / 14 ignored, fmt, clippy, doc, external plugin fixture, B1-B3; the old release program refuses the same database that the new one opens; 4 of 5 mutants caught, the fifth behaves the same; smoke scripts m2 (with m0, m1, m15), combat, effects, editor pass, 3 of their screenshots looked at.

**Not reached:** G-141. 5000 moving lines take 3.67, 3.69 and 4.69 ms (release, median of each of 3 runs) after 5.75 ms before; the goal is below 3 ms. It stays open.

**Next:** E-29 (fades between skies and ambients of different modes), written in `tex`, then E-10, E-30, E-31.

## 2027-01-01 — Claude (Opus 5.6) — M10c+M10d: the editor without egui (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `bd5f010..70285b6`.

**Done:** the editor, the renderer and the window run on `ui_shell`; egui is out of every crate, tests included, and the dependency check forbids it. This ends the migration (M10 of `PLAN.md`). Breaking: `Renderer::render` and the public field `Renderer::egui` are gone. Differences and the assertions that lost their subject: `PLAN-M10.md`.

**Checked:** full gate (debug) 2114 passed / 0 failed / 14 ignored, fmt, clippy, doc, external plugin fixture, B1–B3 (and the dependency check does fail when told to forbid `winit`); 60 random screens of 250 frames give the 60 results egui gave; 52 of 52 mutants caught (4 only after tests were added); 84 pictures of the editor: 79 the same as before, 4 differ from run to run in the old program too, 1 explained in `PLAN-M10.md`; smoke scripts m2 (with m0, m1, m15), combat, effects, editor pass, screenshots looked at.

**Not checked:** an input method in the real editor (somebody has to type Chinese in it once).

**Trap:** the smoke scripts read the JSON of the CLI through the code page of the console. With 932 the first run of m2 and combat failed in `ConvertFrom-Json`; with `[Console]::OutputEncoding` set to UTF-8 both passed. The scripts do not set it themselves yet.

**Seen, old:** the status column of the action HUD starts 48 points from the top and lies over the second line of the host's bar when there is one (Beacon Alliance). It did since the first import.

**Next:** open gaps of Axiom UI (G-80, G-101, G-102 first), then the engine's (E-19 first).

## 2027-01-01 — Claude (Opus 5.6) — M10b: `ui_shell`, compared with egui (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `71356fe..90696e5`.

**Done:** `crates/axiom-runtime/src/ui_shell` has what the editor needs under its panels (input, layers, focus, clicks and drags, the panels' pictures). It is compiled in the unit tests only: the editor still runs on egui until M10c. `PLAN-M10.md` says what it leaves out. The bridge test that failed on CI for `71356fe` (its temporary file was still in use) tries again for up to 20 s.

**Checked:** full gate (debug) 2104 passed / 0 failed / 14 ignored, fmt, clippy, doc, B1–B3, external plugin fixture; 60 random screens of 250 frames do the same in egui and in the shell; 32 of 32 mutants caught (the first run missed one, a test was added). No smoke script: nothing that runs in a program changed.

**Seen:** the unit test program of the runtime ended once with 0xC0000374 (heap corruption) while the picture tests of the editor ran, and passed the three times it was run again and in the gate. A crash of this program was seen once before (0xC0000005). Cause unknown.

**Next:** M10c, the editor, the renderer and the window on `ui_shell`; M10d, egui out of the dependencies.

## 2027-01-01 — Claude (Opus 5.6) — M10a: the game's interface without egui (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `dc43d53..14c07fa`.

**Done:** the egui versions of the content HUD, the session controls and the host's bars are gone, and with them the second egui renderer. A part that cannot be drawn is left out and the reason reported; it is tried again in another world. `PLAN-M10.md` has the plan of M10 and, in its notes, which test takes over each removed one.

**Checked:** full gate (debug): 2094 passed, 2 failed, 14 ignored. Both failures were mistakes in ported tests (`settings`, `ui_panels`); after correcting them these two files were run again (13 of 13) with fmt and clippy, the rest was not run again because nothing else changed. Doc, B1–B3, external plugin fixture; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20270101-095643-113`); 10 of 10 mutants caught; pictures of the bars and of ADV in the real program looked at.

**Not checked:** that a command-line capture fails when a part of the interface is missing has no automatic test (it is inside `App::frame`). Nothing was tried by hand in a window. No timing was measured.

**Known:** content with a widget ID that starts with `axiom.session.` has no HUD now and says why.

**Next:** M10b, the small shell `ui_shell` that takes the place of egui's context, input and layers in the editor.

## 2027-01-01 — Claude (Opus 5.6) — The developer console, the dragged name and the snap window on Axiom UI (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `d916cac..c8dd86c`.

**Done:** `editor/play_console.rs` is a panel window, the same with and without the editor (`panel.rs`: trait `Host`; `window.rs`: `show_window` is generic over it). The name that follows the pointer is a sketch panel (`Editor::drag_ghost`), the snap increments are a window; `theme::dropdown` is gone. What behaves differently is in PLAN.md.

**Checked:** full gate (debug) 2103 passed / 0 failed / 14 ignored, fmt, clippy, doc, B1–B3, external plugin fixture; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20270101-072437-175`); 8 of 8 mutants caught; pictures of the console and the snap window looked at (the first picture showed a content ground darker than the frame; fixed, and a test now compares the two).

**Not checked:** typing in the console while playing in the Game tab has no automatic test (it runs inside `App::frame`), and nothing was tried by hand in a window. No timing was measured.

**Next:** write the plan of M10 (remove egui): the input, clock and compositing of the panels, the layers of `egui::Area`, the ground round the camera preview of the Inspector, the fallbacks `bound_ui.rs` and `ui.rs`.

## 2027-01-01 — Claude (Opus 5.6) — The behavior overlay of Play and the canvas of the UI Editor on Axiom UI (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `ea89bd8..268470b`.

**Done:** the overlay is painted by `play_bars.rs` (`Hud::paint`). The canvas is `editor/ui_canvas.rs`: the game's `ContentHud` lays the document out once at the reference size, a panel draws it scaled (`canvas.rs`: `Mark::Scene`), a second panel draws outlines and hints. Name tags: `nameplate::draw` for both. What behaves differently is in PLAN.md; G-123 is closed.

**Checked:** full gate (debug) 2100 passed / 0 failed / 14 ignored, fmt, clippy, doc, B1–B3, external plugin fixture; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20270101-055851-668`); 14 of 14 mutants caught (one only after an assertion was added; one showed a needless sort, now removed); pictures at 100 % and 200 % and of the overlay looked at. Not tried by hand in a window. No timing was measured.

**Known:** a document the HUD refuses is tried again when it or the resolution changes. The canvas keeps its pictures on the GPU while its tab is closed.

**Next:** the console of Play (text input that does not come from egui, with IME), the ground round the camera preview of the Inspector, the name that follows the pointer while dragging, the dropdown of the snap window; then plan M10 (remove egui).

## 2027-01-01 — Claude (Opus 5.6) — The host's bars over a running game on Axiom UI (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `fdc9a9e..95615df`.

**Done:** `play_bars.rs`: developer bar, compact buttons, input contexts, paused note, empty world, stopped events, and Stop/Pause/Step/Behavior overlay of Play Maximized. One more user of `PluginHuds`. What behaves differently is in PLAN.md.

**Checked:** full gate (debug) 2091 passed / 0 failed / 14 ignored, fmt, clippy, doc, B1–B3, external plugin fixture; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20270101-042704-542`), its pictures of the real program show the bar at scale 1.5; 10 of 10 mutants caught (one only after an assertion was added); pictures of the six forms looked at. Not clicked by hand in a window: the tests send window events to `App`.

**Known:** the frame that changes the text of the tick lays the bar out anew: 1.6 ms at worst (release), every 30 ticks. The buttons cannot be reached with the keyboard.

**Next:** the debug overlay of Play with `Hud::paint` of the bars; then the canvas of the UI Editor; then the console (needs text input that does not come from egui).

## 2027-01-01 — Claude (Opus 5.6) — The marks over the 3D views on Axiom UI (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `2b5d511..0cfe532`.

**Done:** gizmos, collider and navigation lines, handles, box selection, axes, hints, the rounded frame and the bars of the Game tab are collected by `canvas::Sketch` and drawn by a clear panel that takes no input (`Editor::show_sketch`). It is drawn again only when a mark changed; the frame rate has a small panel of its own.

**Checked:** full gate (debug) 2084 passed / 0 failed / 13 ignored, fmt, clippy, doc, B1–B3, external plugin fixture; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20270101-025228-518`); 5 of 5 mutants caught (one only after a test was added: marks that change must be laid out anew); pictures of the editor looked at. Not tried by hand in the window.

**Cost (measured, table in PLAN.md):** lines that move each frame take about 3 times the CPU time of egui (release, 1000 lines: 1.39 ms against 0.42 ms). GPU time and texture memory not measured. G-141.

**Next:** the bars of a running game (developer bar, compact bar, paused note, empty world, Stop Preview, console) in `ui_host`; then the canvas of the UI Editor.

## 2027-01-01 — Claude (Opus 5.6) — The frames of the windows on Axiom UI (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `39cf7f2..c894a35`.

**Done:** the palette, Save Layout As, Keyboard Shortcuts, Preferences, Build Game, the merge window, the options of the create commands and the live state machine in Play share one frame (`editor/window.rs`): title, X, fold, border. What is in them did not change. What behaves differently is in PLAN.md (moved by the title only, Preferences and Shortcuts do not fold, no shadow).

**Checked:** full gate (debug) 2082 passed / 0 failed / 12 ignored, fmt, clippy, B1–B3, external plugin fixture; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20270101-011756-883`); 6 of 7 mutants caught, the other one (the frame leaves out the place of the content) changes nothing the tests can see, as egui gives a click to the panel on top; pictures of Preferences, Shortcuts, palette, merge, options and the live graph looked at. Not tried by hand in the window. CI of the dock (`39cf7f2`) passed.

**Next:** what is drawn over the 3D view (some 60 places in `viewport.rs`, and in the Game tab, the UI Editor and the debug overlay of Play): one pen that collects lines and text for a clear panel. Measure the cost with a large navigation grid first.

## 2027-01-01 — Claude (Opus 5.6) — The dock on Axiom UI, `egui_dock` removed (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `333d88f..ba8944a`.

**Done:** where the tabs are is a tree of our own (`editor/layout.rs`; the saved form is unchanged), drawn and used through `editor/dock_area.rs`: one panel for the main surface, one for each floating window, one for the mark of a drop. Axiom UI's `Dock` was not used: what it lacks is G-140. What behaves differently is in PLAN.md (drag rules, no minimize, no keyboard for tabs and gaps; `observe` lists `tabs` from left to right).

**Fixed on the way, before it was pushed:** (1) a window brought back by a command stayed below the others: egui's `move_to_top` keeps the order of layers that are raised together, so they are raised one at a time until the order is right. (2) A new window could lie partly outside. (3) A panel whose tab has no room was not told so and kept the keyboard.

**Checked:** full gate (debug) 2081 passed / 0 failed / 12 ignored, fmt, clippy, B1–B3, external plugin fixture; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20270101-000835-377`); 21 of 21 mutants caught, 5 of them only after a test was added; the picture of the dock with a window over the 3D view looked at. Not measured: the memory of the window-sized texture. Not tried by hand in the window.

**Next:** the frames of the dialogs and of the live machine window, then what is drawn over the 3D view, then the layers of the floating windows, then egui goes (M10).

## 2026-12-31 — Claude (Opus 5.6) — The overview of graphs, Frame and Fullscreen, the notes of the UI Editor on Axiom UI (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `a7eb397..2381c54`.

**Done:** the Overview of the Graphs tab is one virtual list with headings that fold (`editor/overview.rs`), made anew only when the world or a fold changes. Frame and Fullscreen moved from the lower right corner of the Scene view to its toolbar: the tooltip of a panel only hangs below it, and there is no room below that corner. The two notes of the UI Editor (no document, one that does not compile) are a panel.

**Checked:** full gate (debug) 2074 passed / 0 failed / 12 ignored, fmt, clippy, B1–B3, external plugin fixture; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261231-215203-296`); 4 of 4 mutants caught; pictures of the overview and the toolbar looked at. Not tried by hand in the window.

**Found:** Axiom UI has had floating dock windows, tab titles and icons, and the overflow menu since its M11 (`89a4aff` has them), so G-82 and G-83 no longer hold the dock back. Read in its code, not tried in the engine yet.

**Next:** the dock (plan first): the saved layouts, dragging a tab out and back, the 3D views below, and clicks on windows that overlap.

## 2026-12-31 — Claude (Opus 5.6) — Preferences, the snap steps and the VFX values on Axiom UI (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `11ac13b..fca8ebe`.

**Done:** Preferences and the window under the snap button share three number fields (`editor/steps.rs`). The VFX tab is one panel: the curve and the gradient (side by side where there is room, else scrolled), and the chosen key and stop as the same form the Inspector uses. The four colour sliders are now numbers that can be dragged. Window frames stay egui (G-82).

**Fixed on the way, before it was pushed:** what was typed was lost when another emitter was clicked (it is written to the one it was typed for); an edit of the size rounded the colours that were not touched and wrote them too; the four numbers of a colour were cut in a form of 270 points.

**Checked:** full gate (debug) 2072 passed / 0 failed / 12 ignored, fmt, clippy, B1–B3, external plugin fixture; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261231-200920-801`); 7 of 8 mutants caught, the other one only shows the numbers of a dragged key a frame later; pictures of Preferences and of the VFX tab (normal, short, wide) looked at. Not tested: a value still typed when its field is scrolled out of sight; no picture of the snap window. Not tried by hand in the window.

**Learned:** `h=fill` is no length in AUL (`h=100%` is). A panel whose document does not compile only says so in Problems; the picture tests print it now.

**Next:** the Frame and Fullscreen buttons and the text over the Scene, then the dock and the frames of the dialogs.

## 2026-12-31 — Claude (Opus 5.6) — The Inspector on Axiom UI (stages I4 and I5; branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `7f15e1a..8ab4662`. The commit before it, `7f15e1a` (tests without a graphics card use a device each, after CI failed with 0x87D), was not reviewed by Codex either.

**Done:** the whole Inspector is one list of rows and fields: name, tags, tween timeline, transform, component cards, parent and scenes, audio, path, camera preview. The code is in `editor/inspector.rs` (draft, writes, menus) and `editor/inspector_rows.rs` (which rows). The egui part of `form.rs` is gone. What differs from before is in PLAN.md; new gap G-139.

**Fixed on the way, before it was pushed:** (1) in the shared form, so also in the panels moved earlier: a press elsewhere wrote what was typed, and the click itself was then lost. A press now counts if its own row is still the same. (2) The Apply row appeared while typing in Live mode and pushed the list down. (3) The box of a component that is enabled on some of the selected objects did nothing if the first one had it on; it turns all on.

**Checked:** full gate (debug) 2069 passed / 0 failed / 12 ignored, fmt, clippy, B1–B3, external plugin fixture; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261231-182437-649`); 21 of 22 mutants caught, 11 of them only after tests were added. The one left: that presses over the timeline are not the list's; no action was found where that can be seen. The pictures of the Inspector (form, JSON, camera, two objects) looked at. Not tried by hand in the window.

**Known:** an angle with many decimals is cut short ("X -18.334…").

**Next:** Preferences, the snap steps, the number fields of VFX and Shader.

## 2026-12-31 — Claude (Opus 5.6) — The right column of the UI Editor on Axiom UI (stage I3c); the first texture after an idle time (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `6ee06b3..8611758`.

**Done:** the whole right column of the UI Editor: the list of widgets, a widget or an effect as a form that also shows the fields it leaves out, the command of a button picked by kind and written only once it is complete ("Not written yet: ..."), the style of a panel and the nine-slice guides on its picture. New: `ops::put_ui_widget` and the ACL verb `ui widget WIDGET JSON`. With a widget and its panel both selected the picture of the frame is folded away, so that the form has room.

**Fixed on the way:** (1) older bug: after some 10 to 15 seconds without GPU work the first texture made was dead: nothing drawn on it or cleared ever arrived, so a panel stayed blank. Reproduced with wgpu alone (NVIDIA MX150, driver 566.14, Vulkan). `gpu_idle.rs` makes a 1x1 texture first; submitting work alone did not help. In the window it should matter after it was minimized or after a long stall: not tried there. (2) In this change, before it was pushed: the effect form was drawn again every frame; a list of numbers could not grow past its first item.

**Checked:** full gate (debug) 2056 passed / 0 failed / 12 ignored, fmt, clippy, B1–B3, external plugin fixture; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261231-144058-248`); 18 of 20 mutants caught, the other two change nothing that can be seen (a second guard in Play; asking again whether a refused command is complete), one of the 18 only after a test was added; the idle test passed (blank without the small texture); the pictures of the column looked at. Not tried by hand in the window.

**Learned:** the flaky pictures of the last entries were whole panels missing. Many devices at a time in one process gave 5 blank runs of 12, one shared device 0 of 16; the picture tests share one now (`content_hud::test_target`). Whether that has the same cause as the idle time is not proven, nor whether the access violation of the last entry has to do with it. The idle check is an ignored test: `cargo test -p axiom-runtime --lib gpu_idle -- --ignored --nocapture`.

**Next:** I4, the Transform and the component cards of the Inspector.

## 2026-12-31 — Claude (Opus 5.6) — The forms of graphs, rules and the animator on Axiom UI (stage I3b; branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `9d2b62e..625ec71`.

**Done:** the whole right column of the Graphs tab. A value of one of several kinds is a line with a menu of kinds and the fields of its kind below it, also inside one another (conditions, operands, actions, motions). Fields a value leaves out are shown and written only when they say something (`form_absent.rs`). Entries of a map are added by name. The parameters and layers of a controller are one form above what is selected; in Play it is the live values of the entity. Layers can be renamed and moved, their mask, speed and weight parameter no longer need JSON. With nothing selected the problems of the graph are listed.

**Fixed on the way:** "Rename…" in the menu of the canvas did not give the name field the keyboard any more; an edit was lost when the view was switched to Rules before it was written; a transition without conditions got a null the store refuses; the form of the controller was made anew whenever something was selected, so that the next click missed.

**Checked:** full gate (debug) 2047 passed / 0 failed / 11 ignored, fmt, clippy, B1–B3, external plugin fixture; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261231-112823-202`); 36 mutants caught, nine of the first 37 were alive at first: eight led to stricter tests, one to removing a needless guard; pictures of all six forms looked at. Not tried by hand in the window.

**Learned:** indexing a `serde_json::Value` mutably inserts a null where there is nothing: use `get_mut`. A draft that is dropped takes the height and the folds of its form with it.

**Known:** pictures of tests now and then miss a texture when several test processes use the GPU at once (`the_thumbnails_are_drawn` 1 of 10 runs, `the_dialog_is_drawn` once); seen in tests this change does not touch, cause not found. The unit test program of the runtime ended once with an access violation (0xC0000005) in the first full gate, after all tests of the editor had passed; 72 tests had not finished, among them GPU tests. Windows kept no record, so the module is unknown. Four more runs of the same program passed (937 each). An access violation in `vulkan-1.dll` was seen on 2026-12-24; whether this is the same is not known. The gate script printed `tests 0` for it: it now fails when a test program does not end well.

**Next:** I3c, the right column of the UI Editor.

## 2026-12-31 — Claude (Opus 5.6) — The Material panel on Axiom UI, with the code of its shader (stage I3a; branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `9a03b4c`.

**Done:** the values of a material as a form (a colour of a shader goes up to 16, numbers keep to the range the shader declares), the shader's code in a real code field below it with the wrong line underlined. What is put back as it was is not written into the material. What is open stays when the world changes. In a narrow panel the names give way, so that the four numbers of a colour fit; one of them is typed in a wider field, and its tooltip has the whole value.

**Checked:** 2031 tests, clippy, dependency closure, external plugin, m1 smoke; 15 mutants, all caught; four pictures looked at (one 256 points wide). Not tried by hand in the window, nor with an input method.

**Learned:** the first run of the tests found that at 1366x768 the last number of a colour was past the edge of the panel: the names had a fixed width. Two mutants lived because the tests asked for too little (that a number is "at least 16 wide"); asking for the width the layout promises caught them.

**Next:** I3b, the forms of states, transitions and rules, then those of the animator.

## 2026-12-31 — Claude (Opus 5.6) — Arrays in the form, and the Resource panel on Axiom UI (stage I2; branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `358f3ca..78e9342`.

**Done:** items of an array are added, copied, moved and removed (a menu at the end of each); the Resource panel with its filter, JSON and live writes; what is open and typed stays when the world changes under it.

**Fixed, also in `358f3ca`:** after Enter or Escape in a field of the form the keyboard stayed with the hidden field, so no shortcut of the editor worked until the next click. The panel layer now gives the keyboard back when the field it is in is hidden or scrolled out of sight, for all panels.

**Checked:** 2022 tests, clippy, dependency closure, external plugin, m1 smoke; 12 mutants: 7 caught, 3 pointed at code that was not needed (deleted), 2 live (below); two pictures looked at. Not tried by hand in the window.

**Measured** (debug build, 600 fields, one frame of the whole editor, GeForce MX150): idle p50 0.75 ms, scrolling 1.7 ms, dragging a number 3.4 ms (p95 8.2 ms). `resource_panel_cost` repeats it.

**Learned:** the test that waited for a live write found the lost keyboard; the Prefab panel has no live writes, so nothing there asked. A hidden control of Axiom UI still has a `screen_rect`; `visible_rect` is the one that says whether it is seen.

**Known:** two mutants live, guards that repeat what a disabled button ensures (switching to JSON, adding an item, both while there are edits). The Inspector still has the buttons of the old form for arrays (I4).

**Next:** I3, Material, the right column of Graphs and Animator, the fields of the UI Editor.

## 2026-12-30 — Claude (Opus 5.6) — The form on Axiom UI, first in the Prefab panel (stage I1; branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `90c16a5..da90235`.

**Done:** `form_lines.rs` (which lines a value has: groups, Advanced, pages; no interface), `form_view.rs` (every kind of field: typing, dragging, switches, menus, finding an object, colours, JSON), `Rows` reports a press that slides. The Prefab panel is its first user. The other forms are still egui's.

**Checked:** 2015 tests, clippy, dependency closure, external plugin, m1 smoke; 14 mutants, 13 caught; three pictures looked at. Not tried by hand in the window.

**Learned:** the pictures showed two bugs that the tests did not ask about: the colour picker began at another colour (`Hsva` of egui is of a linear colour, the picker's of the one shown), and it wrote its code over the name of the field. Reading the diff found that an object search scrolled out of sight was written as the object's name.

**Known:** no array items can be added or moved yet, nothing filters, changes are not shown in the scene before Apply (I2). One mutant lives: a component is not changed while there are edits, which the locked buttons ensure already.

**Next:** I2, arrays, the filter, live writes, and the Resource panel.

## 2026-12-30 — Claude (Opus 5.6) — The Input Map and World tabs are drawn by Axiom UI (branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `d7b074b..28987ee`.

**Done:** the first two tabs with number fields (put off before because of G-75). The numbers of HDR, Bloom and SSAO can be typed as well as dragged.

**Two bugs of the panel layer fixed:** Escape in a number field wrote what was typed (egui takes the keyboard before the panel hears of the key), and `Panel::rect` left out the scrolling of a `ScrollView`, so a menu opened from a scrolled control was in the wrong place. World is the first panel with one around its controls.

**Checked:** 1996 tests, clippy, dependency closure, external plugin, m1 smoke; 14 mutants, all caught; four pictures looked at (two widths of the Input Map, World at its top and scrolled to its end). Not tried by hand in the window.

**Learned:** the test that failed to find a scrolled control was right: I first took it for a wheel turned too little. A picture showed what no test asked: the fixed widths pushed the Apply buttons out of the window. Two guards against writing the same value were not needed, the shared operations and the number field do that.

**Next:** the Inspector and its form (`form.rs`, about 1800 lines, also used by Graphs, Animator, Resource and Material): a plan in steps first.

## 2026-12-30 — Claude (Opus 5.6) — Occlusion culling measured and put off (E-04); sparse cut-outs checked (E-50); documents only

**Measured, before any code:** packages without what a view cannot see (an offline rasterizer decided) stand for a perfect and free occlusion test. Release without LTO, half resolution, GeForce MX150. Library: 2351 to 610 draws, CPU of the process 12.6 to 7.9 ms a frame, GPU 14.5 to 14.7 ms, the same frame rate. Table and limits: `docs/perf-baseline.zh-TW.md`.

**Decided:** not built now. The GPU is the limit there and gains nothing: the depth prepass already hides those pixels. It would pay where the CPU time of draw calls is the limit. 330,000 triangles less made 0.4 ms of difference, so levels of detail (E-05) would not help that view either.

**E-50 needs no code:** a cut-out that covers 20 % keeps 19.8 to 20.6 % from 1.5 to 48 texels per pixel (looked at in pictures of `4db183c` and of a build of `c070bcf`); `c9957b7` of 2026-12-27 did it. No automatic test guards it yet: add one with the next change of the renderer.

**Learned:** the time of `render_present` differed by half between equal runs while a browser was busy; the CPU time of the process divided by its frames repeated within about 1 ms.

**Next:** the rest of the move to Axiom UI. E-15 (streaming by grid) waits: the content that asked for it reports no effect at its size.

## 2026-12-30 — Claude (Opus 5.6) — Lightmap baker M5, and a fix of M1 to M4 (E-35 complete; branch `lightmap-bake`, pushed to `main`)

**NOT REVIEWED BY CODEX**, self-reviewed only. Range: `e490cb6..4b79f5c`.

**Fixed:** `e490cb6` was red on CI and must not be used: a bake with models that get a TEXCOORD_1 could end with "access denied" and lose its result. The world opened to check the models goes on to decode the new maps on a detached thread (`ibl::prewarm_world_images_async`), and Windows does not rename a folder with an open file in it. The rename waits up to 10 s now; if it still fails the finished folder stays. Under load 17 of 120 bakes met it before (0 of 120 without the check of the models); after the fix 0 of 120 failed.

**Done:** smooth edges of baked shadows (16 places per texel, also across triangles); `without_light` in the report; a cache inside of a package is refused; an unrelated outdoor scene baked with the same program and looked at.

**Checked:** 1993 tests, clippy, dependency closure, external plugin, m1 smoke; mutants of the new code all caught.

**Learned:** the first guess (a virus scanner) was wrong and the retry alone would have hidden that. Probing which file was held, with and without the suspected step, settled it in a minute. Failures that depend on timing do not show in an idle gate.

**Next:** E-04 (occlusion), E-15 (streaming by grid). Codex reviews: see the pending list.

## 2026-12-30 — Claude (Opus 5.6) and Codex (gpt-6.2-sol) — A lightmap baker of the engine's own, M1 to M4 (E-35; branch `lightmap-bake`, pushed to `main`)

**Done:** `axiom --pack PACK lightmap-bake --job bake.json --out NEW_PACK [--cache DIR]` (crate `axiom-bake`, CLI only; docs `docs/lightmaps.zh-TW.md`, plan `docs/plans/lightmap-bake/PLAN.md`). Lamps, reflected and ambient light; layers with weights; models without TEXCOORD_1 get one in the copy; denoising; a cache per layer. Codex wrote `bvh`, `raster`, `hdr`, `unwrap` and the first `denoise`; Claude the rest.

**Checked:** 1991 tests, clippy, dependency closure, external plugin, m1 smoke; 45 of 46 mutants (the one left, `n_texel`, needs a very thin model). Two rooms baked with the release build and looked at, against the lamp in real time. **NOT REVIEWED BY CODEX**, self-reviewed only.

**Found on the way:** the first denoiser made bakes worse (3.8 % off instead of 2.2 %): its wide passes did not know how much noise the narrow ones had already taken away, and smeared soft shadows. Tests with synthetic noise passed; only the comparison with a bake of thousands of rays showed it.

**Next:** M5: shadow edges of baked lamps are stepped (one sample per texel); a second, outdoor scene; error messages. Known limits: emissive surfaces give no light, no equirectangular sky, entities only from the package's own world.json. A cache folder inside of the package would be copied into the new one: put it elsewhere.

## 2026-12-30 — Claude (Opus 5.6) — Colliders made of a model (E-23; branch `static-colliders`, pushed to `main`)

**NOT REVIEWED BY CODEX** (the user asked to skip it for now); reviewed by myself. Range: `d6d759a..785a254`.

**Done:** `physics.collider` has two more shapes, `mesh` (the surface of an entry of `render.mesh_library`) and `convex` (the hull around it). Rigid bodies get them as rapier shapes; characters, follow cameras and sight get triangles placed in the world once (`collision.rs`, `raycast::Shape::Triangle`). Only for what nothing moves; no sensors. The navigation grid and the FPS, RTS and Action collision do not see them (`docs/physics.zh-TW.md`).

**Verification (debug):** full gate on `785a254`: 1914 passed / 0 failed / 9 ignored in 112 programs, doc tests, fmt, clippy, the external fixture and B1-B3 exit 0. 19 mutants, all caught (two were alive at first: that a hull is filled was not tested). `scripts/m1-smoke-test.ps1 -SkipM0` passed (`artifacts/m1-20261230-013233-306`). Release, a small house whose one model is also its collider: balls lie on its platform and its floor, and the collider overlay fits it (looked at).

**Not verified:** a large scene with such colliders (time to build, time of a step); a character walking in a live window.

**Learned:** parry gives points of one plane a "hull" without a volume and no error; the engine refuses it now.

**Backlog:** the collider overlay of spheres (and capsules) in `play` does not take the scale of the entity; the collision does.

**Next:** E-35 (lightmap bake tool), E-04, E-15.

## 2026-12-30 — Claude (Opus 5.6) — Sun shadows near and far (E-14; branch `sun-cascades`, pushed to `main`)

**NOT REVIEWED BY CODEX** (the user asked to skip it for now); reviewed by myself. Range: `eca61ac..acc38a1`.

**Done:** `render.settings.shadow_distance` (and `scenes[].shadow_distance`, 0 = off there) adds one or two wider, coarser sun shadow maps round the same centre (`sun_levels.rs`). A point uses the finest map that has it, and each map gives way to the next in its outer tenth. All maps of a frame share one depth range, so a mesh is drawn only into the maps that can show its shadow. The maps are layers of one depth array. Without the field there is one map, as before. Probe captures keep one map of their own.

**Verification (debug):** full gate on `acc38a1`: 1905 passed / 0 failed / 9 ignored in 111 programs, doc tests, fmt, clippy, the external fixture and B1-B3 exit 0. 22 mutants, all caught. `scripts/m1-smoke-test.ps1 -SkipM0` passed (`artifacts/m1-20261230-002239-135`). Release pictures: three views without the field are the same pixel for pixel as before; with 13 m and 120 m the legs of a chair keep their shadows and posts have shadows to about 120 m, with no visible seam (looked at); a school yard looked at.

**Measured:** `docs/perf-baseline.zh-TW.md`. School yard with three maps: 102 to 211 shadow draws, CPU p50 5.97 to 6.67 ms, 16 to 48 MiB of maps.

**Not verified:** GPU times (the card is throttled by heat); a moving camera in a live window. `render.mesh` cubes are drawn into every map. `render.set_environment` can change `shadow_extent` but not the distance.

**Learned:** the binding of the sun map is declared twice (`scene_bind_layout` and the camera layout in `mesh_render.rs`), and clippy sees neither. `SunMap::new` is now the only place that makes one, also in tests.

**Next:** E-23 (static trimesh / convex colliders), then E-35 (lightmap bake tool), E-04, E-15.

## 2026-12-29 — Claude (Opus 5.6) and Codex (gpt-6.2-sol) — Faster start (branch `fast-load`, pushed to `main`)

**Who:** Codex wrote the boot sequence (`app/boot.rs`, `loading.rs`, `Renderer::draw_loading`, `UiHost::loading`) and `Store::install_world`; Claude wrote the loaders and reviewed Codex's part. **Claude's part was not reviewed by Codex.**

**Done:** an embedded picture is decoded once however many models hold it (`import::decode`, keyed by its encoded bytes). A model file is read once. `Asset::key` no longer hashes decoded pixels. A `.glb` that names no other file does not depend on its folder, so changing one model reloads one. `load_many::in_order` loads up to four at a time, with the results and the first error as before. The window opens first and shows the title and a progress bar while the world is built in a job; headless runs keep their order. A pack equal to the current revision writes none.

**From a study of the start-up, not done:** a cooked cache on disk (loading 299 models takes 2.1 s now, so it could save less than that); `wgpu` pipeline cache (Vulkan only in wgpu 24; post pipelines took 0.1 to 0.4 s warm, on a worker). Its claim that 89,000 `stat` calls were a bottleneck did not hold: 0.14 s.

**Verification (debug):** full gate on `4d652cf`: 1899 passed / 0 failed / 9 ignored in 111 programs, doc tests, fmt, clippy, the external fixture and B1-B3 exit 0. 18 mutants, all caught (four were alive at first: one line was redundant and went, three tests got stronger). In a real window (release): the picture of the loading screen looked at, closing while loading ends the process in 1.1 s with exit 0, closing afterwards exits 0, two starts leave one revision. Headless pictures of the large school (292 and 78 models) are the same pixel for pixel as before. `scripts/m1-smoke-test.ps1 -SkipM0` passed (`artifacts/m1-20261229-221455-965`).

**Measured:** `docs/perf-baseline.zh-TW.md`. 299 models 41.9 to 2.1 s; a school of 292 models: window after 41.5 to 2.4 s, loaded after 41.6 to 7.6 s. One run each, warm file cache.

**Not verified:** a cold file cache; the editor and the packaged player in a real window (only `play`); keys held while loading.

**Learned:** a script that asks for `MainWindowHandle` got winit's helper window, and its numbers looked plausible. The tiny picture gave it away.

**Next:** E-14 (sun shadow cascades), E-23 (static colliders), E-35 (lightmap bake tool).

## 2026-12-29 — Claude (Opus 5.6) — Equal meshes in one draw, highlights of local lights, a sharp panorama sky (E-06 main pass, E-33, E-32; branch `sky-specular`, pushed to `main`)

**NOT REVIEWED BY CODEX** (the user asked to skip it for now); reviewed by myself. Range: `49c9134..60d3792`.

**Done:** meshes that differ only in where they stand are one instanced draw. `render.light.specular` (0..1, default 0) gives point, spot and area lights a highlight in the shape of the lamp on glossy PBR meshes. The background of an `equirectangular` sky comes from the picture itself, not from the cube of 128 pixels a side; probe captures keep the cube.

**Verification (debug):** full gate on `60d3792`: 1883 passed / 0 failed / 9 ignored in 111 programs, doc tests, fmt, clippy, the external fixture and B1-B3 exit 0. 33 mutants, all caught in the end (the first round left `i_order` and six of the highlights alive; each got a stronger test). `scripts/m1-smoke-test.ps1 -SkipM0` passed (`artifacts/m1-20261229-210912-115`). Release pictures: seven views of a large school scene, same draws and triangles, no pixel more than 56/255 apart and under 0.005 % over 16/255; lamps without the new field are the same byte for byte; the sky stands where it stood and its reflection matches; highlights looked at.

**Measured** (release without LTO, half resolution, 3 x 40 frames): library 4,723 to 2,351 draws, CPU p50 / p95 11.4 / 16.8 to 8.1 / 12.3 ms; corridor 1,326 to 795, 6.4 / 9.1 to 4.9 / 7.4 ms.

**Not verified:** a live window; GPU times (the card is throttled by heat). `render.mesh` cubes, toon and custom materials have no local highlights. The sky picture stays in video memory uncompressed (4096x2048: 64 MB, `observe.ibl.sky_picture_bytes`).

**Learned:** clippy does not compile WGSL: a reserved word (`from`) cost a gate of 40 minutes. Run the shader tests first. A test that compares brightness needs enough of it: 3 of 255 steps cannot show a shape.

**Next:** faster start (one decode per picture, loading threads, the window first), then E-14, E-23, E-35.

## 2026-12-29 — Claude (Opus 5.6) — Six batches: probes and shaders, characters, camera and controller, several floors, texture memory, small gaps (branch `small-gaps`, pushed to `main`)

**NOT REVIEWED BY CODEX.** The user asked on 2026-12-27 to skip Codex for now; I reviewed each batch myself until a pass was clean. Codex saw only the first batch (four rounds, no release). To review later: `7e957a4..c493ed4`.

**Done:**
- E-11: 256 reflection probes, the nearest eight in use, one baked alone. E-48: custom surfaces read the environment, lightmaps and the picture behind them; `render.material_values`.
- G-UI-01, E-36, G-ANIM-01/03/04, E-51: pictures in plugin HUDs, `before_frame`, things that hang on bones, IK weights that take time, hair that meets other characters, 512 lamps.
- `character.controller`; camera blockers that move; near fade.
- `nav.agent` over several floors, `nav.link`, `nav.open`.
- E-08: mesh textures compressed in the background (BC7, BC5) with a disk cache; lightmaps take half, budget 16M texels.
- E-20 aim, E-21 1024 targets, E-40 `--no-chrome`, E-41 exact snapshot size, E-42 GPU clock, E-49 `cast_shadow: "only"`. E-50 needed no code: leaves 80 m away are still there in a picture.

**Verification (debug):** full gate on `c493ed4`: 1878 passed / 0 failed / 9 ignored in 111 programs, doc tests, fmt, clippy, the external fixture and B1-B3 exit 0. 118 mutants: 117 caught, 1 equivalent (an early exit in the corner cast). The first gate found six real engine errors, all fixed. `scripts/m1-smoke-test.ps1 -SkipM0` passed (`artifacts/m1-20261229-054745-624`).

**Measured** (release without LTO, MX150; `docs/perf-baseline.zh-TW.md`): mesh textures of the large school scene 299 to 75 MB; choosing among 512 lamps 0.045 ms; navigation of 256 agents 0.71 to 0.78 ms a step, **slower by a tenth**; interaction 0.095 to 0.088 ms. Five views against `d3c6160`: same draws and triangles, 42-96 single pixels of 1.7 million differ by more than 16/255. Pictures looked at: water, two cameras, HDR, near fade, stand-in shadows, snapshot size.

**Not verified:** a live window (real mouse, keyboard); the time of single frames while textures are swapped; GPU times (the card was throttled by heat); the long smokes since `37f52c4`; interaction with 1024 targets after the fix.

**Learned:**
- The release measurements found what neither the review nor 118 mutants did: interaction had become 2.8 times slower. Measure before and after whenever a hot loop is touched.
- My first round of measurements ran beside another job of mine, because `ps` in Git Bash does not show arguments and the wait ended at once. Check that the machine is free (`tasklist`) and print it with the numbers.
- A test picture was wrong because my script took the wrong code block out of a document: look at the picture, not only at the exit code.

**Next:** E-06 for the main pass (measure first), then E-35, E-32, E-33, E-14, E-23.

## 2026-12-27 — Claude (Opus 5.6) — Light cells, shadow casters drawn together, player settings from plugins (E-03, E-06 shadow half, E-47; branch `pixel-cost`, pushed to `main`)

**Done:** a pixel asks only the local lights of its cell of space (`LightCells` in `lighting.rs`; area lights only in front of them). Shadow passes join neighbouring parts and draw equal casters as instances. `RuntimeState::queue_setting` lets a plugin change the player's settings (applied at the end of the step, saved by the host). Fixed on the way: Play in the editor and a restart of the game lost the player's saved settings; headless runs wrote the player's file. `Gameplay::settings`, `Gameplay::slider_value` and `content_hud::snapshot` are private now. All in CHANGELOG.

**Measured** (release without LTO, GeForce MX150, 1805x950, world pass as a multiple of bloom + tone map + FXAA, noise about 10 %): corridor with 32 area lights 22.4 to 16.3; 8 lights and no lights within the noise. Shadow draws 2,943 to 112, all draws 4,158 to 1,327. **The target of 9 for 32 lights is not reached**: a pixel there is really lit by 4 to 16 of them. The CPU time saved was not measured. `docs/perf-baseline.zh-TW.md`.

**Reviewed by Codex:** renderer released after 3 rounds, settings after 10. P2s left: skewed lamps in clip bounds; decals and material IDs split shadow batches that would look alike; colour-only fades rebuild the cells (0.08 ms); a settings file that cannot be read is only reported in `ui.output`; held files are retried one by one at exit.

**Verification (debug):** full gate on `d3c6160`: 1773 passed / 0 failed / 9 ignored in 108 programs, doc tests, fmt, clippy, the external fixture and B1-B3 exit 0. After that only tests in `lighting.rs` changed (18 passed there, clippy exit 0). 26 mutants: the first run left 2 alive (cells at the corner of a light's box; the room for rounding at the corners of wide grids), each got a test, then all 26 were caught. `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261227-162656-198`). Release pictures of seven views of a large school scene against `4db183c`: at most 2/255 apart, same triangles.

**Not verified:** a live window (real mouse, keyboard); the long smokes since `37f52c4`.

**Learned:** two scripts of mine reported wrongly: the mutant script stopped at an anchor that had become ambiguous and the chain still ended with 0, and `grep` found nothing in a UTF-16 log. Look at the list of mutants, not at the exit code.

**Next:** E-11 (up to 256 reflection probes, the nearest 8 in use) and E-48 (custom surfaces read the environment, lightmaps and the picture behind them; materials change at run time) are written on `probes-shaders`, not compiled yet. Then the character batch, camera and character controller, navigation over several floors.

## 2026-12-27 — Claude (Opus 5.6) — Lightmap layers with named weights (E-12, M1; branch `lightmap-layers`, pushed to `main`)

**Done:** a mesh adds up to four lightmaps, each with a named weight (`render.lightmaps.weights`); `ambient` names the weight of the ambient light that stays. The action `render.lightmap_weights` changes them while the game runs, at once or as a fade in fixed steps; kept in checkpoints and over hot reload. The budget of 8M texels counts only the atlases needed at the same time; 32 maps. Atlases behind 0 are not loaded and leave the GPU after a while (`keep` holds them). `docs/lightmaps.zh-TW.md`, plan `docs/plan-lightmap-layers.zh-TW.md`.

**Reviewed by Codex:** 16 rounds, released with three P2s. Most P1s of the later rounds came from my own fixes; each time the cure was a simpler rule, not another special case: the sizes of the atlases are read while the world is built and never by a thread beside it; every fade needs both ends; a settled snapshot is not taken while any weight fades. Backlog P2: bind groups of shadow-only meshes count as used; `--watch` misses an atlas replaced with the same size and time; a fade cancelled before its first step still counts as one; names of weights inside authored calls are checked only when they run; the race before the first watch scan; a checkpoint load decodes a lamp that is off; diagnostics in a batch point at the single command; a strict capture holds more decodes than it needs; the age of GPU resources only advances while the 3D view is drawn; the Inspector cannot add the first layer.

**Verification (debug):** full gate on `ed58476`: 1760 passed / 1 failed / 9 ignored in 108 programs, doc tests, fmt, clippy, the external fixture and B1-B3 exit 0. The failure was a wrong expectation in a new test (it edited a weight the game had changed); after that only this test changed, and the lightmap tests passed (22 and 6). 37 mutants, one for each rule, were all caught by a test; the programs without a mutant passed. Release: the lab as drawn by `32c3319` and by this version is the same file, byte for byte, with the old and the new pack; twelve pictures of the states, a fade of a second and a settled shot (64 frames) looked at. `scripts/m1-smoke-test.ps1 -SkipM0` passed (`artifacts/m1-20261227-114446-274`).

**Not verified:** frame time of two to four layers; a live window; the long smokes since `37f52c4`.

**Learned:** a snapshot without `--start` does not advance the world, so a fade stands still. The first run of tests after a review of sixteen rounds had one failure in 1761, so writing everything first and building once works.

**Next:** measurements of the large school scene (GeForce MX150) say the GPU waits on shading, not on draw calls: 58-69 ms a frame in the corridor, 23 ms at half resolution, 1.5 ms of CPU per 1000 draws. So: cost per pixel first (sun shadow taps where the sun does not shine, reflection sampling; measure each with `AXIOM_GPU_TIMING=1`), then merging draws (E-06: neighbouring opaque parts in the shadow pass, then instances) and settings from plugins (E-47). After that BC6H lightmaps (M2) and the bake tool (M3).

## 2026-12-27 — Claude (Opus 5.6) — Pixel cost, shared mesh textures, light clip boxes, rooms (branch `ui-gaps-2`, pushed to `main`)

**Done:** Axiom UI pinned to `89a4aff`. Player settings `display.render_scale`, `display.max_fps`, `quality.ssao`; opaque meshes near first, lamps out of range skipped. Mesh textures with the same pixels are uploaded once, with mipmaps and anisotropy 8. Blended parts and cubes are drawn far to near in the main view too. `render.light.clip` (a lamp stays in its box) and `render.rooms` (what no opening leads to is not drawn). `snapshot` `wait: settled`, `observe` `ready` and `draw`, `play --no-fps`. Taps between two frames count. All in CHANGELOG; measurements in `docs/perf-baseline.zh-TW.md`.

**Rooms do not help buildings with windows everywhere:** the measured library went from 874 to 835 objects at best. With doors only: 4580 to 458 draws. The target there (200 objects) needs occlusion culling.

**Learned:** a view can still change after `render.static_mesh` was culled (mouse look between two steps, plugins that move views while extracting), so extraction only drops what the wide frustum cannot show; what is kept for shadows, or because the world has rooms, carries its bounds (`MeshFrame::pass_bounds`) and the renderer decides by the final views and rooms (`probe_reach::MainPasses`). Deciding rooms while extracting was wrong for one frame whenever the view turned. Do not reorder the extraction instead: plugins scheduled after a system rely on finding its output. Materials with `vertex_offset` draw outside the bounds of their mesh. The toon ramp gives half a step at intensity 0: skip a lamp, do not set its attenuation to 0.

**Reviewed by Codex:** 13 rounds, P1s 9, 9, 6, 4, 2, 2, 1, 1, 1, 2, 3, 1, 0 (released), no P0. Declined as P2 (backlog): parts are sorted as a whole, so overlapping large panes can be in the wrong order (documented: split them); windows wider than 3.6:1 (older limit); `settled` does not wait for the light of particles (documented); gamepads are read once per frame, and a low `max_fps` makes input coarser (documented). Backlog also: `axiom_local_lights_banded` adds half a step for lamps out of their range (older).

**Verification:** full gate on the final code (debug): 1743 passed / 0 failed / 9 ignored in 108 programs, doc tests, fmt, clippy, the external fixture and B1-B3 exit 0. `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261227-023020-279`). Release pictures of five views of a large school scene against the build from before the review: they differ only at the edges of leaves, which now keep their full shape; looked at. Every fix of the review has a test, and each of these was seen to fail with its fix taken out, except two of round 4 (a key the HUD took is not latched; the shader reads cut-outs from the full size), which only the review covers.

**Not verified:** input in a live window (real mouse and keyboard); the effect of `--no-fps` in a live window; the long smokes since `37f52c4`.

**Order of work from now on:** write the whole batch, clippy only, review until released, then one build with tests, red tests and mutants. The gate of this batch was started and thrown away about eight times because each review round changed the code.

**Next:** lightmaps with several weighted states and a larger limit, a bake tool for them; occlusion culling; then the rest of the Axiom UI panels (PLAN: what is left).

## 2026-12-26 — Claude (Opus 5.6) — Workarounds for Axiom UI gaps removed; a saved Inspector edit no longer stays a draft (branch `ui-workarounds`, pushed to `main`)

**Done:** the workarounds of G-71, G-73, G-74, G-76 to G-78, G-81, G-85, G-86, G-88, G-91 to G-93 and G-100 are gone (GAPS.md has the state of each). New for the user of the editor: the menu row and the drop-downs work with the keyboard and scroll with the wheel, disabled entries say why, the text being composed by an input method is shown. New gap: G-134. Reviewed by myself (Codex has no quota left): the last rounds found two faults in the menu keys (a drop-down closed by the entry already in use kept the arrow keys; a closed menu was kept up to date), both fixed with tests.

**CI of `38a9fa0` failed:** `inspector_draft_survives_a_refused_write_until_it_commits`. Not from the new pin: when a commit landed before its preview was ready, the Inspector kept the saved edit as an unsaved draft. Reproduced in a test that always failed before the fix (`Editor::settle_draft`).

**Verification (debug):** full gate: 1716 passed / 1 failed / 9 ignored; the failure, `agent_timeout_is_a_failed_task_and_never_a_zero_token_success` (a 10 s limit, under load), passed when its suite ran alone (18 of 18). Doc tests, B1-B3, fixture exit 0. After that only the menu keys changed: `axiom-runtime` lib tests 782 passed / 0 failed / 8 ignored, fmt and clippy exit 0, `scripts/m1-smoke-test.ps1` (`artifacts/m1-20261226-094140-940`) and `scripts/editor-smoke-test.ps1` passed. Pictures of the editor and of the Effects Atlas looked at.

**Not verified:** a live window (real mouse, keyboard, input method); performance of the new panels; the long smokes since `37f52c4`.

**Next:** G-75 (slider), G-80 (`Image`), G-101 (splitter), G-102 (grid); then the panels that waited for them (PLAN: what is left). Next batch for Axiom UI: G-126 to G-130, G-132 to G-134.

## 2026-12-26 — Claude (Opus 5.6) — Axiom UI `e2b175e`: the first batch of gaps is in the engine (branch `ui-pin-m12`, pushed to `main`)

**Done:** the pin of Axiom UI moved from `2fc6ae9` to `e2b175e` (also `fixtures/external-plugin/Cargo.lock`). The workaround of G-94 is gone: a panel with little room shows what fits and works. Two tests changed as foreseen, one new. New gaps: G-132, G-133. Reviewed by myself (Codex has no quota left).

**Verification (debug):** whole workspace 1713 passed / 0 failed / 9 ignored, doc tests, fmt, clippy, B1-B3, fixture exit 0; `scripts/m1-smoke-test.ps1` (`artifacts/m1-20261226-064703-986`) and `scripts/editor-smoke-test.ps1` passed. Pictures of the editor and of 8 packs with the old and the new version side by side: same layout, smoother borders and thin lines. The toolbar names that break into two lines in the first frames do so with both versions (G-133).

**Not verified:** a live window (real mouse, keyboard, input method); performance of the new panels; the long smokes since `37f52c4`.

**Next:** remove the other workarounds one by one (in `editor/panel.rs`: G-85, G-86, G-89, G-92, G-93; then G-71 to G-84, G-91, G-100 to G-102), then the panels that waited (PLAN: what is left). Next batch for Axiom UI so far: G-126 to G-130, G-132, G-133.

## 2026-12-25 — Claude (Opus 5.6) — Gate of `53f74aa`; first batch of gaps in Axiom UI (branch `engine-separation`, local only, never pushed)

**Done:** documents only in this repository. In `D:\Axiom_UI`, local branch `engine-gaps-1` (not pushed): G-89, G-91 to G-96, G-120 to G-122, G-124, G-125, G-131, with regression tests; Codex reviews it there round by round. New gaps found on the way: G-126 to G-130.

**Verification (debug):** `53f74aa`: 1698 passed / 1 failed / 9 ignored; the failure, `agent_timeout_is_a_failed_task_and_never_a_zero_token_success` (a 10 s limit, other builds ran beside it), passed alone in 1.28 s; clippy, B1-B3, fixture exit 0, `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261225-105908-951`). `axiom-runtime` lib tests against the first commit of that branch (`d517a8d`): 758 passed / 2 failed / 8 ignored, both failures expected from G-94 (see GAPS, first batch).

**Not verified:** the engine with the later commits of that branch; a live window (real mouse, keyboard, input method); performance of the new panels; the long smokes since `37f52c4`.

**Next:** when the branch passes review and the user agrees to push it: move the pin, adapt the two tests, remove the workarounds one by one, then the panels that waited (PLAN: what is left).

## 2026-12-25 — Claude (Opus 5.6) — Axiom UI `v0.11.0-m11c`; Codex round 29 (branch `engine-separation`, local only, never pushed)

**Done:** the pin of Axiom UI moved from `c2595a0` to `2fc6ae9` (also `fixtures/external-plugin/Cargo.lock`); no engine code changed. G-90 is fixed there. Round 29 had one P1, which does not happen with this version (a test covers it); the review of this segment is closed. New rule of the user (AGENTS.md, PLAN): gaps are filled in `D:\Axiom_UI` itself in batches.

**Verification (debug):** `277fbb8`: 1698 passed / 0 failed / 9 ignored, fmt, clippy, B1-B3, fixture exit 0, `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261225-094624-749`). The upgrade: `axiom-runtime` lib tests 760 passed / 0 failed / 8 ignored; frame cost with the old and the new version measured in turn, no difference beyond noise (GAPS G-90). The full gate and smoke of this commit: next entry.

**Not verified:** a live window (real mouse, keyboard, input method); performance of the new panels; the long smokes since `37f52c4`; most features of m11 to m11c in the engine (accepted one by one as their workarounds go).

**Next:** the first batch in `D:\Axiom_UI`: G-89, G-91 to G-95, G-120 to G-122. Beside it, in the engine: remove the workarounds of G-71 to G-88 and G-100 to G-102, then the panels that waited (PLAN: what is left).

## 2026-12-25 — Claude (Opus 5.6) — Codex round 28 fixes (branch `engine-separation`, local only, never pushed)

**Done:** round 28 (0 P0, 3 P1): 2 fixed (one of them came from the round 27 fix), 1 declined with its reason in PLAN.

**Verification (debug):** this commit: `axiom-runtime` lib tests 760 passed / 0 failed / 8 ignored in one process, fmt and clippy of `axiom-runtime` pass, 3 mutations all caught. `277fbb8`: its full gate and smoke run now: next entry. In an earlier run of the suite, with the gate running beside it, `the_thumbnails_are_drawn` failed once with the whole panel missing from the picture (the known failure under load, see the entry of round 24); it passed in 8 runs of its group and in the whole suite after that.

**Not verified:** a live window (real mouse, keyboard, input method); performance of the new panels; the long smokes since `37f52c4`.

**Next:** Codex round 29 on `277fbb8..HEAD`. Then wait for an Axiom UI with G-90 fixed.

## 2026-12-25 — Claude (Opus 5.6) — Codex round 27 fixes (branch `engine-separation`, local only, never pushed)

**Done:** round 27 (1 P0, 4 P1, 1 P2): all fixed, list in PLAN. The P0 came from the round 26 fix (`4c1f78b`): laying a panel out at its new size before its input let a press on a localization key become a click on Delete. Now a panel whose size changed cancels what is held. Do not lay out between a press and its release: rows are read with the columns of the last layout.

**Verification (debug):** the round 27 fixes: `axiom-runtime` lib tests 759 passed / 0 failed / 8 ignored in one process, fmt and clippy of `axiom-runtime` pass, 7 mutations all caught; after that run one test was rewritten (it did not repeat the P0; now it fails with the round 26 code) and run with the localization and panel tests, 64 passed. `54269e6`: 1695 passed / 0 failed / 9 ignored, fmt, clippy, B1-B3, fixture exit 0, `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261225-081212-978`). The full gate and smoke of this commit: next entry. `4c1f78b` gets none of its own.

**Not verified:** a live window (real mouse, keyboard, input method); performance of the new panels; the long smokes since `37f52c4`.

**Next:** Codex round 28 on `4c1f78b..HEAD`. Then wait for an Axiom UI with G-90 fixed.

## 2026-12-25 — Claude (Opus 5.6) — Codex round 26 fixes (branch `engine-separation`, local only, never pushed)

**Done:** round 26 (0 P0, 6 P1, 1 P2): all 6 P1 fixed (4 wrong behaviours in narrow moments, 2 gaps in tests), the P2 in the backlog; list in PLAN. The self-review added one case: entries of a menu that changed just before the press.

**Verification (debug):** `afff02e`: 1693 passed / 0 failed / 9 ignored, fmt, clippy, B1-B3, fixture exit 0, `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261225-070618-150`). The round 26 fixes: `axiom-runtime` lib tests 757 passed / 0 failed / 8 ignored in one process, fmt and clippy of `axiom-runtime` pass, 8 mutations all caught. The full gate and smoke of `54269e6` and of this commit: next entry.

**Not verified:** a live window (real mouse, keyboard, input method); performance of the new panels; the long smokes since `37f52c4`.

**Next:** Codex round 27 on `54269e6..HEAD`. Then as in the entry below: wait for an Axiom UI with G-90 fixed.

## 2026-12-25 — Claude (Opus 5.6) — Scene context menu in Axiom UI; Codex round 25 fixes (branch `engine-separation`, local only, never pushed)

**Done:** the context menu of the Scene view is a panel menu (`viewport.rs::scene_menu`, commit `afff02e`). Round 25 (0 P0, 7 P1, 1 P2): 6 P1 fixed, 1 declined with its reason in PLAN, the P2 (a zoom change while typing loses the field's focus) in the backlog. PLAN now lists what is still egui and which gap each part waits for: nothing that is left can be moved before an Axiom UI with G-90 fixed.

**Verification (debug):** `fe55458`: 1693 passed / 0 failed / 9 ignored, fmt, clippy, B1-B3, fixture exit 0, `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261225-055550-847`). The round 25 fixes: `axiom-runtime` lib tests 756 passed / 0 failed / 8 ignored in one process, fmt and clippy of `axiom-runtime` pass, 8 mutations all caught. The full gate and smoke of `afff02e` and of this commit: next entry.

**Not verified:** a live window (real mouse, keyboard, input method); performance of the new panels; the long smokes since `37f52c4`.

**Next:** Codex round 26 on `fe55458..HEAD`. After a fixed Axiom UI arrives: upgrade (also `fixtures/external-plugin/Cargo.lock`), accept the closed gaps one by one, then the dock (M4) and the parts PLAN lists.

## 2026-12-25 — Claude (Opus 5.6) — Codex round 24 fixes; options of the create commands in Axiom UI (branch `engine-separation`, local only, never pushed)

**Done:** round 24 (0 P0, 8 P1): 6 fixed, 1 declined with its reason in PLAN, 1 recorded as gap G-95 (no mouse selection in `Input`). The options dialogs of the create commands are an Axiom UI panel (`editor/options.rs`). The self-review found a bug of `325a00d`: a panel that had shrunk until it could not be drawn did not come back at its old size (`Panel::lay_out` now marks the layout dirty after a failure).

**Verification (debug):** `325a00d` (the commit before): 1684 passed / 0 failed / 9 ignored, fmt, clippy, B1-B3, fixture exit 0, `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261225-044615-213`). This commit: `axiom-runtime` lib tests 754 passed / 0 failed / 8 ignored in one process, fmt and workspace clippy pass, 18 mutations (see PLAN). The full gate and smoke of this commit: next entry.

**Open:** the picture tests that fail now and then (seen three times before) can be repeated: with four test processes of 8 threads each at the same time, 9 of 48 runs failed in one stress run and 9 of 120 in another; one process of 8 threads 0 of 12, four of one thread 0 of 16. Each time one whole panel, or one HUD layer, is missing from the picture and no error is reported; it also happens to the content HUD, so it is not the editor's panels. It looks like too many GPU devices at once on this 2 GB card (not proven). Do not run the picture tests in several processes. Not seen in a window, which has one device.

**Not verified:** a live window (real mouse, keyboard, input method); performance of the new panels; the long smokes since `37f52c4`.

**Next:** Codex round 25. Then the viewport overlay (`ui.rs::viewport_overlay`). World, Input Map, Preferences and the Inspector wait for the Axiom UI upgrade (G-75, G-90).

## 2026-12-25 — Claude (Opus 5.6) — Codex round 23 fixes; palette, Save Layout As, shortcuts and merge in Axiom UI (branch `engine-separation`, local only, never pushed)

**Done:** round 23 (0 P0, 9 P1, 1 P2): 7 P1 and the P2 fixed, 2 P1 declined with reasons in PLAN. Four dialogs moved (`editor/dialogs.rs`, `editor/merge.rs`). New gap G-94: a part of a panel without height made the whole panel fail; `Panel::lay_out` now leaves such a panel out until it has room. New rule from the user: review the whole diff yourself until a pass finds nothing, only then send it to Codex.

**Verification (debug):** `08a3412` (the commit before): 1672 passed / 0 failed / 9 ignored, fmt, clippy, B1-B3, fixture exit 0, `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261225-025639-023`). This commit: `axiom-runtime` lib tests 745 passed / 0 failed in four parts before the last self-review edits, after them the dialog, merge, localization and panel tests again; workspace clippy and fmt pass; 14 mutations (see PLAN). The full gate and smoke of this commit: next entry.

**Not verified:** a live window (real mouse, keyboard, input method); performance of the new panels; the long smokes since `37f52c4`.

**Next:** Codex round 24. Then the options dialogs of the create commands (`editor/options.rs`) and the viewport overlay. World, Input Map, Preferences and the Inspector wait for the Axiom UI upgrade (G-75, G-90).

## 2026-12-25 — Claude (Opus 5.6) — Codex round 22 fixes; Scene and Game toolbars in Axiom UI (branch `engine-separation`, local only, never pushed)

**Done:** round 22 (2 P0, 6 P1, 1 P2): all fixed, list in PLAN. The toolbars of the Scene and Game tabs are Axiom UI panels (`editor/view_bars.rs`). New gaps G-92 and G-93, both worked around. For panel authors: rows whose click opens a text field set `Rows::fields`; rows whose parts can change set `Rows::shape`; a panel that writes a whole document collects the edits of a frame into one write.

**Verification (debug):** `a469e3a` (the commit before): 1660 passed / 0 failed / 9 ignored, fmt, clippy, B1-B3, fixture exit 0, `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261225-020044-637`). This commit: `axiom-runtime` lib tests 733 passed / 0 failed in four parts, fmt and workspace clippy pass, 11 mutations (see PLAN). After that run one assertion was added to `a_narrow_tab_still_shows_a_locale`; it was run on its own. The full gate and smoke of this commit: next entry.

**Skipped until the Axiom UI upgrade:** World and Input Map (G-75), the Inspector (G-75, G-90).

**Not verified:** a live window (real mouse, keyboard, input method); performance of the new panels; the long smokes since `37f52c4`.

**Next:** Codex round 23. Then the dialogs and the viewport overlay, where nothing is missing; the rest waits for an Axiom UI with G-90 fixed.

## 2026-12-25 — Claude (Opus 5.6) — Codex round 21 fixes; Localization in Axiom UI (branch `engine-separation`, local only, never pushed)

**Done:** round 21 (0 P0, 8 P1, 1 P2): all P1 fixed, list in PLAN. The Localization tab is an Axiom UI panel. A new command that acts on the selection goes into `commands::SELECTION_COMMANDS` (a test names the ones that are missing).

**Verification (debug):** `76845b1` (the commit before): 1645 passed / 1 failed / 9 ignored (`ibl` round6_strict, known to fail under load; alone it passes), fmt, clippy, B1-B3, fixture exit 0, `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261225-003516-460`). This commit: `axiom-runtime` lib tests 721 passed / 0 failed in four parts, fmt and workspace clippy pass, 13 mutations (see PLAN). Its full gate and smoke: next entry.

**Open:** two picture tests failed once each in one run with four processes right after a build (`canvas_tests::the_timelines_are_drawn`: the colour of the tooltip's edge missing, seen once before; `the_vfx_curve_and_gradient_are_drawn`: no gradient). 44 more runs under the same load, 24 of them from new executables, did not repeat it. Cause unknown; the mutation script now keeps the pictures of each process.

**Not verified:** a live window (real mouse, keyboard, input method); performance of the new panels; the long smokes since `37f52c4`.

**Next:** Codex round 22. Then the World panel and the Scene and Game toolbars where nothing is missing; the Inspector and Input Map wait for the Axiom UI upgrade (G-90, G-75).

## 2026-12-24 — Claude (Opus 5.6) — Codex round 20 fixes; six list tabs in Axiom UI (branch `engine-separation`, local only, never pushed)

**Done:** round 20 (3 P0, 7 P1, 1 P2): 2 P0 and all P1 fixed, one P0 declined with its reason in PLAN. Changes, Proposals, History, Scenarios, Problems and AI / Protocol are Axiom UI panels (`editor/dock_lists.rs`). New gap G-91.

**Verification (debug):** `axiom-runtime` lib tests 707 passed / 0 failed / 8 ignored in four parts; workspace clippy and fmt pass; 12 mutations, all caught. The full gate and the smoke of this commit: next entry.

**Not verified:** a live window (real mouse, keyboard, input method); performance of the new panels; the long smokes since `37f52c4`.

**Next:** Codex round 21. Then Localization and Input Map; the Inspector waits for the Axiom UI upgrade (G-90, G-75).

## 2026-12-24 — Claude (Opus 5.6) — Line B+C merged, Codex round 19 fixes, Hierarchy in Axiom UI (branch `engine-separation`, local only, never pushed)

**Done:** Graphs, Animation, tween timeline, VFX, Shader and UI Editor bars merged (`1fe4e12`). Round 19 on that range (1 P0, 8 P1) fixed; list in PLAN. The Hierarchy is an Axiom UI panel (first step of M5). For panel authors: a panel whose buttons act on a selection calls `Panel::about` before `begin` and `Panel::drew` after `end`.

**Blocked:** the upgrade to Axiom UI `4f198e6` (`v0.11.0-m11b`): bound `visible`, `w`, `h` or `text` changed by `set_state` no longer lead to a new layout (G-90, row R1 in GAPS); 12 tests fail. The engine stays at `c2595a0`.

**Verification (debug):** `ac9890f`: 1633 passed / 0 failed / 9 ignored, fmt, clippy, B1-B3, fixture exit 0, `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261224-234240-448`). 21 mutations of the round 19 fixes, see PLAN. `2eb1f20` before it: 1615 passed, 1 failed (`agent_timeout_is_a_failed_task_and_never_a_zero_token_success`, a limit of 10 s of real time while three builds ran; alone it passes three times in 1.6 s).

**Not verified:** all of the new panels in a live window (real mouse, keyboard, input method); performance of the new panels; the long smokes (combat, duet, m2, effects) since `37f52c4`.

**Next:** Codex round 20 on `1fe4e12..`this commit. Then the Inspector (`form.rs`), which needs sliders that follow their value (G-75): waits for the Axiom UI upgrade.

## 2026-12-24 — Claude (Opus 5.6) — Line A+D merged; Codex round 18 fixes (branch `engine-separation`, local only, never pushed)

**Done:** Event Trace, Profiler, Build Game and Assets are Axiom UI panels (written by a subagent, merged as `45d380b`). Round 18 on that range: 1 P0 and 7 P1 fixed, the P2 to backlog (list in PLAN). New gaps G-89, G-100 to G-102.

**Verification (debug):** `45d380b`: full gate 1591 passed / 0 failed / 9 ignored, fmt, clippy, B1-B3, fixture exit 0, `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261224-204156-100`). The round 18 fixes on top: fmt and workspace clippy pass. Of the `axiom-runtime` lib tests one failed in the first run (`inspector_draft_survives_a_refused_write_until_it_commits`: the editor was dirty after the write), then all passed in a repeat, and that test passed 9 more times on the same executable: cause unknown, the assertion now prints the status. The other crates and the smoke are repeated with the Axiom UI upgrade that follows. Mutations: 10, all caught. Assets, Profiler and Build compared with their egui pictures (offscreen).

**Not verified:** the four panels in a live window; the toolbar keyboard in a live window; no performance measurement of the new panels.

**Next:** Axiom UI `e67b0e9` (tag `v0.11.0-m11`: G-71 to G-88): upgrade, accept each gap, remove the workarounds; then the M4 dock. Line B+C is merged in the commit after this one.

## 2026-12-24 — Claude (Opus 5.6) — Codex round 17 fixes (branch `engine-separation`, local only, never pushed)

**Done:** round 17 on M4b (0 P0, 9 P1, 1 P2), all fixed; list in PLAN. For panel authors: `PanelMenu` names its `panel` and its `items` are a function of the editor, asked again while the menu is open; `Row::id` is what `clicks()` reports (default: the row's number); `panel::typing(ctx)` replaces checks for a focused egui text field. New gap G-88 (menus have no keyboard).

**Verification (debug):** tests 1570 passed / 0 failed / 9 ignored; fmt, B1-B3 and the external plugin fixture exit 0; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261224-173629-562`). Clippy failed in that run on one long type in `panel.rs`; after giving it an alias fmt and clippy exit 0. The `editor::` tests were then run three times on the same executable: the first process ended without a result line (its output was filtered, no Windows error event, cause unknown; perhaps the access violation in `vulkan-1.dll` seen once before), the next two runs passed (285). The other tests and the smoke were not repeated after the alias. Mutations: 12, all caught (one only after a stronger test).

**Not verified:** the window's part of the toolbar keyboard (`App::bars_event`) has no automatic test and was not tried in a live window; real mouse and input method as before.

**Next:** both panel lines (`ui-line-ad`, `ui-line-bc`) merge this commit; when they report, merge them, full gate, Codex round 18. Then M5.

## 2026-12-24 — Claude (Opus 5.6) — M4b: Axiom UI panels, the Console first (branch `engine-separation`, local only, never pushed)

**Done:** `editor/panel.rs` (a panel is a session drawn into its own texture, shown by its egui tab; input comes through egui), `editor/rows.rs` (virtual list), menus of panels opened by the bars, the Console on top of them. Gaps G-84 to G-87.

**Verification (debug):** full gate 1560 passed / 0 failed / 9 ignored, fmt, clippy, B1-B3, fixture exit 0. After it only `rows.rs` changed (scrolled rows are kept): fmt, clippy, the 622 `axiom-runtime` lib tests and `scripts/m1-smoke-test.ps1` (`artifacts/m1-20261224-161140-501`) pass; the other crates' tests were not repeated. Mutations: 9, see PLAN. Screenshot of the running editor `target/ui-m3/console1.png`, panel pictures at 100% and 150% `target/ui-m3/panel1*.png`.

**Measured:** in PLAN. The 2 ms target is met for an unchanged list and for layout, not for a whole 1080p list scrolled every frame including drawing (2.4 ms median, debug; G-87).

**Not verified:** real mouse, keyboard and input method in a live window; a Console in a floating window; release numbers of the final code.

**Next:** two lines by subagents in their own worktrees (approved by the user): Trace/Profiler/Build/Assets, and Graphs/Timeline/Animation/VFX/Shader/UI Editor. Then Hierarchy/Inspector/form (M5). Codex round 17 on `37f52c4..`this commit.

## 2026-12-24 — Claude (Opus 5.6) — M4 step 3: the editor's bars in Axiom UI; Codex round 16 (branch `engine-separation`, local only, never pushed)

**Done:** menu row, toolbar and status bar are one Axiom UI session (`editor/bars.rs`); egui gets the space between them. Codex round 16 (0 P0, 6 P1, 1 P2): the P1 fixed with tests, the P2 no longer applies. The dock is skipped until Axiom UI has floating windows and tab titles (G-82, G-83).

**Verification (debug):** full gate: 1551 passed, 1 failed, 8 ignored; clippy failed; dependency boundary (B1-B3) and the external plugin fixture exit 0. The failure was the test helper clicking the scene name in the status bar instead of the one in the menu; clippy wanted `writeln!`. After both fixes fmt and clippy exit 0 and the 267 `editor::` tests pass; the rest was not repeated (one `write!` became `writeln!` outside the tests). `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261224-151528-572`). Screenshot `target/ui-m3/barsnew2.png` compared with the egui one: the logo (G-80) and the drop-down arrows (G-81) are missing. The combat, duet, m2 and effects smokes passed on the commit before this one (`37f52c4`), not on this one.

**Not verified:** a real mouse, keyboard, gamepad or touch on the bars; no mutations run on the new code; `scripts/m3-smoke-test.ps1` (needs PowerShell 7).

**Next:** M4b (panel host and Console, written in the worktree `.claude/worktrees/m4b`), then two lines of panels by subagents, as the user approved; Codex round 17.

## 2026-12-24 — Claude (Opus 5.6) — M4 step 2: `LegacyHud` deleted (branch `engine-separation`, local only, never pushed)

**Done:** the egui HUDs of the five gameplay plugins and of the name tags, `axiom_runtime::legacy_hud`, `RuntimeSystem::legacy_hud` and the plugins' egui dependency are gone (breaking, in CHANGELOG). When Axiom UI cannot draw the HUDs, the host shows the generic start/pause bar.

**Verification (debug):** tests 1545 passed / 0 failed / 7 ignored; fmt, clippy, dependency boundary (B1-B3) and the external plugin fixture exit 0; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261224-133626-119`). Three tests of the egui HUD were removed; what they guaranteed is tested in `plugin_hud.rs` now (a drag across the overview map enters nothing; a revision that arrives while a slider is held sends no edit).

**Not verified:** the fallback bar in a real window without the HUDs; the longer smokes (combat, duet, effects, m2) were not run on this commit.

**Next:** the editor chrome: menu row, toolbar and status bar as one Axiom UI session, with egui given the space between them; then the dock.

## 2026-12-24 — Claude (Opus 5.6) — Codex round 15 and M4 step 1: Axiom UI HUDs in the Game tab (branch `engine-separation`, local only, never pushed)

**Done:** round 15 (0 P0, 10 P1): 9 fixed, 1 to backlog (list in PLAN). M4 step 1: the editor's Game tab draws the Axiom UI HUDs in its rectangle, under the editor's own menus, with input in the area's coordinates (`HudPlace` in `app.rs`, `ui_host::viewport`).

**Verification (debug):** tests 1547 passed / 0 failed / 7 ignored, fmt, dependency boundary (B1-B3) and the external plugin fixture exit 0; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261224-124522-574`). Clippy failed in that run on one line of a new test; after the fix (test code only) clippy and fmt exit 0 and the 47 `content_hud` tests pass; the other checks were not repeated. Mutations: 17 in one build, switched by an environment variable (`target/ui-m3/mutx.cjs`): 16 caught (two only after a stronger test); the last, a press beside the Game tab reaching the HUD, changes nothing for HUDs that stay inside their area. Game tab screenshots inspected: RTS (against the egui version), Effects Atlas on a station, Axiom Town (`target/ui-m3/t-*.png`). `duet` smoke passed with a longer start-up timeout.

**Not verified:** a real mouse and keyboard in the Game tab (tests call the handlers); an editor menu opened over the HUD was not looked at; Enter on the paused FPS menu (no automatic test).

**Next:** delete `LegacyHud` and the plugins' egui HUDs, with the tests that use them; then the editor chrome.

## 2026-12-24 — Claude (Opus 5.6) — M3 slices 3–5: HUDs of FPS, rhythm, showcase and RTS (branch `engine-separation`, local only, never pushed)

**Done:** all gameplay plugins draw their HUD with Axiom UI outside the editor (`crates/plugins/*/src/hud.rs`); `Hud` got `menu`, `areas`/`area`, `frame` and slider values (PLAN, slices 3–5). The egui HUDs stay for the editor's Game tab until M4. New gaps G-72 to G-76, recorded and skipped as the user asked.

**Verification (debug):** gate 1544/0/7, fmt, clippy, B1–B3, fixture 10/10; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261224-112444-057`, no screenshot inspected). Mutations: 9 of 12 caught; of the other three, one led to a changed test (not rerun as a mutation), one is `forget` against `cancel` in `cover_plugin_huds` (no areas in that test's HUD), one only paints (checked on the screenshot). New and egui screenshots compared for all four (`target/ui-m3/s4*`, `s5*`). Bench numbers in PLAN.

**Slow machine:** `combat`, `duet`, `effects` and `m2` smokes ran into their timeouts: this MX150 needs about 190 ms per frame for a hidden window. The executable from before these slices is as slow (240 frames, twice each: RTS 50.1/48.9 s before, 42.6/45.0 s now; duet 45.6/48.3 s before, 47.3/46.4 s now). Rerun with longer timeouts: `combat`, `m2` (without the earlier milestones), `effects` (36 stations) and `duet` passed with the executable of `05f3a59`, assertions unchanged. `scripts/duet-smoke-test.ps1` could not read the exit code in PowerShell 5.1 (no `$process.Handle`); fixed.

**Not verified:** keyboard, gamepad, right click, wheel, drags, touch in a live window; `scripts/m3-smoke-test.ps1` (needs PowerShell 7). Codex round 15 covers the round 14 fix, slice 2, the `c2595a0` upgrade and these slices.

**Next:** M4, first step: the editor's Game tab draws the Axiom UI HUDs in its rectangle (`UiViewport` with origin and scissor, `size_px` = the whole target), then the egui HUDs go.

## 2026-12-24 — Claude (Opus 5.6) — M2 closed, M3 slice 2 (name tags), Axiom UI `c2595a0` (branch `engine-separation`, local only, never pushed)

**Done:** M2 closed by the user; `target/ui-m2/before/` deleted (screenshot kept as `target/ui-m2/after/start-egui.png`). `Hud::paint` + `axiom_runtime::marks` (`Painter`): what systems draw anew each frame, below all HUD documents, without input; name tags use it. Content and plugin HUDs share one `FontSystem`. Axiom UI pin `dbfb6be` → `c2595a0` (tag `v0.10.0-m10e`): G-67, G-68, G-69, G-70 accepted (GAPS); new G-71 (missing re-exports, worked around with a direct `axiom-ui-core` dependency).

**Verification (debug):** gate 1538/0/7, fmt, clippy, B1–B3, fixture 10/10; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261224-092201-539`, no screenshot inspected). After it only one test in `marks.rs` got more assertions: the marks tests, fmt and clippy rerun. Mutations: 8 run, 6 caught; of the other two, one is equivalent (fully faded tags are skipped twice) and one was a missing assertion, added and then caught, with one more on the fade. Screenshots compared: `target/ui-m3/s2-town-egui.png` / `s2-axiom-town.png`, `s2-action.png`, `u4-adv.png`.

**Not verified:** keyboard, gamepad, right click, wheel, touch in a live window. Not reviewed by Codex yet: the round 14 fix, slice 2 and this upgrade (review them with the next slice).

**Next:** M3 slice 3: the FPS HUD. Its egui HUD also replaces the host's bar and pause button (it returns `Some` without `draw_generic`, as showcase does), so the new HUD needs a way to say that; `bg=linear(90, ..)` gives the menu's shade; the host's FPS readout makes the HUD's own FPS number unnecessary. Then rhythm, showcase, RTS (minimap needs input).

**Gotchas:** two wgpu instances in one test can give devices that compare equal: use one device per test. After the intermediate build files are deleted a full debug build takes about 25 minutes.

## 2026-12-23 — Claude (Opus 5.6) — Axiom UI upgraded to `dbfb6be` (branch `engine-separation`, local only, never pushed)

**Done:** pin `282369f` → `dbfb6be` (tag `v0.10.0-m10d`); host uses the new status text, focus order, scroll-to-focus, slider step and stacking order; the page filter (G-59) and the fixed label widths (G-64) are gone. GAPS: the reported 11 items checked one by one; new G-67 (session buttons measured at 13 px, drawn at 14: "SAVE / 存檔" still wraps in ADV).

**Verification (debug):** gate 1524/0/7, fmt, clippy, B1–B3, fixture 10/10; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261223-224814-186`); screenshots of adv, axiom-town, rts, street, action inspected (`target/ui-m3/dbf/`); mutations 7/8 caught, the eighth was equivalent code, removed afterwards (then fmt, clippy and the content HUD tests rerun). Release bench: numbers in G-61.

**Not verified:** G-56 only read; `render_to_texture` (G-63) not used by the engine; keyboard, gamepad, right click, wheel, touch in a live window.

**Codex round 10** (1 P0, 7 P1, 1 P2): 6 P1 fixed with tests (mutations 9/10 caught, the tenth was redundant code, removed); recorded as Axiom UI gaps G-68 (panic in a very short `ScrollView`, no HUD uses one) and G-69; declined: Tab reaches a covered choice (same in egui). Gate (debug) 1528/0/7, fmt, clippy, B1–B3, fixture 10/10; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261224-011138-259`, no screenshot inspected).

**Codex round 11** (1 P0, 6 P1): all valid, all fixed with tests (list in PLAN); self-review added one more (a key right after a drag in the same frame). Mutations 10/10 caught (one only after a missing test was added). Gate (debug) 1529/0/7, fmt, clippy, B1–B3, fixture 10/10; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261224-021942-468`, no screenshot inspected). Keyboard paths are tested by calling the handlers, not in a live window.

**Codex round 12** (0 P0, 6 P1, 1 P2): 5 P1 fixed (list in PLAN), 1 P1 left to M4 (Tab does not reach egui's pause button in the shipped player; Esc resumes), P2 to backlog. Mutations 6/6 caught (one only after a missing assertion was added; after it only that test changed: fmt, clippy and the HUD tests rerun). Gate (debug) 1530/0/7, fmt, clippy, B1–B3, fixture 10/10; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261224-031124-436`, no screenshot inspected). Not tested automatically: the world check before a plugin is asked for its action.

**Codex round 13** (0 P0, 7 P1): 5 fixed with tests, 1 half ours (press ownership on a handler error; the rest is Axiom UI gap G-70), 1 to backlog (two sliders on one setting in one frame); list in PLAN. Mutations 6/6 caught. Gate (debug) 1533/0/7, fmt, clippy, B1–B3, fixture passed (a first run had 1 failure, `ibl::tests::round6_strict_headless_disabled_recovered_and_prewarm_isolation`; `ibl.rs` not changed, probably its process-wide 16-entry cache shared with parallel tests, cause not proven); `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261224-042047-242`, no screenshot inspected).

**Codex round 14** (0 P0, 5 P1; 1 reachable in shipped content): that one fixed with a test (a press held over a reload); 4 hypothetical ones to backlog (PLAN). Mutation 1/1 caught. Gate (debug) 1533/0/7, fmt, clippy, B1–B3, fixture passed (a first run failed: the runtime unit test process died with an access violation inside `vulkan-1.dll`, the system Vulkan loader, right after `hdr_build::tests::detached_post_worker_blocks_overlap_through_gpu_cleanup_and_complete_timeout_succeeds` failed; neither file changed, cause not found; log `target/ui-m3/gate14-crash.log`); `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261224-050055-932`, no screenshot inspected).

**Next:** done or moved to the entry above.

**Gotchas:** D: was completely full (0 GB); the gate failed at linking. `target/debug/incremental` alone held over 30 GB. Check free space before a gate. 2026-12-23: all intermediate build files deleted at the user's request (29 → 144 GB free); build with `CARGO_INCREMENTAL=0` to keep them small.

## 2026-12-23 — Claude (Opus 5.6) — Codex review round 9 and M3 slice 1: action HUD (branch `engine-separation`, local only, never pushed)

**Done:** round 9 (0 P0, 5 P1): fixed modifiers held before the window had focus, compact buttons clickable under a modal page, and `render_with_overlay` made `pub(crate)`; refuted: minimized redraw, and scrolled-out widgets taking clicks (the adapter never reports them; first "fixed" with clipping, removed after a test showed it did nothing). M3 slice 1: `axiom_runtime::plugin_hud` (trait `Hud`, `PluginHuds`), `RuntimeSystem::hud`, the action plugin's HUD in AUL. The egui `LegacyHud` stays beside it until M4 (editor Game tab). The user approved starting M3 before M2 closes.

**Verification (debug):** gate fmt, clippy, B1–B3 exit 0, fixture 10/10, tests 1519 passed / **1 failed** / 8 ignored: `bridge::tests::a_trickling_unterminated_request_cannot_hold_the_bridge` (shutdown waited 2.0 s, limit 1.5 s wall clock, machine under gate load; `bridge.rs` not changed; run alone 4 times: passes). Mutations: 10 of 10 caught (nine in an earlier run where another test also failed for its own reason; each of the nine was caught by a different test as well). `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261223-210755-985`, no screenshot inspected). Real executable: action HUD screenshots inspected (`target/ui-m3/action-axiom.png`), 13 attacks over loopback, `action-functional` scenario ok.

**Not verified:** keyboard, gamepad, right click, wheel, touch in a live window; `scripts/m3-smoke-test.ps1` (needs PowerShell 7, not installed); combat smoke. Not reviewed by Codex yet.

**Next:** Axiom UI `dbfb6be` (tag `v0.10.0-m10d`, announced by the user) — scripts `target/ui-m3/up1.cjs`, `up2.cjs`; then Codex round 10, ask the user to close M2, then M3 slice 2 (a backend-free interface for world-anchored marks first).

**Gotchas:** stopping `target/ui-m3/mut.cjs` leaves its current mutation in the source; run `target/ui-m3/chk.cjs` afterwards.

## 2026-12-23 — Claude (Opus 5.6) — Axiom UI upgraded to `282369f`, content HUD uses its new features (branch `engine-separation`, local only, never pushed)

**Done:** pin `e4077bd` → `282369f` (tag `v0.10.0-m10c`, `default-features = false`); `content_hud.rs` rewritten onto the adapter's session bar, marks, effects, scroll, safe inset, font measuring and hit targets; the G-34/G-38 host workarounds are gone; GAPS statuses updated, its top list now holds only what is missing (E1–E5). Test helper `writer_app` removes a stale `editor-prefs.json` (Windows reused a process id, which failed the gate once).

**Verification (debug):** gate `cargo test --workspace` 1509/0/7, clippy, B1–B3, fixture 10/10; after it only the test `a_long_line_takes_the_height_it_wraps_to` and formatting changed: fmt and clippy rerun, exit 0; `cargo test -p axiom-runtime` failed once in `bridge::tests::fragmented_tcp_request_and_atomic_round_trip` (file not changed here, panic message not kept, cause unknown) and passed completely on the next run (`target/ui-m2/rt9.log`). Mutations 11/11 caught (`measure` survived twice until that test compared the measured width). `scripts/m1-smoke-test.ps1` exit 0 (`artifacts/m1-20261223-095154-226`, `english.png` and `before-key.png` inspected). Release bench in PLAN and G-17/G-61.

**Not verified:** keyboard, gamepad, right click and wheel in a live window; the fade over the dev bar; touch. The round 8 fixes have not been reviewed by Codex.

**Codex round 8** (2 P0, 2 P1, 1 P2): fixed the render-only surface P0, the clipped fade + slide, the wheel units and Ctrl/Shift, and layout of a minimized window; mutations 4/4 caught. Skipped: G-62, a panic inside Axiom UI in a very low window (test written, `#[ignore]`). Gate 1511/0/8, fmt, clippy, B1–B3, fixture 10/10; `scripts/m1-smoke-test.ps1` exit 0 (`artifacts/m1-20261223-113436-504`, no screenshot inspected).

**Next:** G-62 (crash) and G-58 (bold text wraps: RTS "150" reads "15/0") wait for small Axiom UI fixes; then bump the pin again and ask the user to close M2 (then delete `target/ui-m2/before/`). M3 adopts `hit_test`, `encode_to_view`, `prepare` and shared fonts.

## 2026-12-22 — Claude (Opus 5.6) — Axiom UI M2: Codex review rounds 1–7 (branch `engine-separation`, local only, never pushed)

**Done:** round 1 fixes `7ca3283`; round 2 fixes `4a77c06`; round 3 fixes `fe197ea`; round 4 fixes `d25c10e`; round 5 fixes `49d2123`; round 6 fixes `db0d954`; round 7 fixes in the commit after it (details per finding in PLAN.md, new gaps G-54–G-57; G-57 is text drawn too low, seen in the round 6 smoke screenshot). Skipped under the record-and-skip rule: G-50, G-51, G-55, G-56, G-57. Touch stays in the M4 input backlog.

**Next:** the user decides whether M2 closes after round 7 (0 P0; the round 7 fixes have not been reviewed by Codex). On closing: record it in PLAN.md, delete `target/ui-m2/before/`, start M3 or bump Axiom UI when the user gives a commit.

**Verification (debug), round 7:** gate 1504/0/7, fmt, clippy, B1–B3, fixture 10/10; mutations 5/5 caught; `scripts/m1-smoke-test.ps1` exit 0 (`artifacts/m1-20261223-054530-480`, no screenshot inspected).

**Verification (debug), round 6:** gate 1504/0/7, fmt, clippy, B1–B3, fixture 10/10; mutations 3/3 caught; `scripts/m1-smoke-test.ps1` exit 0 (`artifacts/m1-20261223-043432-893`, `before-key.png` inspected). Not tested automatically: "egui actions first" in the frame loop.

**Verification (debug), round 5:** gate 1503/0/7, fmt, clippy, B1–B3, fixture 10/10; mutations 7/7 caught; `scripts/m1-smoke-test.ps1` exit 0 (`artifacts/m1-20261223-031205-090`).

**Verification (debug), round 4:** gate 1501/0/7, fmt, clippy, B1–B3, fixture 10/10; mutations 7/7 caught; `scripts/m1-smoke-test.ps1` passed (`artifacts/m1-20261223-015320-634`, `english.png` inspected). A first smoke run failed because it was started from Git Bash, where the console encoding is `shift_jis` and the script misreads the UTF-8 CLI output: start it from PowerShell with a UTF-8 console. The wiring in `window_event` (key given to the HUD before egui, `is_synthetic`) has no automated test, only the helper it calls.

**Verification (debug), round 3:** gate 1498/0/7, fmt, clippy, B1–B3, fixture 10/10; mutations 11/11 caught; `scripts/m1-smoke-test.ps1` exit 0 (`artifacts/m1-20261223-002655-982`, `arrival.png` inspected).

**Verification (debug), round 2:** gate 1495/0/7, fmt, clippy, B1–B3, fixture 10/10; 5 new tests, mutations 9/9 caught; `scripts/m1-smoke-test.ps1` exit 0 (`artifacts/m1-20261222-225819-626`); headless capture of a document that falls back to egui inspected.

**Not verified:** the headless panic of round 2 P0 did not reproduce here; a loopback screenshot that meets a failing HUD frame, right click / wheel / gamepad / keyboard focus in a live window, and touch hardware were not tried.

**Next:** Codex round 6; close M2 when only test-gap P1s remain (ask the user), then delete `target/ui-m2/before/`. The user is improving Axiom UI from the GAPS list.

## 2026-12-22 — Claude (Opus 5.6) — Axiom UI M2 slice 5 and the to-do list for Axiom UI (branch `engine-separation`, local only, never pushed)

**Done:** M1 smoke (A5) run on the Axiom UI HUD; `examples/content_hud_bench.rs` (CPU time and allocations of `ContentHud`); PLAN "M2 內容 HUD" entry; GAPS starts with a prioritized "待實作清單" with acceptance conditions (G-1…G-49; G-42…G-49 are editor needs found by reading Axiom UI `60d7866`, not hit yet).

**Verification:** debug gate 1481/0/7, fmt, clippy, B1–B3, fixture 10/10; `scripts/m1-smoke-test.ps1` exit 0 (`artifacts/m1-20261222-191325-787`), 4 screenshots inspected. Release bench numbers in G-17.

**User decision (2026-12-22):** the user improves Axiom UI first, from the GAPS list. When they give a commit: bump the pinned rev, check each item, remove the G-34/G-38 workarounds. Axiom UI `60d7866` is newer than our pin `e4077bd` but does not change the adapter or the wgpu renderer.

**Next:** Codex review of M2 (`a40ed27..HEAD`, gpt-6.2-sol high), fix, close M2, delete `target/ui-m2/before/`. Known open: wrapped text overlaps (G-41, English ADV), RTS regions (G-40), number roll shows the final value (G-21), FPS readout position (moved to M3: every corner already holds a HUD).

## 2026-12-22 — Claude (Opus 5.5) — Axiom UI M2 slices 1–4: content HUD drawn by Axiom UI (branch `engine-separation`, local only, never pushed)

**Done:** `e64e0ac` slices 1–3 (`crates/axiom-runtime/src/content_hud.rs`: `ui.document` HUD lowered by the adapter and drawn by Axiom UI; host-side clicks, sliders, session controls, default prompt, images, modal keyboard focus). `15aaf34` slice 4: `observe.ui_layout` matches the egui HUD (scale in window px, region-only docs, `top_right` session region, no `document` region), empty root panels hidden, pages under the top modal hidden, HUD laid out below the dev bar (`UiState::hud_top`). Axiom UI is a git dependency pinned to `e4077bdb…`. GAPS now G-1…G-40. Work notes: `target/ui-m2/m2.rigor.md` (not committed).

**Verification (debug):** gate 1479/0/7, fmt, clippy, B1–B3, fixture 10/10; A4 parity test `crates/axiom-runtime/tests/content_hud_layout.rs`; mutations slice 3 11/11, slice 4 11/11; live: ADV ending/save/load/locale, town settings slider drag, town dev Play below the bar (`target/ui-m2/after/s4_town.png`).

**User decisions:** G-21 effects and G-40 region layout: degrade + record. **New rule (2026-12-22): anything Axiom UI cannot do is recorded in GAPS and skipped, no host emulation; the user will improve Axiom UI and ask us to come back.** G-34/G-38 host workarounds predate the rule and are marked "已繞過(待 Axiom UI 後移除)".

**Next:** slice 5 (headless captures, `scripts/m1-smoke-test.ps1` A5, release measurement of HUD prepare/render cost and the per-frame snapshot allocation), then Codex review (gpt-6.2-sol high), PLAN 修訂補記, close M2. Known open: RTS/street regions are 280 px columns (G-40, `s4_rts.png`); FPS readout overlaps the dev bar and HUD title; unproven early drag failures in the first live run (suspected posted-input artefact).

**Gotchas:** `m2_live.ps1 -Phase start` never returns when its output is piped: run it in the background with output to /dev/null. The egui baseline exe is `target/ui-m2/before/axiom.exe` (delete when M2 closes). Compact chrome (street, rts) has no top bar, so `hud_top` is 0 there.

## 2026-12-20 — Claude (Opus 5.5) — Axiom UI M1 closed: Codex rounds 9–15 (branch `engine-separation`, local only, never pushed)

**Done:** owner freed drive C:, which unblocked the gate (the hanging `vram` test was the full disk; it passes now). Codex rounds 9–15 handled in `ba20b63` (r9: an egui window under the readout takes the press; `UiHost::render` reads size/format from the target), `b981097` (r10: `UiHost::draws_on` — 8-bit RGBA/BGRA only, readout created only on such a surface; G-19), `e0e1dbf` (r11: no mipmapped targets; device bound only after the checks), `33849cf` (r12: layered/MSAA refusals; startup font loading measured 3.2–7.0 ms debug instead of moved, G-20), `58031a0` (r13), `e2abd75` (r14: 2× draw), `4f37b77` (r15 + **M1 closed by owner decision**: rounds 10–15 had no P0, only test-gap P1s, all fixed). Backlog: M2 (readout overlaps content HUD and the dev status strip), M4 (pointer edges, overlay error before egui texture frees, egui/Axiom UI stacking order).

**Verification (debug):** at `4f37b77`: fmt, clippy `-D warnings`, `cargo test --workspace` 1462/0/7 (`target/ui-m1/test-m1p.log`), boundary B1–B3 exit 0, fixture 10/10. GPU test `draws_over_the_target_at_its_size_and_refuses_targets_it_cannot_draw_on` reads back pixels (readout drawn, rest of frame kept, label changes on click, 2×, BGRA sRGB, second device). Every fix mutation-checked (17 mutations, all killed). Live FPS Play after each round: click shows frame time, second click hides it (`target/ui-m1/r9_click1.png`/`r9_click2.png`).

**Not verified / open:** non-standard Windows font scan time (G-20); renderer submission order only verified live (needs a window); `file:///D:/Axiom_UI` dependency URL still must change before any push (owner decision). **Next:** M2 — content HUD through Axiom UI (see PLAN.md).

**Gotchas:** with the game window in the foreground, posted clicks need move+down+move+up posted back to back (`m1_post2.ps1`), and a second click on the same pixel after a CursorLeft sends no `CursorMoved` (winit) — click an adjacent pixel. egui's `InteractionSnapshot::hovered` contains hover-only background widgets; use `layer_id_at` order to ask "is an egui window here". On Windows a file copy keeps its mtime, so restoring a mutated source by copy can make cargo skip the rebuild — restore by rewriting the file. PowerShell 5.1 reads .ps1 files as ANSI: keep scripts ASCII. The machine sleeping stalls background runs (timestamps jump).

## 2026-12-19 — Claude (Opus 5.5) — Axiom UI migration M1 (walking skeleton) + Codex review rounds 1–8 (branch `engine-separation`, local only, never pushed)

**Done:** owner approved the plan at GATE 5 ("ok"). M1 `8628ca5`: `axiom_runtime::ui_host::UiHost` (one Axiom UI session, AUL FPS readout top-left of development Play windows only — not editor, shipped player or headless captures; click toggles frame time), drawn by `Renderer::render_with_overlay` after the egui pass (Axiom UI submits its own command buffer, read-backs moved to a new encoder), `axiom-ui` pinned `git = "file:///D:/Axiom_UI", rev = "e4077bd"`, AGENTS.md egui rule rewritten. Codex review fixes: `cee8ac7` (r1), `22beaef` (r2: release ownership vs gesture split), `6498e86` (r3), `534f8c2` (r4), `b80548f` (r5: touch routing removed — out of M1 scope), `9eec6ee` (r6), `e9ae4a0` (r7: `Renderer::render` signature kept; owner decision: pointer-edge cases → M4 input-routing backlog), `5d54ab4` (r8: host bound to one wgpu device). Gaps G-14..G-18 added to GAPS.md; every round recorded in PLAN.md "修訂補記".

**Verification (debug):** last complete gate `e9ae4a0`: fmt, clippy `-D warnings` clean, `cargo test --workspace` 1461/0/7 (`target/ui-m1/test-m1h.log`), boundary B1–B3 exit 0, fixture 10/10. Each review fix mutation-checked. Live FPS window on an isolated QA DB (`target/ui-m1/*.png`): readout drawn over the scene, posted clicks toggle it, posted Enter still starts the game through egui (A/B with and without the overlay on the same binary). Readout accuracy cross-checked with `observe` `metrics.frame` (~6–8 FPS while the window is in the background; swapchain acquire waits ~245 ms).

**Not verified / open:** (1) **Drive C: is full (0 GB free)** — not caused by this session (Claude temp 26 MB); with C: full, `vram::tests::a_buffer_this_process_allocates_shows_in_the_reading` hangs (also alone), so the `5d54ab4` workspace gate did not complete (fmt/clippy and the 16 overlay tests pass). Owner must free C:, then rerun the gate and Codex round 9 (prompt: scratchpad `codex-m1-prompt8.md` with `5d54ab4` added). M1 review is not formally converged until a round has no P0/P1. (2) The `file:///D:/Axiom_UI` dependency URL builds only on this machine — CI would fail; owner decision before any push. (3) No in-engine overlay cost measurement (S1 standalone p50 0.54 ms). (4) Readout overlaps the content HUD title in play (fix with M2). **Next:** free C:, rerun gate + Codex round 9; then M2 (content HUD via Axiom UI).

**Gotchas:** `bash` invoked from PowerShell is WSL, not Git Bash — mutation edits silently did not apply; use node scripts. Posted Win32 mouse clicks (`PostMessage`) reach winit but egui's title buttons ignore them; Enter works; the overlay chip works. `SetCursorPos`/`SetForegroundWindow` from a background PowerShell are DPI-virtualised and refused. `rpc` reads its request from a file, and `screenshot` never overwrites an existing path. Pointer-routing review rounds kept finding rarer edges after each fix (touch, multi-mouse, re-entry) — ask the owner for scope early.

## 2026-12-18 — Claude (Opus 5.5) — engine separation: Codex review rounds 7–23, converged (branch `engine-separation`, local only, never pushed)

**Done:** Codex review (gpt-6.2-sol high) rounds 7–22 fixed; round 23 found no P0/P1 (converged, `9e88eb9`). UI migration plan, spikes and gap log committed earlier in `9f80caf` (`docs/plans/axiom-ui-migration/PLAN.md`, `GAPS.md`); migration itself (M1+) NOT started. Main design results, all in PROGRESS.md "Codex review": (1) `WorldRuntime`'s state is private (user decision, round 15, breaking SDK): read with `state()`, change with `edit_state(arg, fn)` (fn pointer + `'static` arg) or the wrappers `spawn`/`despawn`/`apply_structure`/`set_position`/`extension_mut`/`with_extension`; compile_fail doctests on `RuntimeState` pin it; the rounds 11–14 replacement-detection layer was removed. (2) `with_extension` returns the loan on unwind (drop guard). (3) A structural batch that unwinds poisons the state (`RuntimeState::poisoned`), refused at validate (build/reload/restore/assert_valid), every tick phase, each event consumer, batch exit, `command`/`single`/`queue_call`/`screen_pointer`. (4) User decision round 19: a plugin that catches an engine panic inside a callback and continues is unsupported (contract on `RuntimeState`, AGENTS.md, CHANGELOG; 5 findings in backlog).

**Verification (debug):** final gate `723e6a0`: fmt, clippy `-D warnings` clean, `cargo test --workspace` 1445/0/7 (`target/engine-sep/review/test-r22.log`); dependency-boundary closures (runtime/core, player/neutral, player-rts) exit 0; external fixture 10/10. Every fix mutation-checked (revert → named test fails); survivors are listed per round in PROGRESS with the reason.

**Not verified / open:** a flaky pre-existing IBL test (`round6_strict_headless_disabled_recovered_and_prewarm_isolation`, process-global counter) failed once in round 18 and passed 5/5 alone — in backlog. CONFORMANCE items from the previous entry (DEP-01/07, EXT-01/DOC-01, REG-01, LIFE-02/SAVE-02) unchanged. **Next:** owner reviews the Axiom UI migration plan (GATE 5) before M1; M1 updates AGENTS.md's egui rule (the owner chose full replacement; gaps are recorded only, `D:\Axiom_UI` is not modified).

**Gotchas:** rustfmt reflows `ensure!(...)` onto several lines — mutation anchors written before `cargo fmt` silently fail to apply (the runner reported SURVIVED with an "anchor" error; read the output, not just the verdict). PowerShell needs `@(,@(...))` for a one-element array of arrays. Template literals in node doc scripts break on unescaped backticks — run `node --check` first. Each "add a check at one more callback" round produced a new finding at the next callback; ask the owner for a scope decision instead of chasing (rounds 11–14, 18–19).

## 2026-12-18 — Claude (Opus 5.5) — engine/gameplay separation M4–M6 + Codex review rounds 1–6 (branch `engine-separation`, local only, never pushed)

**Done:** M4 `f5ee2de`/`1dd992c` (despawn/`apply_structure`, slot reuse with generations, `SlotTracker`, versioned extension checkpoints). M5 `ad93ad7`/`402ffb5` (`LegacyHud` egui adapter, `axiom-player` lib-only, `axiom-player-official`/`-neutral`). M6 `77c2955` (`axiom-player-rts` single-genre player, neutral/partial composition tests, external fixture hot reload, CI dependency-boundary + fixture steps, visual/perf regression evidence). Codex review (gpt-6.2-sol high) rounds 1–5 fixed in `c4ef9be`, `396b473`, `d95bbf7`, `6f5d08c`, `ef7fea9`; round 6 found no P0/P1 (converged). Each round's findings, fixes and mutation checks: PROGRESS.md "Codex review". New API: `--seed-pack` (launchers use it), `axiom_runtime::run_lazy`, `ExtensionSpec::missing`, `axiom_core::health::OWNER`. Open items: `docs/reviews/engine-gaps-backlog.md` "Engine/gameplay separation".

**Verification (debug unless noted):** final gate `ef7fea9`: fmt, clippy `-D warnings` clean, `cargo test --workspace` 1408/0/7 (`target/engine-sep/review/test-r5.log`); external fixture 10/10 (`d95bbf7`); runtime/core closure exit 0. Every review fix mutation-checked (revert → its test fails). GUI `play --seed-pack` on isolated DBs incl. `:memory:` (screenshots inspected, `target/engine-sep/review/seed-gui`). M6: M0/QA/M1 smoke PASS, player-composition smoke PASS, 13 visual diffs within tolerance vs M0, effects 36 stations bit-identical vs M0 exe, PERF-01 release A/B worst step ×1.042.

**Not verified / open:** CONFORMANCE ALL-01 FAIL: DEP-01/DEP-07 FAIL (editor still inside `axiom-runtime`; needs play-host/editor-host split), EXT-01/DOC-01 BLOCKED (CI never ran on GitHub — branch is local), REG-01 BLOCKED (combat/effects smoke 60 s exit wait fails for the M0 exe too; owner must approve baseline or budget), LIFE-02/SAVE-02 P1 FAIL (component insert/remove/reparent; persistent runtime entities). One pre-existing P1 deliberately left open (background reload: authored ID colliding with a respawned runtime entity; the fix attempt regressed and was reverted). M7 not started. Private `game-plugin` breaks on next tag — migration in CHANGELOG; do not edit that repo. **Next:** owner decisions on REG-01 budget and on pushing (CI); then DEP-07 editor split, M7 docs/CI.

**Gotchas:** mutation tool must restore from a backup copy, not by reverse replacement (reverse anchors can be non-unique — 6 files were left mutated once and repaired by hand). Fixes that add new mechanisms (stale-build rebuild loop) produced more review findings than they closed — prefer reverting and backlogging a narrow pre-existing case. In this bash, a `node -e '...'` body breaks on any apostrophe — write a script file. Untracked lotus files (`content/lotus-spa/`, `docs/lotus-*`, `scripts/lotus-*`, `Play Lotus Spa.cmd`, `examples/lotus-spa.scenario.json`) belong to someone else: never stage them.

## 2026-12-17 — Claude (Opus 5.5) — engine/gameplay separation M3 (branch `engine-separation`, local only)

**Done:** M3a `8f731cc` (generic tick hooks `world_ready`/`begin_tick`/`resolve_tick`/`commit_tick`, named runtime extensions `axiom_runtime::extension`, combat hooks removed). M3b `5360019` (+ results `49128e4`): FPS/RTS/Action/Combat moved to `crates/plugins/{fps,rts,action,combat}` with `git mv`; shared combat state in the pure crate `axiom_combat::session`; `axiom-runtime` depends on no genre crate (dep-closure forbid check). `1ac34be` fixes `scripts/smoke-test.ps1` (needs `--pack content/fps` since the M2 neutral CLI default; m0/m1 smoke were broken since M2). M3c `50e1efa` (+ `6359114`): health owned by new `crates/plugins/stats` (`axiom.stats`), `axiom_core::health` (Health, HealthColumn, register), `Registry::core()` without `core.health`, `RuntimeState.health`/`set_health`/`CompiledEntity.health` removed, checkpoint `extensions` map (save_version stays 1, legacy per-entity health read), extension transfer now runs before the systems' transfer, `ExtensionCreate` takes `&RuntimeState`, `ExtensionCheckpoint::Saved`. COM-03 rollback test `9db4f91`, CSV `7429e8a`. All M3 CONFORMANCE rows PASS; AGENTS.md and CHANGELOG (unreleased M3) updated.

**Verification (debug):** M3c gate: fmt, clippy `-D warnings` clean; `cargo test --workspace` 112 results 1364/0/7 (doctests included); golden 21 cases 0 differences vs M0 (`target/engine-sep/m3/golden-c`); M1 smoke PASS (incl. M0, FPS live bridge); external fixture 7/7 (9.7 min incremental). M3b: 1359/0/7, doctests rerun clean on the M3b tree, golden 0 diff, M1 smoke PASS.

**Not verified / open:** `scripts/combat-smoke-test.ps1` fails only its last step (1200-frame live capture must exit within 60 s) — the m4 scene renders ~6 frames/s in this session and the M3a exe fails identically (3 runs), so environmental; all functional assertions pass. It passed on M3a at 23:56 (`artifacts/combat-20261216-235655-995`). Effects smoke not rerun in M3. One editor dock unit test (`app::tests::a_refused_editor_view_request_switches_no_dock_and_starts_no_play`) failed once in a full run and passed on rerun (flaky, not investigated). **Next:** M4 (LIFE-01..03, SAVE-01..04), then M5 (editor/tools split, DEP-07, AI-02..04, UI-01/02, PKG-03), M6 (external games, REG/PERF), M7 (docs/CI), then Codex review (`codex exec -m gpt-6.2-sol -c model_reasoning_effort="high"`). Private `game-plugin` breaks on next tag (combat hooks, installed_registry, health) — migration in CHANGELOG; do not edit that repo.

**Gotchas:** `cargo test` compiles doctests from the working tree at the very end — never edit sources while a gate runs (M3b doctests picked up half-done M3c edits). Smoke scripts use `target/debug/axiom.exe` (built by `cargo test`) and check its hash. Hot-reload order matters: extension state must move before systems' `transfer` (controllers write health during transfer; the other order double-applied the authored delta, caught by `shared_combat`). Tests that use `core.health` with `Registry::core()` now need `axiom_core::health::register`. Package locks need a 16-hex fingerprint and registry `event_consumers` for native consumers. Plugin sources compiled in runtime `test_support` cannot depend on another plugin crate (type identity of `axiom_runtime` differs) — use pure crates (`axiom_core::health`, `axiom_combat::session`).

## 2026-12-16 — Claude (Opus 5.5) — engine/gameplay separation M0–M2 (branch `engine-separation`, local only)

**Done:** spec copied to `docs/plans/engine-separation/` (SPECIFICATION, CONFORMANCE.csv, AGENT_TASK, README); per-milestone record in `PROGRESS.md`; M0 inventory and ADRs in `M0-BASELINE.md`. Commits: M0 `02988a4` (baseline, tools: `scripts/dep-closure.cjs`, `engine-sep-golden.ps1` + `-diff.cjs`, `conformance-set.cjs`; AGENTS.md boundary section), M1 `484da98` (base/standard registries, `Plugin::version/requires`, atomic `try_add`, `discover plugins`, external fixture `fixtures/external-plugin`), M2 `7acb0cd` (rhythm/showcase → `crates/plugins/*`, `axiom-official` composition crate replaces `axiom_runtime::installed_registry`, `axiom-devtools` for animation_demo/benchmark/rts_stress, neutral CLI default, `game.json` content-resolved plugins + `plugin_versions`).

**Verification (debug):** M2: fmt, clippy `-D warnings` clean; `cargo test --workspace` 100 binaries 1349/0/7; fixture 7/7 (29 min build, own target 1.9 GB under `fixtures/external-plugin/target`, gitignored); golden 21/21 identical to M0 (`target/engine-sep/m0/golden` vs `m2/golden`); CLI smoke on isolated DBs; effects smoke PASS.

**Not verified / open:** effects smoke failed twice on the first M2 runs (final `play --smoke-frames 900` helper did not exit in 60 s, empty logs), then 7 M2 + 4 M0 interleaved runs passed — cause unknown, see PROGRESS M2. Private `game-plugin` will break on the next tag (uses `installed_registry`, combat hooks) — CHANGELOG must carry the migration; do not edit that repo. **Next:** M3 — generic tick hooks + extension slot (ADR-SEP-03) replacing `combat_*` hooks, move combat/fps/rts/action into plugin crates, Health decoupling (ADR-SEP-04) with golden equivalence; Action also reads private `RuntimeState.animation_cues` (use the public animation services as rhythm now does). Then M4–M7 per SPECIFICATION.

**Gotchas:** genre modules are not all public-API-only (rhythm used `animation_cues`; found only when the crate split failed to compile). Runtime unit tests use official content: `#[cfg(test)] test_support` in `axiom-runtime/src/lib.rs` compiles plugin sources via `#[path]` (keep the `use` above the test module or clippy fails `items_after_test_module`). PowerShell 5.1 `Set-Content -Encoding utf8`/`Tee-Object` add a BOM; no `python` on PATH — use node. Batch launchers: keep `rem` lines with parentheses out of `( … )` blocks; dry-run them with echo stubs.

## 2026-12-11 — Claude (Opus 5.5) — plugin SDK M5: public history, tags, upgrade rehearsal (plan complete)

**Done:** `plugin-sdk` rewritten to `plugin-sdk-public` (plan doc removed from history, private names neutralised, empty commits pruned) + `CHANGELOG.md`; `main` fast-forwarded to `93502d8` and pushed with tags `plugin-sdk-m5` (`d35ebb6`) and `plugin-sdk-m5.1` (`93502d8`). Private branches archived as git bundles outside the repo and deleted; stage branches and worktrees removed. The private game plugin now depends on the GitHub tag.

**Verification (release):** plugin built from the local tag (15.6 min), packaged player ran 600 frames (screenshot inspected), plugin scenarios pass with the same state hashes; tag bump m5 → m5.1 changed only the tag (rebuild 13.1 min, checkpoint scenario 17/17, same hash); rebuild from the GitHub URL 31.4 min at `-j2`, same result. Bundles pass `git bundle verify`.

**Not verified / open:** nothing re-run on `main` after the rewrite beyond the plugin build (tree equals the gated `plugin-sdk` except docs and one test comment). Engine-side P2s from M3a/M4b are recorded in the private plan; move them to `docs/reviews/engine-gaps-backlog.md` when picked up. Local branch `plugin-sdk` kept until the owner approves deletion (bundle exists).

**Gotchas:** `git filter-branch --tree-filter` needs `-c core.autocrlf=false` or every file shows as changed; run a second `--prune-empty` pass. Every engine crate recompiles on a tag bump (~13 min release).

## 2026-12-07 — Claude (Opus 5.5) — plugin SDK (plan kept in the private game repo): M1 walking skeleton on branch `plugin-m1-skeleton`

**Done:** registry records plugin ids; `RuntimeState::play_animation` / `animation_clips` / `animation_finished` service; `axiom-player` is a lib with `main_with`; `game.json` `plugins` + player refuses a game whose plugins it lacks; `package --player` and the default `<exe>-player.exe` lookup, also used by the editor Build Game. Private `game-plugin` crate (outside this repo) builds against the engine by path, runs its `patrol.step` system in `play` and in the packaged exe. M0 triage and M3a items are run by Codex in separate worktrees/branches (`plugin-m3a-*`).

**Verification (debug):** fmt + clippy `-D warnings` clean; `cargo test --workspace` 1240 / 0 / 7. External crate first build 22 min at `-j4`, 2.23 GB target. Plugin metrics `patrol: plays 1, play_errors []` in `play` and in the packaged exe, screenshot shows the entity moving; generic player refuses the plugin game with the `--player` hint.

**Not verified / open:** git-tag dependency (M5); the skeleton does not drive `axiom_action::Simulation` (needs M2/M4 services); not reviewed by Codex yet (Codex usage limit hit 2026-12-07 01:23, resets 04:36). M3a item 1/2 have P1 fix prompts queued in the session scratchpad; item 3 is half done and uncommitted in `D:\rust_learn_m3a3`.

**Gotchas:** Codex cannot take the worktree index lock: it writes commits with `git commit-tree`; move the branch with `git update-ref` then `git reset -q`. Keep at most two cargo builds (each worktree has its own target, ~7 GB).

## 2026-12-06 — Claude (Opus 5.5) — engine gaps E3 M5: Blender Cycles bake script, dorm A/B, release timing

**Done (uncommitted; engine code unchanged except the `discover lightmaps` step-1 text in `axiom-core/src/lightmap.rs`):** external `D:\ref\scripts\bake_lightmap.py` (Blender 5.2.2 headless, JSON config): world matrices and custom normals baked into vertices (inverse-transpose), box cut keeps outside faces as occluders (normals carried through the cut as a corner attribute), UV map 2 via Smart UV + Pack, Cycles lights calibrated to Axiom units (point at `d_ref`, sun `π·I`, sun rotation `AXES @ q`), two Diffuse passes summed (INDIRECT all lamps + DIRECT lamps off), own RGBE `.hdr` writer + read-back (Blender `Image.save()` sRGB-encodes HDR), GLB TEXCOORD check, staged outputs + journaled publish with automatic recovery, one bake per user (OS lock in `%LOCALAPPDATA%\axiom\bake_lightmap`). `D:\ref\lightmap_ab\dorm_f4`: `make_pack.js`, `ab.sh screens|perf|pairs` (isolated DBs, size + binding checks), `tools/`, `results/`. Docs: `docs/lightmaps.zh-TW.md` Blender section rewritten as measured; plan M5 record; backlog rows (falloff mismatch, UV island seams, CPU cache retention, `AXIOM_WINDOW_SIZE=1280x720` ignored).

**Verification:** dorm F4 bake 5 m 20 s (1024², 512 spp CPU), 31/31 TEXCOORD_1, HDR round-trip 0.39 %. A/B (debug, 1920×1080) inspected: ceiling brighter, contact darkening under furniture, mean 5.88/255; B bound 1, unused {}. Release timing (MX150) two sessions with opposite signs (−0.36 ms vs +4.0 ms paired median, drift 13→176 ms): **not measurable, no claim**. Script: fault injection (kill in staging / backup / place / cleanup, rollback-then-kill, first bake), real second process holding the lock, junction retarget, hard-link aliases, sheared parents (0.0 vs 0.41 m), custom normals (2e-5 vs 0.32/0.86), cut normals (0° vs 51°). `axiom-core`: fmt, clippy `-D warnings`, core tests green; `discover lightmaps` shows the new step. Codex R1–R10: every P0/P1 fixed; R10 had 0 P0 / 5 P1 (all fixed, adversarial path/link corner cases) — loop stopped there; user closed M5 without R11.

**Not verified / open:** steady-state GPU cost of sampling (MX150 drift dominates; only final-frame binding checked); game itself cannot use the atlas (the game's architecture asset is an `animation.player` asset). **Next:** E3 close-out (all milestones M1–M5 done); remaining items live in `docs/reviews/engine-gaps-backlog.md`. Still nothing committed — split engine vs private game WIP before any commit.

**Gotchas:** in this bash, heredocs and `node -e` collapse `\\` and backticks — edit files with Edit/Write or forward slashes. Blender glTF exporter appends `.glb` to names without it. `bmesh.ops.bisect_plane` interpolates the encoded custom-normal layer wrongly; carry normals in a generic corner attribute. `AXIOM_WINDOW_SIZE` must be checked against the reported `observation.display.size`. `--screenshot X.png` writes an `X.json` sidecar — don't redirect stdout to the same name.

## 2026-12-06 — Claude (Opus 5.5) — engine gaps E3 M4: lightmap discoverability, defaults, docs, parity

**Done (uncommitted on main, rigorous-change):** `discover lightmaps` (`lightmap::topic()`, registered in `registry.rs`): Unity mapping, steps, semantics, observe, 8 unused reasons, budget, errors, hot reload. `discover unity_mapping`: Baked Lightmap row supported; Light Probe row `not_supported_yet` + workaround. `ops::default_value`: `render.lightmaps` = `{"maps":{}}`; `render.lightmap` = first (alphabetical) map with a string path, `[1,1,0,0]`, 1; else `no_default`. New `docs/lightmaps.zh-TW.md`; parity table row. Tests: `lightmap::tests::default_names_the_first_declared_map_and_discovery_lists_the_workflow`, `tests/ops.rs::lightmap_add_defaults_to_the_first_declared_atlas`, `parity::lightmap_component_and_field_edits_match_acl`. Record: `docs/plan-engine-gaps-e3.zh-TW.md` M4.

**Verification (debug, MX150, scratchpad `e3\m4\acc`):** fmt check + clippy `-D warnings` clean; `cargo test --workspace` 86 binaries, 0 failed, 7 ignored. Acceptance: fresh package → `--pack` init → ACL (`create empty`, `add render.geometry`, `add render.lightmap` with no JSON, directional light, camera) → `play --smoke-frames 30 --screenshot`: bound 1, unused {}, atlas visible; `intensity 0` A/B removes the indirect term (inspected). Export → package refused with absolute path; relative path restored → package OK. Codex R1 7 P1 (docs/topic accuracy) + 5 P2 all fixed; R2 0 P0 / 0 P1 (4 text fixes, 1 to backlog).

**Not verified / open:** Blender bake section is a guide only (M5). Backlog: `export` writes absolute verified paths (E1-wide); Inspector draws only stored keys. **Next:** E3 M5 (Blender bake script, private game dorm A/B, release frame-time A/B). Still nothing committed — split engine vs private game WIP before any commit.

**Gotchas:** `play --pack` / `editor --pack` replace the DB world (`replace_world`) — initialize with `--pack` once (e.g. `query`), then edit/play without it. `create cube` cannot take a lightmap; use `create empty` + `add render.geometry` (default sphere). `Registry::core()` lacks `render.geometry` (runtime-registered), so committed lightmap owners need runtime tests. Select-String "FAILED" is case-insensitive and also matches "0 failed".

## 2026-12-06 — Claude (Opus 5.5) — engine gaps E3 M3: lightmap loading ownership, fallback, hot reload, packaging

**Done (uncommitted on main, rigorous-change):** renderer requests atlas decodes itself (`IblGpu::request_atlas`, E1 bounded loader) instead of relying on world-build prewarm + the 16-entry cache; uploaded atlases survive cache eviction, re-requested only on a newer publish (`LightmapAtlas.token`) or a recorded failure; decode failure releases the upload (fallback to ambient). New `failed` reason, `metrics.lightmaps.unused.*.map` / `.error`. `reset_keeping_images` (non-IBL frames used to wipe failures and re-decode every frame). Strict headless: revalidation keeps only atlas decodes (`HeadlessImages`), validation reuses that read, `render_lightmap_not_ready` at `/resources/render.lightmaps/maps/<id>/path` (`RenderFrame.lightmap_ptrs`). Probe scene signature folds sampled atlases (`with_lightmap_atlases`, strict frames use revalidated ones). Watcher + manual reload mark deleted/unreadable env images unavailable (`mark_env_image_unavailable`; also changes sky/probe behaviour: fall back instead of stale decode). `packaging::resolved_files` lists `render.lightmaps`. Record: `docs/plan-engine-gaps-e3.zh-TW.md` M3; deferred: `docs/reviews/engine-gaps-backlog.md`.

**Verification (debug, MX150, scratchpad `e3\m3*`):** fmt + clippy `-D warnings` clean; `cargo test --workspace` 86 binaries 1233 / 0 / 7. Live `play --watch` with OnChange probe: swap → re-upload + re-bake, broken → `failed` + fallback (decode logged once), repair pixel-identical (HUD only), delete → failed, restore → bound, `bake_probes` keeps atlas; manual `reload_assets` without watch same for delete/restore; strict broken atlas → typed error, no PNG; packaged game binds atlas; reopen DB and undo bind. Regression captures render/shader/style/lightmap labs inspected. Codex R1 1 P0 + 4 P1, R2 3 P1, R3 1 P1 (all fixed), R4 0 P0 / 0 P1.

**Not verified / open:** no frame-time distribution measurement during failures (observe has only `last_slow`); probe signature lags one frame interactively; backlog P2s (strict resize admission order, capture-time pixel retention before size guard, shared atlas/sky double read, cancelled reload marking, `render.mesh_library` reported unreferenced by `package`). **Next:** E3 M4 (discover unity_mapping, `docs/lightmaps.zh-TW.md`, inspector/parity), then M5 (Blender + release A/B). Still nothing committed — split engine vs private game WIP before any commit.

**Gotchas:** `undo REV` restores revision REV's content (use the revision *before* the edit). Test scripts that corrupt a pack file must restore it — a leftover truncated atlas looked like a regression. `play` without `--smoke-frames` + `--connect … observe/rpc` is the way to drive live hot-reload checks; `{"op":"reload_assets"}` / `{"op":"screenshot","path":…}` via `rpc`.

## 2026-12-06 — Claude (Opus 5.5) — engine gaps E3 M2: lightmap lighting correctness, ignore diagnostics, budget, observe

**Done (uncommitted on main, rigorous-change):** `PbrMaterial.has_uv1` (glTF TEXCOORD_1; procedural = true, UV1 always the surface unwrap). Core `lightmap.rs`: write validators `validate_written_owners` (`lightmap_owner`, only newly violating entities) and `validate_written_budget` (`lightmap_budget`: side ≤ 2048, distinct texels ≤ 8M; fresh header reads via the verified opener only when `render.lightmaps` changes; extension must match the signature; an over-budget revision can partially repair). Runtime `mesh_render.rs`: `prepare(.., authored_lighting)`, binds only for drawn eligible primitives (`lightmap_skip`: unlit, toon, missing UV1), `wanted` marking + `lightmap_evictions` (admit before release), renderer-side budget guard; `observe` `metrics.lightmaps` with per-reason entity counts and examples. Record and deviations: `docs/plan-engine-gaps-e3.zh-TW.md` 執行紀錄 M2; deferred items: `docs/reviews/engine-gaps-backlog.md`.

**Verification (debug, MX150):** fmt + clippy `-D warnings` clean; full `cargo test --workspace --no-fail-fast` 1230 / 0 / 7 on the R6 code; final rerun after the R6 #2 fix also 1230 / 0 / 7 (86 binaries). A/B pixel compare (node PNG decoder, scratchpad `pngdiff.js`): constant atlas = ambient vs no lightmap, max 1/255 non-IBL and IBL; sensitivity run differs by ~15/255. CLI: over-budget package refused at first revision and on package switch; `lightmap_owner` on apply; observe reasons (legacy_look, custom_material, missing_uv1, toon, over_budget after an on-disk swap). Regression captures of shader/style/render/lightmap labs inspected. Codex R1–R6, R6 = 0 P0 / 0 P1.

**Not verified / open:** budget header reads run on the frame thread for console writes (measured ~1 ms/atlas, ≤ 11 ms for 8) — backlog; `bound_entities` ignores debug view modes; loader dimension failures show as `pending` (M3); stale metrics while the world is hidden. **Next:** E3 M3 (loading ownership, hot reload, probe re-bake on atlas load). Still nothing committed — split engine vs private game WIP before any commit.

**Gotchas:** bash heredocs and `node -e` strings mangle escapes in Rust byte strings and run backticks as commands — write JS edit scripts with the Write tool. PowerShell `Set-Content -Encoding utf8` adds a BOM that breaks world.json. Apply requests need `"op":"apply"`; atlas paths enter only through a package (E1 provenance), so budget e2e goes through `--pack`. Stop a running full test before editing sources (results get invalidated).

## 2026-12-06 — Claude (Opus 5.5) — engine gaps E3 M1: UV1 baked lightmaps walking skeleton, Codex-signed

**Done (uncommitted on main, rigorous-change):** `axiom-core/src/lightmap.rs` (`render.lightmaps` {maps: id → {path}} ≤ 8, `render.lightmap` {map, scale_offset, intensity}, `validate_world`: `unknown_lightmap` + `invalid_lightmap` JSON-shape check, because serde also accepts arrays the path collectors would not see); atlas paths in `collect_world_env_paths_with_ptrs` and runtime `ibl::resolve_package`, so the E1 provenance (write validator, reopen, undo, prewarm, reload watch, headless revalidation) covers them. Runtime: `lightmap.rs` (resolved once per build), `MeshFrame.lightmap` (static + procedural meshes; skinned = None), `lightmap.wgsl` @group(2) / `lightmap_none.wgsl` stub (`MESH_SURFACE_WGSL` for custom materials), `mesh.wgsl` Baked Indirect (atlas replaces ambient / IBL diffuse, keeps direct / local / specular), `mesh_render.rs` `LightmapAtlases` (from the IBL image cache, keyed by width/height/bytes_hash, 600-prepare grace + LRU cap 8, group 2 bound on lit / wireframe / outline / capture paths), probe scene signature includes lightmap placement. `content/lightmap-lab` (+ `lightmaps/generate.js` for `room.hdr` and a real-TEXCOORD_1 `panel.glb`). Record + M3 addenda: `docs/plan-engine-gaps-e3.zh-TW.md` 執行紀錄.

**Verification (debug, MX150):** fmt + clippy `-D warnings` clean; `cargo test --workspace --no-fail-fast` 1225 / 0 / 7. GPU captures inspected (isolated DBs, scratchpad `e3\`): lightmap-lab LDR and HDR+bloom+SSAO, shader-lab, style-lab, render-lab. Shared-GLB panels and procedural floors show complementary atlas halves (per-entity params with shared buffers). CLI: unknown map / out-of-range / referenced-map removal / 9 maps / out-of-package path / array form all rejected recoverably; intensity 0 → reopen capture → undo restores; corrupt `.hdr` → headless capture fails, no PNG. Codex R1 P1+2P2, R2 P1+2P2 (fixed), R3 **0/0/0**.

**Not verified / open (M3):** interactive fallback → loaded transition; atlas first load / file change does not re-bake OnChange probes; IMAGE_CACHE 16-entry clear can drop a not-yet-uploaded atlas; corrupt-atlas diagnostic reuses `render_ibl_not_ready` at `/resources/render.environment`. Backlog: resolver canonicalizes before `..` validation (E1-wide). No timing A/B yet (M5). **Next:** E3 M2 (lighting correctness / budgets / observe), still nothing committed — split engine vs private game WIP first.

**Gotchas:** no python on this machine: use node scripts (`$TEMP/*.js`) for multi-line edits and asset generation. Entity edits via `set_component {entity, component, value}`; `set` with `/entities/@id/...` is "unknown path". wgpu zero-initializes textures (used for the 1×1 black default atlas instead of a queue parameter).

## 2026-12-05 — Claude (Opus 5.5) — engine gaps program: took over Phase E2 (SSAO) from Antigravity, signed off; E3 planned

**Context:** Antigravity (agy CLI, conversation `ed4cf540…`, notes under `C:\Users\gino\.gemini\antigravity-cli\brain\ed4cf540-…\scratch`) implemented the `D:\ref\AXIOM_ENGINE_GAPS.md` program A–E2 directly in main's working tree (≈14.5k lines, all **uncommitted**, mixed with the private game WIP). A–E1 Codex-signed 0/0/0 by it; it ran out of tokens after E2 Codex round 16 (3 P2 left).

**Done (E2 rounds 16–21, all uncommitted on main):** `shader_gpu.rs` cache holds both colour formats of a full book (`MAX_CACHED_PROGRAMS = 2*19+2`, 640 pipelines); `prepare`/`install_hdr` never evict the active book's hooks; superseded HDR build results are not cached; same-book format switch reuses material bind groups (`PrepareStats::uploaded_textures`). `ibl.rs`: decode cap counts live `ibl_image` threads (`live_image_workers`, `Job::spawn_guarded`), one live prewarm thread (`PrewarmState.live`), `begin_bake_epoch`, `Drop for IblGpu`. `jobs.rs`: `Job::shutdown_off_thread`, `spawn_guarded(LiveWorkerGuard)`, `drop_off_thread` never drops/leaks on the caller (always queues; overflow drain workers re-check after releasing their slot; `observe` `gpu_drop_backlog_peak`). `Drop for PostBuild`. Out-of-scope P2s: `docs/reviews/engine-gaps-backlog.md`. Codex prompts/reports: this session's scratchpad (`codex_e2_r17..r21`).

**Verification (debug, MX150):** fmt + clippy `-D warnings` clean; `cargo test --workspace --no-fail-fast` 1221 passed / 0 failed / 7 ignored. Codex R21: P0 0 / P1 0, last P2 (test assertion) fixed after. GPU: shader-lab LDR and HDR(bloom) captures inspected by eye, all 5 custom materials correct; HDR run observe `cached_programs 10, compiled_programs 0` (HDR variants only from the worker).

**Not verified / open:** reaper saturation (all workers stuck) has no automated test (process-global reaper). E2 render changes were not A/B-measured for timing. Nothing committed: the working tree mixes engine A–E2 with private game WIP (`action.rs` / the game simulation hard-coded scene coordinates) — split before any commit. **Next:** E3 lightmaps, plan `docs/plan-engine-gaps-e3.zh-TW.md` (waiting for the user's go before M1).

**Gotchas:** user rule for Codex loops: fix only our regressions + P0/P1, out-of-scope P2 → backlog (Codex never converges otherwise). Run Codex as `Get-Content -Raw -Encoding UTF8 prompt.md | codex exec -C D:\rust_learn -s read-only -o out.md -`. In Bash, backticks inside `node -e "…"` strings are command substitution — use the Edit tool or a heredoc file.

## 2026-11-27 — Claude (Opus 5.5) — UI styling program done: M3–M8 on branch `ui-v2`

**Done:** M3 free layout + reference scaling + `observe ui_layout` (f1a864c), M4 content fonts with licence check and an original pixel font (86e32a5), M5 templates / uses (c76ce7b), M6 pages: modal, pause, escape, keyboard / gamepad focus, checkpointed (18d3ec6), M7 UI Editor panel drag / resize, style steps, nine-slice guides (f732aec), M8 town HUD fully on panels, `discover ui_styling`, `docs/ui-styling.zh-TW.md`. M3–M5 pushed (c76ce7b); M6–M8 local. Plan + per-milestone records and the demo table: `docs/plan-ui-styling.zh-TW.md`.

**Verification (M8, debug):** fmt + clippy clean; `cargo test --workspace` 1150 / 0 / 7; editor smoke, world + street parity identical, M0 PASS; screenshot A/B M2 exe vs M8 exe: 9 unchanged packs byte-identical; GPU: new HUD, live ACL restyle (rev 2, tracker 223 → 256 px, 0 diagnostics), pause page.

**Not verified / open:** real Esc key and a physical gamepad (bridge commands and headless keys only); speaker portrait (no art); full theme editor, panel height handle, `when` on panels, rule action to open pages. `inspector_on_a_4096_object_world_stays_within_budget` and `a_full_capture_queue_refuses_editor_view_before_its_edit` (database is locked) fail now and then under full parallel load; alone they pass and timings match M3.

**Gotchas:** observe flattens metrics (`observation.ui_layout`). The editor preview reuses the runtime decoded images / fonts; ensure_fonts adds content fonts on top of the current context fonts. The editor element panel scroll jumps after a revision (cause unknown): the panel section is pinned above it. Test fixtures: `authored` (templates expanded) and `with_regions` (legacy town HUD). The user DB `data\axiom-town.sqlite` is at rev 6 (M3–M5 applied); M6–M8 are not in it.

## 2026-11-26 — Claude (Opus 5.5) — UI styling program (plan `docs/plan-ui-styling.zh-TW.md`): M1a–M3 on branch `ui-v2`

**Done:** `ui.document` v2 in `axiom-core/src/ui_theme.rs` + `bound_ui.rs`. M1a/M1b nine-slice framed panels (pushed 746e699, 61cbc09), M2 text/button classes with hover/pressed/disabled looks and frame centre modes (pushed 6efcc5a), M3 panel sizes (px / %), row/grid/stack layouts, nesting ≤ 4, z, `theme.reference` + `scale` (whole panel layer scaled; hit tests follow), live `observe` `ui_layout` with `ui_overlap` / `ui_offscreen` (f1a864c, local only so far). Every edit has ops + ACL (`ui frame|panelstyle|panel|screen|textclass|buttonclass|class`) + editor command + parity test. Original frame PNGs from `examples/build_ui_frames.rs`.

**Verification (M3, debug):** fmt + clippy clean; `cargo test --workspace` 1137 / 0 / 7; editor smoke, world + street parity identical, M0 PASS; `scripts/ui-screenshot-ab.ps1` M2 vs M3: 9 unchanged packs byte-identical; GPU captures at 1920×1080 and 1600×900 inspected (`ui_layout`: 2 panels, 9 widgets, 0 diagnostics); `examples/ui_layout_bench` 30 extra panels: 1.28 ms debug / 1.15 ms release per HUD frame (CPU).

**Not verified / open:** next milestones M4 fonts, M5 templates, M6 screens/modal/focus, M7 editor free canvas, M8 town + docs. No GPU capture with the dialog open (headless test covers it).

**Gotchas:** observe metrics are flattened: the field is `observation.ui_layout`. `ui_layout` reports window pixels (egui points × pixels_per_point). Reference pixels are window-relative while legacy regions follow DPI, so pick a reference close to the window's point size (town: 1280×720). egui clamps areas into the window, so `ui_offscreen` only fires for panels larger than the window. Anchored areas use the previous frame's size: let grids settle two frames before measuring. `AXIOM_WINDOW_SIZE` below the 960×600 logical minimum is ignored on scaled displays. Document budget: 64 widgets. Write apply/ACL JSON with node, not PowerShell 5.1 (UTF-8). Publish engine work only from an origin-based branch.

## 2026-11-25 — Claude (Opus 5.5) — integrator: Codex review program (R1–R10, gpt-6.2-sol high) on branch `integ`

**Done:** every engine area reviewed by Codex for general code, AI usability, human handoff and AI–human collaboration (reports in `docs/reviews/codex-2026-11/`). Fixes merged on `integ` (worktree `.claude/worktrees/r1`): round 1 R1–R10, round 2 (rechecks) R1b/R2b/R4b, round 3 (user rule: only our regressions + high) C0 strict-on-write validators, R2c, R4c, R8c, r3x (R3/R5/R6/R7), R9c; final round after the confirmation rechecks: c0f, r9f. Plan + per-item tables: `docs/plan-codex-review.zh-TW.md`. Everything not fixed: `docs/reviews/codex-2026-11/backlog.md`.

**Verification (final integ gate, debug):** fmt + clippy `-D warnings` clean; `cargo test --workspace` 1107 passed / 0 failed / 7 ignored; build ok; editor smoke ok, world + street parity identical, M0 + M1 PASS, package smoke PASS. `combat-smoke-test` and `effects-smoke-test` failed on time: the hidden window's `render_present_acquire_wait` was ~230–260 ms per frame at 04:00 (screen likely off). A/B with the pre-round-3 exe (aca7fea) on the same DB and 300 frames: old 49 s / 161 slow frames, new 44 s / 163 slow frames, so not a code regression; rerun those two with the display on.

**Not verified / open:** round-3 and final-round fixes were not rechecked by Codex (by decision). Items, deferrals and agent-reported unverified points: backlog.md. An `axiom-runtime --lib` run once hung for hours under heavy load and was not reproduced (run with `--test-threads=1` if it recurs).

**Gotchas:** main's working tree holds another session's uncommitted edits in 9 files that integ also changes, so main was not fast-forwarded automatically. Subagents die on session restart: resume them with SendMessage; their uncommitted edits survive in the worktree. Five parallel cargo builds on this machine stretched one gate to ~12 h; keep at most two. Codex recheck prompt builder: scratchpad `codex-review/recheck3.ps1` (template placeholders ID/AREA/SCOPE/BASE/HEAD/EXTRA).

## 2026-11-20 — Claude (Opus 5.5) — integrator: engine wave 3 (W3a–W3d, Unity-gap features) merged into main

**Done:** plan `docs/plan-engine-wave3.zh-TW.md` (36a9705). Merged in order: W3a WAV / Ogg Vorbis file clips + XInput gamepad bindings (06e1c72), W3b physics joints + sensor enter/exit events + `blend2d` (4b98aed), W3d spot / point light shadows with a 2 spot + 1 point budget (bdd9cb7), W3c FXAA + HDR (`Rgba16Float`) + ACES + bloom (05cba45), W3c follow-up: post/HDR pipelines built on a `jobs::Job` worker instead of the main thread (ce7032f). New demo packs `content/audio-lab`, `content/joint-lab`, `content/shadow-lab`; new docs `docs/input.zh-TW.md`, `docs/post-processing.zh-TW.md`. New crates: `lewton`, `ogg`, `tinyvec` (MIT / BSD / Zlib).

**Verification:** full gate on each merged tree: 868 → 885 → 892 → 900 → 903 passed / 0 failed / 5–6 ignored, fmt + clippy clean, editor smoke ok, both parity identical, m0 smoke PASS. Default-off PNGs byte-identical before/after W3d and W3c (plaza, street, light-lab, render-lab, shadow-lab, audio-lab). Inspected by eye: audio-lab, joint-lab, shadow-lab shadows on/off, shadow-lab + plaza with HDR/bloom/FXAA, a 3-frame post capture. Async build measured by me (debug, MX150, post on from launch): request frame 12 ms, install frame 9–10 ms, worker 32 ms. Integration note: 「整合補記」 in the plan.

**Not verified / open:** real gamepad hardware; audible output; release timings for decode / post / shadows; joint step cost; `effects-smoke-test`: final 900-frame / 60 s step timed out on 05cba45 (known MX150 load issue) but the rerun on ce7032f passed fully. FXAA only (MSAA later); file clips are downmixed to mono; shadow faces re-render every frame. Main-thread `eprintln!` measured 150–290 ms with redirected stderr in hidden headless runs — not addressed.

**Gotchas:** W3d and W3c both add GPU timer sections — the merged enum has 11 sections, 47 of 48 timestamp queries per frame; adding a pass needs `QUERIES` raised. A `--screenshot` frame waits for a pending post build, so `render_post.build.install_frame_ms` from a 3-frame smoke (≈234 ms) is not the interactive cost. Observe puts `local_shadows` / `render_post` at the top level of `observation`, not under `metrics`.

## 2026-11-12 — Claude (Opus 5.5) — packaging (program item 4): P1–P5 done, pushed

**Done:** plan `docs/plan-packaging.zh-TW.md` (spikes S1/S2, ADRs, P1–P5, execution notes for each). `axiom package --pack DIR --out DIR` (`crates/axiom-runtime/src/packaging.rs`) builds a relocatable folder: `<title>.exe` (windowed `crates/axiom-player`: GUI subsystem, embedded icon via windres, no dev bar/console/port, saves + crash.log in `%APPDATA%\Axiom\<id>`), `game.json`, `content/`. Staged `*.partial` + re-load check, external/out-of-pack assets refused before writing, referenced/unreferenced report, `--force` only replaces game folders. Editor `File > Build Game…` background job (P4). Commits 8357e58, 40342b7 (P2), 97fbeb9 (P3), a6b49b1 (P4), ed9e116, 3d1326f (P5).

**Verification:** gate 848 passed / 0 failed / 5 ignored, fmt + clippy clean, editor smoke ok, both parity identical. `scripts/package-smoke-test.ps1` PASS debug and `-Release` (plaza/adv/fps/action relocated + played with isolated APPDATA; 8 screenshots inspected). Release player 34.2 MB. S2: save → relaunch (re-import) → load works.

**Not verified / open:** editor-build main-thread stall reported by P4 (0.3–1.9 s under 100% CPU) not reproduced idle, but evidence is sampled `last_slow` only. Player startup time not measured (smoke `player_ms` is background-throttled). No installer/signing (non-goal). Next program items: cross-platform and big scenes (user deferred).

**Gotchas:** canonicalize gives `\?\` paths on Windows — compare canonical to canonical (`normalized()`), display via `shown()`. Agent `isolation: worktree` refused (d:/D: case) — create worktrees manually and junction `.tools`; unlink the junction (`(Get-Item).Delete()`) before `git worktree remove`. Never `git add docs` / `crates` wholesale: the other session's untracked files live there. PowerShell 5.1 strips `"` in native args — use `\"`.

**Environment:** `D:\axiom-pkg-spike` (spike copy, ~96 MB) could not be deleted by the agent (safety check) — delete by hand.

## 2026-11-12 — Claude (Opus 5.5) — integrator: wave 2 (W2a–W2d, Paladin gap list) merged into main

**Done:** merged W2a (743ce41), W2b (af90366), W2c (479221f), W2d (a0c9bfe), each followed by the full gate on the merged tree. Tests 760 → 779 → 802 → 819 → 837 passed / 0 failed / 5 ignored. Integration fixes: W2a morph / visibility and W2b IK socket ported into W2c's `AnimationSystem::prepare` (now takes `&RuntimeState`); `axiom-runtime` `recursion_limit` 256 → 512 (editor discovery `json!`); W2d outline pass skips W2a-hidden parts (GPU A/B evidence in the plan's 第二批整合補記).

**Not passed:** `effects-smoke-test.ps1` final 900-frame / 60 s step still times out (MX150 environment slowdown, same as wave 1; timeout not loosened).

**Next:** (4) packaging / build; cross-platform and big scenes later. Open review items of each workstream are listed in its 執行紀錄 section.

**Gotchas:** after `cd` into a worktree in Bash, the PowerShell tool's working directory follows it — always `Set-Location D:\rust_learn` before gate scripts. `Copy-Item` keeps the old mtime, so cargo does not rebuild a restored file; touch it. The untracked paladin files and the top WORKLOG Paladin block belong to another session: never commit them.

## 2026-11-12 — Claude (Opus 5.5) — workstream W2a: morph targets, part visibility, additive layers; committed on worktree branch `work-w2a` (not merged)

**Done:** B1 glTF morph targets (`axiom-animation/src/morph.rs`: sparse vertex-major deltas applied inside CPU skinning, `skin::deform_with`; budgets 64/mesh, 128/asset, 1M deltas → typed `MorphBudget`; names from `extras.targetNames`; weight channels → `Clip.morphs` tracks; runtime `animation.morph {entity,target|index,weight|clear,ramp_seconds}`; weights in observe only for assets with targets; checkpoints). B6 parts: `Material.groups` (mesh / material / node names), `animation.player.hidden`, runtime `animation.visibility`, `MeshFrame.hidden` skipped in draw + shadow, `ops::mesh_part` = ACL `meshpart SEL hide|show PART` = editor `object.mesh_part`. A5 controller `layers` (override|additive vs frame 0, weight × weight_parameter, bone mask bones/subtrees, own clock in `State.layers`), `ops::anim_layer` = ACL `animctl C layer set|remove` = `graph.layer` + Animator LAYERS table. Demo `content/character-lab` (engine-generated `morph-head.glb` from `crates/axiom-animation/tests/morph.rs`, mascot with an additive wave layer).

**Verification:** fmt check clean; clippy `--workspace --all-targets -D warnings` clean; `cargo test --workspace --no-fail-fast` 778 passed / 1 failed / 5 ignored, the failure was an exact f32 compare in the new `hot_reload_keeps_morph_overrides…` test (0.800000011 vs 0.8), fixed and the `character` target rerun 7 / 7 → 779 passed (base 760, +19). editor-smoke ok:true; editor-world-parity identical:true (13 = 13); street-editor-parity identical:true (16 = 16); build-street / build-plaza: content unchanged; m0 smoke PASS (`two-cameras.png` looked at). GPU (debug, MX150 Vulkan, 1600×900): `artifacts/captures/w2a-character-gpu.png` (tick 120: stretch 1 / puff 0.5 visibly deform the left head, hat hidden on the right head, additive wave raises Axi's right arm); live loopback `w2a-live-commands.png` (animation.morph puff ramp, animation.visibility hat on / hair off / other hat off) and `w2a-live-wave-off.png` (wave_weight 0); editor Animator with LAYERS in Play `w2a-animator-{1080,768}.png` — all looked at (in the w2a worktree). Fresh-context review: 9 findings, 1–6 and 8 fixed, 7 / 9 recorded. No perf claims (no release A/B); allocation test: 240 steady steps with morph ramp + additive layer allocate the same as a world without players.

**Next:** GPU skinning/morph (E5, W2d); editor timeline scrub does not preview morph weights; layers play one clip (no blend tree / state machine per layer); PMX morphs.

**Gotchas added:** `Select-String` piped after `cargo build` prints only at the end; a `until wc -l` waiter on that output never fires when the build is clean — wait on the process or a done-marker instead. Render-frame mesh vertices are model space (the entity transform is `MeshFrame.model`).

## 2026-11-12 — Claude (Opus 5.5) — workstream W2b: spring bones, IK sockets, look-at (gaps B2/B3/B7); committed on worktree branch `work-w2b` (not merged)

**Done:** `animation.spring` (chains root/tip/stiffness/drag/gravity/radius + bone sphere/capsule colliders, world-space verlet at the 120 Hz step, `reset_distance` teleport snap, budgets 8 chains / 32 bones / 64 segments / 16 colliders), `animation.look_at` (chains of ≤4 bones, camera / entity / bone / point targets, yaw/pitch limits, weight, smoothing; total turn shared by cumulative slerp), IK `socket {entity, bone?, offset}` on `animation.player.ik` (+ `animation.ik` socket arg). Pure math in `axiom-animation/src/rig.rs`; runtime in new submodule `axiom-runtime/src/animation/rig.rs` (targets of all players resolved at step start from the previous step's poses: exact one-step lag, order independent). Checkpoint `SavedPlayer.rig`, metrics `players.ID.rig` (only when used), hot-reload carry. `ops::rig_edit` = ACL `rig SEL spring|collider|look|ik|debug ..` = editor `rig.edit`; parity + docs rows. Demo `content/rig-lab` (procedural puppet from `scripts/build-rig-lab.py`), `examples/rig-lab.scenario.json`.

**Verification:** fmt / clippy -D warnings clean; workspace 783 passed / 0 failed / 5 ignored (760 + 23); editor-smoke ok:true; world parity 13=13 and street parity 16=16 identical; build-street / build-plaza leave content unchanged; rig-lab scenario state_hash 7d6f0e543df82e0f in two processes; allocation test 0 extra allocations; captures `artifacts/captures/w2b-*` (w2b worktree) looked at. One fresh-context review: 1 bug + 5 risks + 1 nit fixed (4895ec7); remaining items in the plan's W2b section.

**Next:** rotation-only teleport reset; scale-aware chain radius; editor gizmos for colliders; eye pairs; IK with more than two bones.

**Gotchas added:** shared files touched: `axiom-runtime/src/animation.rs` (hooks only), `editor/{mod.rs,commands.rs,parity.rs}` (additive), `axiom-core/src/{acl.rs,lib.rs,ops.rs}`, `axiom-animation/src/{authoring.rs,ik.rs,lib.rs}`. A child module file `src/animation/rig.rs` can use `animation.rs` private fields — handy to keep a hot shared file's diff small. `WorldRuntime::command` replies `{result: ..}`. Restore checkpoints compare the whole content, so a content mismatch is refused before any system's load. On this machine a cold worktree test build took 28 min with four agents compiling.


## 2026-11-12 — Claude (Opus 5.5) — workstream W2c: choreography and interaction (gaps A1/A6/A7/C1/C2/C3); worktree `w2c`, branch `work-w2c` (not merged)

**Done:** `RuntimeCommand::Batch` (1..16, validated first: schema + `RuntimeSystem::check_command` dry runs for `animation.*` and camera, gameplay items on a copy) and `Slide`; `animation.choreography` + `animation.stage` (all actors on one step, atomic on player copies; `after {entity, cycles, next}` via the marker `crossings`); `GameAction::Call` queued by rules / narrative and dispatched after step / command / screen_pointer (`observe calls`, saved in `Progress.calls`); `Operand::Animation` typed reads published by `animation.evaluate`; `Widget::Slider` (one `slide` per change); `camera.follow` `input.drag` (screen-pointer orbit), wheel pseudo keys `WheelUp/WheelDown`, `target_bone`; `animation.parts` bone capsules + click events + `animation.pick`. Ops `edit_stage` / `edit_parts` / `add_ui_slider`, ACL `stage`, `parts`, `ui slider add`, `ui button W batch`, `camera … drag= bone=`; editor `anim.stage`, `object.parts`, `ui.slider`, dialog fields, rule `call` / operand `animation` kinds; parity tests. Demo `content/duet-lab` + `examples/duet-lab.scenario.json` + `Play Duet Lab.cmd`. Docs: docs/choreography.zh-TW.md, plan 執行紀錄 W2c, scene-editor, editor-parity.

**Verification:** see the plan's W2c section (tests, scripts, captures `artifacts/captures/w2c-*` in the w2c worktree).

**Next:** dry-run hooks for the other native systems (physics / nav / tween / fsm …) so batches are atomic everywhere; batch validation that projects animation reads; UI Editor "Add slider" button (today: `ui.slider` command); real-mouse GPU check of drag / click (synthetic Win32 input was blocked by focus protection).

**Gotchas added:** `bail!`/`format!` strings with JSON need `{{ }}`. `Gameplay::restore` clears the diagnostic trace, so `state_hash` after a checkpoint differs in worlds whose rules fired (compare metrics without `gameplay.trace`). `SetForegroundWindow` from a script is refused (focus protection): never send synthetic mouse input — it lands in whatever window is under the cursor. A slider in a flowed `horizontal_wrapped` row must `end_row` itself like buttons, or the centered bottom panel overflows to the left.

## 2026-11-12 — Claude (Opus 5.5) — workstream W2d: materials and art pipeline (gaps B5, E1, E2, E4, E5); committed on worktree branch `work-w2d` (not merged)

**Done:** Components `render.toon` (banded ramp + shadow colour, rim, `face` = shading normal bent toward an authored head-bone direction, `skin` = wrap lighting + tinted terminator, an APPROXIMATION not SSS; per-material filters by glTF/PMX material name or `node/mesh/primitive` id), `render.outline` (inverted hull, pixels or meters, opaque single-sided primitives), `render.decal` (one overlay layer from a `ui.document` image: UV rect or bone-attached box projector; alpha/multiply/add; also on custom materials). Core `style.rs` (typed, validated, schema, asset refs, `unknown_image`), runtime `mesh_style.rs` (resolved at runtime build, bone spaces per frame without allocation), `mesh.wgsl` (Draw 272 B, stride 512; `toon_fragment`, `mesh_decal`, `vs_outline`/`fs_outline`). Unlit display now hides `render.surface` reflections (`view_params.w`). Importer `Material.name`. Model hot reload: `reload_assets {watch?, cancel?}` + editor `asset.reload|asset.watch`, background job by content hash, same skeleton -> adopt with state, different -> refused, superseded by pending/failed activations; `observe` `assets_reload`. perf_bench `skinning`. Demo `content/style-lab`. Docs: docs/materials.zh-TW.md, plan W2d section, scene-editor, editor-parity.

**Verification:** fmt / clippy -D warnings clean; workspace 778 passed / 0 failed / 5 ignored (760 + 18). Six old packs pixel-identical vs a base exe rebuilt from 15f501c. editor-smoke ok:true; world parity identical (1→13); street parity identical (8→16); build-street / build-plaza unchanged; m0 PASS; effects smoke: 36 stations captured, final 900-frame step timed out (known MX150 slowness). Captures in `artifacts/w2d/` (style-m4, reload-after, editor-toon-1080, editor-decal-768, editor-{lit,unlit}-view2) looked at. E5 release: skinning is 66–100% of `render_frame` but 0.2–0.45 ms/frame; no GPU skinning. Fresh-context review: 1 bug + 7 risks + 4 nits, fixes in 37f3cee (see plan).

**Next:** reference-image overlay view (E4 second half); reuse the skinning output buffer (no per-frame Vec) before GPU skinning; validate style material/bone names at commit (needs the asset); decal images outside the ui.document gameplay resource.

**Gotchas added:** PowerShell double-quoted here-strings eat backtick escapes (`` `a `` -> BEL, `` `r `` -> CR, `` `l `` -> l): scan edited files for control characters, prefer the Edit tool. Screen-space outline offsets along a normalized projected normal flip small triangles that face the camera and the hull covers the surface; convert pixels to meters at the vertex depth. The hull of a double-sided sheet covers the sheet. `ui.document` (image assets) requires `behavior.program` + `behavior.execute`. Importer material ids are `node/mesh/primitive`, not material names.
## 2026-11-12 — Claude (Opus 5.5) — workstream P: 3D rigid-body physics (rapier3d); committed on worktree branch `work-wp` (not merged)

**Done:** `physics.body` (dynamic / kinematic) + `physics.settings` + `physics.step` (phase 22) on rapier3d 0.23 (already a dependency for FPS; ADR in the plan's 執行紀錄 ▸ P). `physics.collider` gains `sphere` and optional `friction` / `restitution` (old content serializes unchanged). Colliders without a body are static; colliders moved by another system are kinematic followers (characters push crates; big jumps are teleports). Sleeping, out-of-bounds disable, checkpoint `systems` state (velocities + sleep), hot-reload transfer, `physics.impulse|set_velocity|inspect|summary`, budget 1024. `ops::add_rigid_body` + ACL `physics SEL body` + editor `object.rigid_body` (options dialog) + parity; gizmos colored by role. Demo `content/physics-lab` + `examples/physics-lab.scenario.json` + `Play Physics Lab.cmd`; `perf_bench --generated-physics N`. Docs: docs/physics.zh-TW.md, plan, scene-editor, editor-parity, navigation, camera-follow.

**Verification:** fmt / clippy -D warnings clean; workspace 708 passed / 0 failed / 5 ignored (692 + 16); editor-smoke ok:true; world parity identical:true (1→13); street parity identical:true (8→16); build-street: content/street unchanged; m0 GPU smoke PASS; demo scenario state_hash identical across two processes; captures `artifacts/captures/wp-demo-{1080,768}.png`, `wp-editor-gizmos-{1080,768}.png` (looked at). Release step p50 at 64 / 256 / 1024 awake bodies: 0.28 / 0.74 / 2.65 ms (median of 3 rounds, loaded machine). Fresh-context review: 1 bug + 4 risks fixed (`440811f`).

**Next:** collision events → gameplay; joints; two-way character blocking; exact checkpoint continuation (would need rapier `serde-serialize`); a physics floor for FPS worlds.

**Gotchas added:** rapier never re-enables a collider that was *built* disabled when its body is enabled: build attached colliders enabled and toggle the body. Driving a kinematic follower to a pose that flips 180° in one step becomes hundreds of rad/s of spin (a crate flung to -1268 m): treat big jumps as teleports. rapier's default restitution combine is Average (a 0.8 ball bounces like 0.4 on a default floor). A worktree debug link took 23 min with three agents building in parallel; `cargo build -p X --lib` after `--all-targets` rebuilds dependencies (different feature unification).

## 2026-11-11 (late night) — Claude (Opus 5.5) — workstream E: editor look closer to the mockup; worktree `we`, branch `work-we` (not merged)

**Done:** E3 (user scope addition): loopback `{"op":"screenshot","path":"…png","region":"window|view"}` for a running game or editor (`crate::screenshot`, async read-back `Renderer::take_grab`, `GrabOwner`, 32 s bridge wait), `view.screenshot` accepts a path. `content/plaza` "Sakura Plaza" (engine boxes + first-party mascot glbs; folders Environment ▸ PlazaFloor / Buildings / Props / Vegetation, Lighting, Characters, Cameras via ACL `group`; `scripts/build-plaza.ps1`). Inspector: + Add Component… in the Components header (Behavior templates on top), Transform first card (Revert = `reset SEL core.transform`, ⋯ Reset/Copy/Paste, red/green/blue axis letters), Revert + ⋯ on every card, enable checkbox on closed cards and for schema `enabled` flags the value omits, "Advanced (N)" row for top-level fields still at `ops::default_value`, asset references with Copy + Show in Assets; old bottom "Advanced" renamed "Load component by ID". Assets: folder tree (kinds ▸ source folders / ID prefixes), clickable path breadcrumb, kind icons, prefab thumbnails (render.mesh boxes or the prefab's model) in the existing job. Scene toolbar: screenshot (`view.screenshot`, crop/swizzle/PNG in a job) + Lit/Unlit (`view.display_mode`, per-view uniform). Status bar VRAM from DXGI (`vram.rs`). New view commands `asset.folder`, `asset.reveal`; observe `editor.look`, `editor.vram`.

**Verification:** fmt / clippy -D warnings clean; workspace 708 passed / 0 failed / 5 ignored (692 + 16); editor-smoke ok:true (DB deleted); world parity identical (13 = 13); street parity identical (16 = 16); build-street and build-plaza leave content unchanged. Captures `artifacts/captures/we-{before,after,after-light,after-unlit,viewshot}-{1080,768}.png` in the we worktree (looked at). E3 end to end with the real exe (play :47393, editor :47394): window / view / relative / bad path / bad region / two in a row / editor command all as specified. Main-thread cost of a screenshot (debug 2880×1620): grab frame 3–55 ms (normal frames 19–63 ms), handover 0.01 ms; the old synchronous read-back was 434–498 ms. Two fresh-context reviews; fixes in 99e38c0 and 709d5d1.

**Next:** wireframe would need line-mode variants of every world pipeline (deferred); sky / sky light / reflection probe in the plaza once workstream R lands; Hierarchy has no "(Scene)" root row; Advanced uses "equals default" (no per-field schema metadata).

**Gotchas added:** `perl -pi -e` with Chinese text needs `-CSD -Mutf8`, and `\` in a double-quoted replacement becomes BEL-like escapes — use the Edit tool. The bridge serves one connection at a time (a long op blocks `observe`). `perl -0pi` with `s|…|…|` and `\|\|` in the pattern can match empty and splice text at the file start — use the Edit tool for multi-line Rust edits. Rows/thumbnails in tests are virtualized: only on-screen rects exist. A dropdown with a long ScrollArea hides items below the fold from tests (put short sections first). wgpu 24 Vulkan never returns an allocator report; DXGI per-process usage works for every API.

## 2026-11-12 — Claude (Opus 5.5) — workstream A: animation controller + gaps A2/A3/D1/D2; committed on worktree branch `work-wa` (not merged)

**Done:** `axiom-animation/src/controller.rs` (float/bool/trigger params, `source:"speed"`, clip / 1D blend states, `speed_parameter`, ordered transitions with conditions / exit_time / cross-fade; `Copy` state, allocation-free tick). Resource `animation.controllers` + component `animation.controller`; runtime `animation.rs` steps players in place (no per-step clone), controller in metrics/state_hash, hot reload carries state by name. Core `GraphDoc {Fsm, Animator}` shares graph ops (`graph_edit` / `graph_set_node` / `graph_remove`), `ops_anim` (`anim_create`, `anim_param`, `anim_attach`, `anim_problems`, `anim_marker`), ACL `animctl ...` and `marker CLIP ...`. Editor Graphs ▸ Animator (shared canvas, parameter table with live values, state / transition forms, live highlight + fade bar), commands `graph.open_controller|new_controller|attach_controller|param`, `anim.marker`, `editor_view {open:"animator:ID"}`. Gaps: clip markers (events + audio cues once per loop), `animation.player.on_end`, FSM `clip_finished`, `animation.speed` with ramp, animation state in checkpoints (`Checkpoint.systems`, `RuntimeSystem::save_state/load_state`). Demo `content/animator-lab` (mascot clips, path speed drives idle/walk/run).

**Verification:** see the plan entry (A 動畫控制器) for commands and numbers; workspace tests 717 passed / 0 failed / 5 ignored (692 at base); two fresh-context reviews, confirmed findings fixed.

**Next:** draw markers on the Animation timeline; markers on clips no player has are ignored (not an error); reverse playback fires no markers; blend-tree markers follow the heaviest clip.

**Gotchas added:** `Observation.metrics` is `#[serde(flatten)]`: scenario pointers are `/animation/...`, not `/metrics/animation/...`. `cargo test` while other agents build: everything is 3-10x slower; wait with Monitor on a done-marker file, not on tasklist (other worktrees' cargo processes show up too). `Out-File` in a PowerShell pipeline only writes at the end. Bash heredoc with `'EOF'` broke on a body containing `&[][..]`-style text in this shell; write such snippets with the Write tool and `cat >>`. f32 → JSON widens (0.1 → 0.10000000149); store times via the shortest decimal text.


## 2026-11-12 — Claude (Opus 5.5) — workstream R (rendering quality): sky, sky light, render.surface reflections, mesh shadows; committed on worktree branch `work-wr` (not merged)

**Done:** `render.environment.sky` {gradient | procedural} (typed, validated, schema) drawn per pixel from the view direction (inverse view-projection + `sky_viewport`; Globals stride 3072 → 3328); `ambient: {mode: sky}` = CPU-integrated sky trilight (`lighting::SkyParams`, same formula as WGSL `axiom_sky`); new component `render.surface {metallic, smoothness}` = sky (else trilight) environment reflection on cubes (`Instance.material.zw`) and meshes (`Draw.params.zw`); imported / procedural meshes receive and cast the sun-0 shadow when the world authors lighting (`shadow.wgsl` shared, uniform-only camera group for the mesh depth pass). `ops::set_sky` = ACL `sky gradient|procedural|none` = `world.sky` = World window SKY row. ADR R-1 (sky environment reflection; probes / SSR deferred) and 補記 in docs/plan-engine-next. Demo pack `content/render-lab`.

**Verification:** fmt / clippy -D warnings clean; workspace 701 passed / 0 failed (692 + 9). Old packs pixel-identical (1440×900 smoke, base exe rebuilt from 3679a17): only fps HUD digits (also differ base-vs-base) and ≤4 px off by 1/255. editor-smoke ok:true; editor-world-parity / street-editor-parity identical:true; build-street unchanged; m0 PASS; effects-smoke PASS (36 stations). Captures looked at: `artifacts/wr/wr-{procedural,gradient}-{1080,768}.png`, `wr-sunset-1080.png`, `artifacts/captures/wr-editor-{1080,768}.png` (wr worktree). Release A/B in docs/lighting (noisy machine): reflections and mesh casting within noise; sky background ~+2 ms/frame (unstable). Fresh-context review: 6 findings fixed (see plan R section).

**Next:** reflection probes captured on an explicit command (A in ADR R-1; replace `axiom_environment`'s source); GPU-timestamp measurement of the sky pass via the editor Profiler; tone-curve consistency between the background sky and its reflections.

**Gotchas added:** NVIDIA MX150 Vulkan driver 32.0.15.6614 crashes (`nvoglv64.dll` access violation, no Rust output; see Windows Application event 1000) creating a pipeline whose vertex shader indexes a `let` array and outputs an extra varying — rebuild fullscreen NDC from `@builtin(position)` instead. PowerShell `[IO.File]` relative paths resolve against the **process** cwd (D:\rust_learn = the main tree!), not `Set-Location`: always pass absolute paths or set `[Environment]::CurrentDirectory`. A full worktree debug build took 44 min and `cargo test --workspace` ~40 min while four agents compiled.
## 2026-11-11 (night) — Claude (Opus 5.5) — follow-up E (FF): UI Editor canvas zoom + Profiler GPU numbers at 1366×768; committed on worktree branch `followup-e` (not merged)

**Done:** `ui_editor.rs`: the fitted canvas rect is now a fixed view; zoom 25–200 % of fit (wheel / Ctrl+wheel / pinch around the pointer), middle-drag pan (clamped, 48 pt stays visible), fixed-width % readout = fit; drops computed from document (reference-resolution) coordinates (`to_doc`/`region_at`); `bound_ui::draw_canvas` takes a screen clip (inverse layer transform → Area clip rects). Command `ui.zoom in|out|reset|fit|FACTOR|N%` (shares `graph::parse_zoom`), `observe editor.ui_editor.zoom`. `debug.rs`: Profiler body < 300 pt (110 at 768, ~240 at 1080) → four-row GPU strip on top + 28 pt graph + tight CPU table; falls back to the vertical table below 456 pt width; side-by-side threshold unchanged (760). Docs: plan FF entry, scene-editor, editor-parity.

**Verification:** fmt / clippy -D warnings clean; workspace 683 passed / 0 failed / 5 ignored (681 + 2 new); editor-smoke ok:true (DB deleted); editor-world-parity identical:true (1→13); street-editor-parity identical:true (8→16); build-street: content/street unchanged; captures `artifacts/captures/fe-{ui-fit,ui-zoom,ui-zoomout,profiler}-{1080,768}.png` in the fe worktree, looked at. Fresh-context review: no bugs; 5 risks/nits fixed (see plan FF).

**Next:** persist UI Editor zoom in prefs; a bridge way to pan for captures; CPU table still scrolls in the short dock.

**Gotchas added:** the Profiler's problem at 768 was dock height (~110 pt body), not width. In PowerShell `R` is an alias of Invoke-History — don't name helper functions `R`. `Set-Content -Encoding utf8` in PS 5.1 adds a BOM and CRLF: write docs with `[IO.File]::WriteAllText` + UTF8Encoding($false). A fresh worktree debug build takes ~28 min when another agent builds at the same time.

## 2026-11-11 (night) — Claude (Opus 5.5) — follow-up D/FE: Inspector width at 1366×768, prefab override markers inside arrays and in JSON mode; committed on worktree branch `followup-d`

**Done:** `form::color` shows short numbers (`0.12, 0.17, 0.2, 1`) truncated to the visible width (root cause of the tint overflow: f32-widened JSON printed raw). Root cause of the rest of the 768 overflow: the Add Component… / Behavior… combo row never wraps (egui wrapping rows do not wrap unknown-size children), widening every card below; Behavior… now `end_row()`s when it does not fit. Collapsed object summaries pre-laid-out with truncation; text / JSON / entity / filter widths clamped to the visible width (`form::room`). Core `ops::prefab_array_differences` + `revert_prefab_field` / `apply_prefab_field` accept pointers inside an overridden array (copy one value; a key one side lacks is removed / added; array override dropped once equal; `no_prefab_value` for items the prefab lacks). Inspector marks differing values / items inside arrays (menu: this value or Whole Array) and draws the same marks in a JSON-mode gutter (`json_layout` mirrors `to_string_pretty`).

**Verification:** fmt / clippy -D warnings clean; workspace 690 pass / 0 fail / 5 ignored (681 + 9); editor-smoke ok:true (DB deleted); world parity identical:true (1→13); street parity identical:true (8→16); build-street: content/street unchanged. Captures (debug, inspected) `artifacts/captures/fd-{tint-before,tint-after,prefab-array}-{1080,768}.png`, `fd-mesh-before-768.png` in the fd worktree. Fresh-context review: 3 medium + 9 low, fixed except the three recorded in the plan entry.

**Next:** JSON gutter with wrapped rows has no test; no bridge command switches the Inspector to JSON mode (so no GPU capture of the gutter); items the prefab array lacks have only whole-array actions.

**Gotchas added:** in an egui `horizontal_wrapped`, `available_width()` is the whole row width and a ComboBox (a child Ui of unknown size) is never wrapped; one too-wide row grows the parent's max_rect, and every later `set_min_width(available_width())` card inherits the overflow. The Inspector's clip rect is the window edge, ~8 pt right of the panel content. `CollapsingHeader` overrides a `LayoutJob`'s wrap (pass a laid-out Galley to truncate). egui scroll_to_cursor animates: give tests ~30 frames.

## 2026-11-11 (late) — Claude (Opus 5.5) — integration of follow-ups A/B/C + scenario-job test flake root cause

**Done:** A (930a09f), B (merge c60fe71), C (merge b0795e0) on main, each merge verified on the merged tree before the next. Fixed the two load-sensitive scenario-job tests in `app.rs`.

**Root cause (flake):** a 1,000,000-tick scenario on Two Cameras takes ~2.5 s in debug (measured via `axiom scenario`, quiet machine). Under heavy load the test thread can spend that long drawing one or two editor frames, so the "long" job finished before the test saw progress / cancelled it / the 30 ms watchdog polled. Reproduced deterministically by injecting a 3 s sleep into the test `draw()`: the old world fails at the progress loop's `scenario_job.unwrap()` (same as the original failure); the new `busy_editor_app()` (Two Cameras + 256 spinning boxes, ~0.15 ms/tick → a long run needs minutes) passes. The first editor frame (font atlas) is no longer part of the 250 ms frame assertion.

**Verification:** A+B+C merged tree: fmt, clippy -D warnings, workspace 681 passed / 0 failed; editor smoke ok; world/street parity identical; build-street leaves content/street unchanged; m0 GPU smoke PASS (screenshots inspected). After the test fix: runtime lib 258 passed, scenario-job tests 3/3 + starvation experiment.

**Next / known gaps:** Material tint value row overflows the Inspector at 1366×768; override markers inside arrays / JSON mode; UI Editor canvas zoom; B's effects-smoke-test last step timed out on a loaded machine (all 36 stations passed) — re-run when quiet; C's GPU table needs scrolling at 768.

## 2026-11-11 — Claude (Opus 5.5) — editor UI follow-ups (FA): readable diff lines, shader card fit, Graphs zoom, Tags summary row, prefab override markers + Revert / Apply to Prefab, Game tab HUD scaling; main tree, not committed

**Done (uncommitted, for review):** `editor/diff_view.rs` (Proposals / History lines `plaza/lamp-1 · core.transform/position[0]: 4 → 6`, order summary over common IDs, `‹N bytes›`), `shader_editor.rs` (card clamped to the visible width, wrapped header / errors, `ScrollArea::both` source with a synced gutter), `graph.rs` zoom (wheel around the cursor, 0.25–2, zoom-aware hit tests / drags, Frame fits ≤100 %, `graph.zoom`, `observe editor.graph.zoom`), `world_panel.rs` Tags summary row (`TagUi.expanded`), core `ops_prefab.rs` + ACL `prefab revert|apply` + `prefab.revert|apply` commands + `editor/prefab_overrides.rs` markers (form labels / headers / Transform rows, cached per revision + selection), `game.rs` HUD scale (`hud_scale`, `scale_game_input`, 3 lines in app.rs). Tests: `followup_tests.rs`, graph zoom test, parity test, core `ops_prefab` tests. Docs: plan (FA entry under 執行紀錄 ▸ 後續 / follow-ups), scene-editor, editor-parity.

**Verification:** fmt / clippy -D warnings clean; workspace 661 tests = 660 pass + the known load-sensitive `editor_scenario_runs_in_background…` 250 ms assertion (3/3 alone), 4 ignored (648 + 13 new); editor-smoke ok:true (data/ DB deleted); editor-world-parity identical:true (1→13); street-editor-parity identical:true (8→16); build-street leaves content/street unchanged; captures `artifacts/captures/fa-*-{1080,768}.png` looked at; fresh-context review: 1 bug + 6 risks fixed (see plan). No release A/B, no perf claims.

**Next:** override markers inside arrays / JSON mode; UI Editor canvas zoom; History diff capture needs a `history.diff REV`-style view command.

**Gotchas added:** egui rebuilds a context's font atlas for every new pixels_per_point — quantize any scale fed into it. An overriding click area registered after a row's widgets steals their clicks (limit it to the label). `available_width()` inside the Inspector can exceed the visible width (clamp to `clip_rect`). PowerShell `[IO.File]::ReadAllText` with a relative path resolves against the process cwd (not `Set-Location`): use absolute paths (a failed run left empty files in the repo root). Other agents' cargo builds share the target dir: copy the exe aside (`target/fa-exe`) and check it contains the new strings before capturing.

## 2026-11-11 — Claude (Opus 5.5) — follow-ups B: interned runtime tags, `camera.blocker` component, VFX multi-key curves; committed on worktree branch `worktree-agent-acda373925c0f4e28`

**Done:** core `tags.rs` (`TagIndex` / `TagSet`, `CompiledWorld.tag_index`, re-interned by name in `RuntimeState::spawn`, invariant checked in `RuntimeState::validate`); FSM nearest-tag, trigger / interact filter scans and selector `tags` use ids. `camera.blocker` marker component (capability camera) replaces the `camera_blocker` tag (still blocks; `verify` diagnostics `deprecated_tag`); `ops::set_camera_blocker` / `migrate_camera_blocker_tags`, ACL `camera SEL blocker on|off` / `migrate camera_blocker`, CLI `axiom migrate [--preview]`, editor `object.camera_blocker on|off`, `world.migrate_camera_blockers`, Inspector render.mesh checkbox. VFX `size_curve` / `color_gradient` (2..8 keys) in CPU + GPU (uniform stride 512), `VfxEdit::SizeCurve/ColorGradient`, ACL `vfx ID size_curve|gradient .. | none`, VFX tab N-key editing. `perf_bench --generated-fsm AxP`. Docs: plan 後續 B, camera-follow, scene-editor, editor-parity.

**Verification:** fmt / clippy clean; workspace 660 pass / 0 fail / 4 ignored (648 + 12); editor-smoke ok:true; both parity scripts identical:true; build-street: content/street unchanged (no content used the tag); `verify_vfx_gpu` 15 cases / 6 curve / max err 2.1e-6. Release A/B FSM tag queries 8.05 → 2.64 ms step p50 (7 interleaved rounds); memory +24 B/entity (index added, strings kept). effects-smoke: all live checks pass, final 900-frame helper exceeds 60 s on this loaded machine (188 s alone in debug) — not a PASS.

**Next:** field-removal edit (curve removal rewrites the emitter); Hierarchy search via interned tags; per-domain layers.

**Gotchas added:** sharing one CARGO_TARGET_DIR between the worktree and a `git archive` base export collides on workspace-crate fingerprints (path crates hash without their path): cargo may call the other tree's artifacts fresh — touch sources and check the binary (e.g. grep a new string) before trusting an A/B exe. `view --capture` is asynchronous: wait for the PNG before closing the editor.


## 2026-11-11 — Claude (Opus 5.5) — follow-up: Profiler GPU timestamp timing + Play recording of mouse-look / screen pointer, committed on worktree branch

**Done:** new `gpu_timing.rs` (`GpuTimer`: 4-slot ring of query set / resolve / readback, async `map_async`, non-blocking `Maintain::Poll` collect, frames dropped instead of waiting; sections vfx_compute / shadows / world / vfx_draw / post / game_ui / ui). `render.rs` additive: request `TIMESTAMP_QUERY | TIMESTAMP_QUERY_INSIDE_ENCODERS` when the adapter has both, `begin` / `mark` after each pass group / `end` / `submitted`. `app.rs` enables timing only while `profiler.wants()`. Profiler: header GPU mean/max, "GPU (timestamp queries)" table (side by side with the CPU table when wide), honest unavailable reason; `observe editor.debug.profiler.{cpu,gpu}`. `AXIOM_GPU_TIMING=0` switch for A/B. Scenario ops `look {deltas}` / `pointer {kind,screen,aspect,additive}` (ordered with commands; tick == ticks allowed = after the last step); recorder records raw look deltas and used pointer events (moves only while dragging, coalesced per tick), one shared byte budget. `state_hash` drops `nav.grid.build_ms` / `cached` (made Street replays never match). RTS move updates the drag end even off-terrain. ADR `docs/adr-scenario-mouse-input.zh-TW.md`; docs scene-editor / editor-parity / user-guide / plan follow-up entry.

**Verification:** see the plan's follow-up entry (tests 655+1 flaky timing test re-run green, smokes, parity identical, MX150 Vulkan GPU numbers, captures `artifacts/captures/fc-profiler-{1080,768}.png`, release A/B, fresh-context review fixes).

**Next:** pass-level `timestamp_writes` fallback for adapters without INSIDE_ENCODERS; a Profiler toggle for GPU timing; give the bottom dock more height for the Profiler at 768.

**Gotchas added:** wgpu map callbacks also fire inside other polls / submits (e.g. the screenshot's `poll(Wait)`), so a readback ring must collect MAPPED slots even when none is still MAPPING (found by the release measurement; fixed). `state_hash` must not contain wall-clock or process-cache fields; check new system metrics. FPS look only reaches the hashed transform on the next step. Release builds in a fresh worktree take ~35 min with -j1.
## 2026-11-10 (night) — Claude (Opus 5.5) — editor M10: revision authors, change ghosts, field-wise conflict merge, Copy Context for AI in right-click menus; plan complete; not committed

**Done (uncommitted, for review):** core `store.rs`: `Author` + nullable `revisions.author` (added on open inside the IMMEDIATE tx), `set_author`, `history` rows carry `author` / `proposal` (from `proposals.resolved_rev`, new index `proposals_resolved_rev`), `revision_json`, `proposal_raw` / `proposal_edits`, `proposal_conflicts`, `resolve_proposal {keep, expected_rev}` (field-wise 3-way merge in the approval tx; keep needs expected_rev; `resolved_rev` only when something changed). New `ops_merge.rs` (`merge_view` / `merge_worlds` / `merge` / `apply_edits`). ACL read `conflicts N`; `history` lines end with `by=` / `proposal=#`. CLI `resolve --merge --keep PATH --expected-rev N`; CLI + bridge connections record `agent`. Runtime: writer ops carry the author; `App.requester` (bridge `editor_view {command}` writes = agent); `world::compose_matrices`; editor `ghost.rs` (boxes per (source, rev) on a job, drawn ≤64), `merge.rs` (merge window, `merge.open|pick|commit|cancel`), History author chips, Proposals Ghosts / Merge…, Inspector stale draft Merge…, viewport right-click menu, Hierarchy menu Copy Context for AI, `view.ghosts` / `ghost.show`, `observe editor.ghosts|merge`. Docs: plan (M10 entry, 補記, final summary), scene-editor, editor-parity.

**Verification:** fmt / clippy -D warnings clean; `cargo test --workspace` 648 pass / 0 fail / 4 ignored (636 + 12). editor-smoke ok:true (data/ DB deleted); editor-world-parity identical:true (1→13); street-editor-parity identical:true (8→16); build-street leaves content/street unchanged. Old/new exe on one DB both ways (pre-M10 release exe, copied to `target/m10-old` and deleted after the check). Demo steps 8/9 over the bridge on Axiom Town with captures `artifacts/captures/m10-{ghost,merge,history}-{1080,768}.png` (looked at). Two fresh-context reviews (findings fixed / documented in the plan). Release measurements: see plan M10 entry.

**Next:** finer merge units (nested fields, prefabs), prefab-inheritance semantic conflicts, keep the stale draft until the merge write's result arrives (narrow CAS window), merge for resource/material/prefab drafts; follow-ups listed in the plan's final summary.

**Gotchas added:** a correlated subquery over `proposals` without an index made `history 64` 45× slower (rows hold whole edit batches) — measure SQL changes in release. Town fixtures must load through `ContentPackage::load` (glb paths are package-relative). The capture script lives in session scratch (`m10-demo.ps1`: seeds `target/m10-qa-*`, deletes it after).

## 2026-11-10 (later) — Claude (Opus 5.5) — editor M8: Console, Event Trace, Profiler, Play recording + 1366×768 fixes, not committed

**Done (uncommitted, for review):** Step 0: Inspector Transform rows share the visible width (label above the fields when narrow), Hierarchy toolbar collapses Add to an icon and moves overflowing commands into "…". New `editor/debug.rs` (Console 512-entry ring: editor messages / problems with object links / runtime faults / game output / Play events, level-source-text filter, click = `console.open SEQ`; Event Trace 2048-entry ring of gameplay trace + cross-package events + FSM state changes grouped by tick, pause / filter / clear / click; Profiler: main-loop phases per frame (240-frame window), per-system `step()` ms via opt-in `WorldRuntime::set_system_profiling`, debug/release chip, explicit "GPU timing unavailable"), `editor/record.rs` (`play.record [NAME]` → `examples/NAME.scenario.json`, never overwrites, new scenario assertion `state_hash`), Live Inspector health. Layout version 3 (Console beside Assets; old current layout kept as the first free "Previous"/"Previous N"). Commands `window.console|profiler|trace` (Ctrl+Shift+1/2/3), `console.clear|filter|open`, `trace.pause|clear|filter|open`, `profiler.pause|reset`, `play.record`; `observe` → `editor.debug`. Runtime: `RuntimeSystem::uses_screen_pointer` (nav, rts), `Events::recent()`, `Renderer::timestamp_query_supported`.

**Verification:** fmt / clippy -D warnings clean; workspace 626 pass / 0 fail / 2 ignored (613 + 13, plus the ignored release measurement `measure_m8_debug_hooks`); editor-smoke ok:true (data/ DB deleted); editor-world-parity identical:true (1→13); street-editor-parity identical:true (8→16); build-street leaves content/street unchanged. Record→replay: app test (keys, pause+step, bridge choose, live inspector) hash identical; real debug exe E2E via bridge at both window sizes: editor hash = `axiom scenario` hash (final run: d43f3a6d7833c683 at 671 ticks, df37e4e4afc0278c at 745 ticks). Captures `artifacts/captures/m8-{console,trace,profiler}-{1080,768}.png`, `m8-step0-{before,after}-768.png`. Release: exe-level A/B vs 1e1759b (7 interleaved rounds, slow-frame p50) is noise-bound (same exe varies 3x), no claim; direct release measurement of the added work: idle Play collect 0.6 µs/frame, observe JSON 5.9 µs/frame, per-system timing +5.5 µs per fixed step only while the Profiler is visible. Fresh-context review: 4 bugs + 3 risks fixed (see plan).

**Next:** GPU timestamp queries (renderer feature + readback); Console dump over the bridge; system-internal faults (fsm/trigger) into the Console; keep errors from being evicted by event spam.

**Gotchas added:** `add_sized` cannot shrink a DragValue below `spacing.interact_size.x` — set it in the row's scope. Selectable labels inside a row made clickable with `.interact(Sense::click())` take the click; set `interaction.selectable_labels = false` for such lists. The atlas font has no "▾"/"ⓘ" glyphs (they render as boxes) — use the ChevronDown icon. Editor recording dir is `examples/` relative to the cwd; QA runs must delete their files. `restore_checkpoint` rebuilds the runtime with the same `runtime_session` but sequences from 0. Scripts (session scratch): `m8-e2e.ps1`, `m8-ab.ps1`, `cap.ps1`.


## 2026-11-10 — Claude (Opus 5.5) — editor M9: Input Map, Localization, Animation (ability events), VFX curve/gradient tabs + material shader source check, committed on worktree branch `m9-editors`

**Done:** core `ops_tuning.rs` (`edit_input`, `input_conflicts`, `edit_localization`, `loc_issue`, `edit_ability_event`, `edit_vfx`, `set_shader_source`) + ACL verbs `input` / `loc` / `ability` / `vfx` / `shader` (`acl::tuning_command_edits`). Runtime: `AnimationSystem::begin_scrub/end_scrub` (pose swap, cached when the playhead is still), `shader::error_location`. Editor: `tuning.rs`, `input_map.rs` (press-a-key capture, conflicts), `localization.rs` (virtual keys × locales grid, missing / untranslated, filter), `anim_timeline.rs` (clip scrub preview in the Scene view, `action.abilities` event markers add / drag / cue / delete, windows), `vfx_editor.rs` (size curve handles, two-stop gradient), `shader_editor.rs` (WGSL with line gutter, background Check job, error line marked). Commands `window.input_map|localization|animation|vfx`, `input.edit|capture`, `loc.edit|filter`, `ability.edit`, `anim.target|scrub`, `vfx.edit|select`, `shader.edit|check|cancel_check|draft`; `observe editor.tuning`. Shared files touched additively only. Docs: plan M9 entry + 補記, scene-editor, editor-parity rows.

**Verification:** fmt / clippy -D warnings clean; `cargo test --workspace --no-fail-fast` 623 pass / 0 fail (613 + 10); editor-smoke ok:true (data/ DB deleted); editor-world-parity identical:true (1→13); street-editor-parity identical:true (8→16); build-street leaves content/street unchanged. Captures `artifacts/captures/m9-*-{1080,768}.png` (worktree) looked at. No release A/B (no perf claims). Fresh-context review: 4 bugs + 5 risks fixed, 1 judged not a bug (coalesce), the rest recorded (see plan).

**Next:** merge with M8 (adjacent additive lines in Dock enum / layout ALL / commands table); input action rename with reference fixes; CSV import/export for localization; multi-key VFX curves need an Emitter + GPU change first.

**Gotchas added:** egui hit-tests a press against *last* frame's widgets — a button enabled by text typed in the same frame cannot be clicked yet (tests need an idle frame; real users are fine). A checkbox toggled on the release frame shows in cached rows only after the next frame. Clicks near the bottom of a 1700×1100 harness land in the status bar — use a taller screen for bottom-strip tabs. Harness clicks hover one frame before pressing (tooltips). Port 4481 may be held by the M8 agent's perf exe: the capture script takes `-Port`. Capture script: session scratch `m9-captures.ps1`.

## 2026-11-10 — Claude (Opus 5.5) — editor M-UI: visual redesign (theme, icon atlas, panel chrome, pills, cards, Create Group, render counters), not committed

**Done (uncommitted, for review):** `editor/theme.rs` (palette + editor egui style, cards, pills, icon buttons, drop-downs that open in headless tests, accent enabled box, rounded-corner mask), `icons.rs` (106-icon atlas `assets/editor-icons/atlas.png` built by `scripts/build-editor-icons.ps1` with headless Edge; `Icon` enum index lookup; uploaded once), `chrome.rs` (two-row top bar: logo + menus; world ▾, scene ▾, REV / writing N, undo/redo, Run ▾ (Game tab / Play Maximized) / Pause / Step / Stop, Agent API from bridge atomics, gear; status bar with Draw / Tris (renderer `FrameStats`), GPU alloc (2 s), Edit / Play Mode), `panels.rs` (tab icons painted over title padding, "…" panel menu = window.close / layout.reset, no tab X). Hierarchy toolbar / filter / type icons / 26 pt rows; Scene pill toolbar, inset rounded view, FPS chip, Frame / Fullscreen (`view.fullscreen`); Inspector Entity / section / component cards with "…" menus, two-column forms, closed-object summaries; Assets breadcrumb / slider / filter; `graph.frame`. New op `ops::create_group` + ACL `group SEL [id=ID]` + `object.group` (Ctrl+G). Layout version 2 (bottom = Assets / Problems / History, Graphs beside Scene, other tool tabs on demand; Classic built-in; old saved layout migrated once and kept as "Previous"). Codex redrew `scale` and simplified `local/mesh/prefab/camera-follow/skeleton/localization`, added `list` + `chip` (lint clean). `AXIOM_WINDOW_SIZE=WxH` for QA. Docs: plan M-UI entry (ADRs, evidence, A/B, review, limits), scene-editor, editor-parity.

**Verification:** fmt / clippy -D warnings clean; `cargo test --workspace --no-fail-fast` 613 pass / 0 fail (was 602); editor-smoke ok:true (data/ DB deleted); editor-world-parity identical:true (1→13); street-editor-parity identical:true (8→16); build-street leaves content/street unchanged. Captures `artifacts/captures/mui-*-{1080,768}.png` (logical 1920×1080 / 1366×768 at this machine's 150% scale) compared with the mockup. Release A/B vs 95882b8 (3 interleaved rounds): UI phase within noise, frame CPU minus acquire +0.3–0.8 ms (not decomposed), memory +~1 MiB WS. Fresh-context review: 1 bug + 5 risks fixed (see plan).

**Next:** Graphs zoom; Tags summary chip like the mockup; icons on floating-window tabs; decompose the +0.5 ms frame CPU (tessellation?); give the Assets slider / view buttons stable IDs.

**Gotchas added:** a child `Ui` (`new_child`) consumes one of the parent's auto IDs — create it every frame or every widget after it changes ID between frames and clicks are lost (press and release hit different IDs). `with_layout(left_to_right)` inside a right-to-left parent takes the whole remaining width (use `horizontal`, which keeps the direction). A new egui `Grid` discards its first pass (`request_discard`): the app's `editor_actions = editor.draw(..)` keeps only the last pass, so a click in that frame is lost (avoid Grids in frequently-new places). This machine is 150% DPI: the editor's logical screen is ~1280×720; `AXIOM_WINDOW_SIZE=2880x1620` gives a logical 1920×1080 window. `generate_allocator_report` is `None` on Vulkan (GPU alloc n/a is correct). Bash heredocs with `'` or backticks inside `node -e` strings get mangled here; write scripts with the Write tool. Measurement scripts (session scratch): `mui-captures.ps1`, `mui-ab.ps1`.

## 2026-11-09 (evening) — Claude (Opus 5.5) — editor M4: Game tab, Play inside the editor, pause / step / time scale, read-only live Inspector, camera preview, not committed

**Done (uncommitted, for review):** new `editor/game.rs` (+ `game_tests.rs`): `game` dock tab (in the built-in layouts beside Scene) composing the runtime's camera views into its letterboxed body (`fit`, `compose`; Free / 16:9 / 4:3 / 1:1 in prefs `game_aspect`), view-only camera dropdown (`game.camera`), Set as Main Camera (`game.main_camera` = `ops::make_main_camera` = ACL `camera main ID`), budget ≤ MAX_CAMERAS (Scene, Game, preview; dropped counted). Play now keeps the editor: game UI in a second egui Context (screen = game area) drawn by a second `egui_wgpu::Renderer` (render.rs `game` overlay param); input only after a click in the game (Esc / click elsewhere / tab hidden / focus loss release; editor keeps only `play.*` shortcuts; cursor kept on the game area while locked); `play.maximize` keeps the old full-window preview. Commands `play.stop|pause|step|time_scale|maximize`, `game.aspect|camera|main_camera`, `view.camera_preview`, `window.game`; toolbar Stop / Pause / Step / scale / tick; `App::advance` (scaled accumulator, cap 12 × scale). Play = editor read-only (`CONTENT_COMMANDS` blocked with reason, host refuses writes `play_read_only`); Inspector Live (read-only) panel (runtime transform + `WorldRuntime::inspect_entity` = every enabled `CAP.inspect {"id"}`, 4 Hz, only while drawn); Inspector camera preview hole (docked, wholly visible only; Inspector paints its own background). `observe editor.play` / `editor.game`, `discover editor_game`. CJK font read once and shared `from_static`. Game EXIT in the editor stops Play. Docs: plan M4 entry + revision note, scene-editor, editor-parity (rows + changed behaviour). No GAP in acceptance-street closes.

**Verification:** fmt / clippy -D warnings clean; `cargo test --workspace --no-fail-fast` 552 pass / 0 fail (538 + 14); editor-smoke ok:true (its data/ DB deleted); editor-world-parity identical:true (1→13); street-editor-parity identical:true (8→16); build-street leaves content/street unchanged. GPU captures (debug, isolated street DB) `artifacts/captures/m4-{game-16x9,game-4x3,paused-toolbar,inspector-readonly,camera-preview}.png` looked at; pause 1.5 s tick 1336→1336, Step →1337. Release A/B vs HEAD b02ce69 worktree build (`artifacts/perf-scratch/m4-baseline-b02ce69` vs `m4-current`), 2 interleaved rounds: idle (Game hidden) within noise; Play in tab CPU minus acquire 1.48–1.68 ms vs old full-window 0.76–0.82 ms (+~0.8 ms editor UI + 2nd context); Maximized = baseline; working set ~20–40 MiB lower (font sharing, inferred). Fresh-context review: 5 bugs + 7 risks fixed (see plan entry).

**Next:** HUD scaling to the game area, game context platform output (cursor icon / clipboard), M5 Assets browser; prefab override markers (rest of M3).

**Gotchas added:** `Get-Content -Raw` without `-Encoding utf8` + WriteAllText(UTF-8) mojibakes non-ASCII on this cp932 machine (repair: encode with cp932, decode UTF-8, fix the few lossy chars). A release build in a worktree with the shared `CARGO_TARGET_DIR` leaves `target/release/axiom.exe` = the worktree's exe and the main tree's next build may say "Finished" without relinking — check exe hashes before measuring. egui epaint copies owned font bytes per context (`FontData::from_static` avoids it). `frame.last_slow` only holds frames > 16 ms; when acquire drops to ~15 ms the samples are the slower frames. Measurement scripts (session scratch): `m4-captures.ps1`, `m4-ab.ps1`.
## 2026-11-09 (evening) — Claude (Opus 5.5) — editor M7: UI Editor tab + data-driven UI effects, committed on worktree branch `worktree-agent-a8d13e8f68e03baab`

**Done:** core `ui.document.effects` (`UiEffect`, compile → `CompiledGameplay::effects`, reuses `tween::Ease`), `ops_ui.rs` (region / style / button command / widget fields / effect add-set-edit-remove), ACL `ui place|style|button|effect …` (+ `acl::ui_command_edits`). Runtime `ui_effects.rs` (system `ui.effects` phase 96, fixed slots, budget 16 running with dropped counter, armed session-start show effects, hot reload by ID, `checkpoint_ready` refusal while running, new `RuntimeSystem::restored` hook, `observe ui_effects`, `discover ui_effects`); `bound_ui` refactored into `draw_regions(Surface)` + `draw_canvas` + per-widget effect visuals; styled progress shows "value / max"; `Gameplay::read` borrows. Editor `ui_editor.rs` (UI Editor tab beside Scene: canvas drag between 9 regions = 1 revision, Region/Style/Command/Fields/Effects panel, ▶ Preview, locale preview + missing strings, nameplate strip), 11 `ui.*` commands, parity + egui tests. `examples/town-ui-effects.{acl,scenario.json}`. Docs: `docs/ui-effects.zh-TW.md`, plan M7 entry (ADR 7a–d, evidence, measurements, review), parity rows, scene-editor, tweens note.

**Verification:** see plan M7 entry: workspace tests 556 pass / 0 fail; clippy/fmt clean; editor-smoke ok:true; editor-world-parity / street-editor-parity identical:true; build-street unchanged; town-dance 6/6, street 21/21, town-ui-effects 5/5; captures `artifacts/captures/m7-*.png` (worktree) looked at. Release A/B vs b02ce69 exe (M4 agent's build): headless 100k-step medians within noise; UI Editor tab UI phase ~1.45 ms p50.

**Next:** merge note — M4 also edits `bound_ui` / `ui.rs` for the Game tab: `Surface { area: Some(rect) }` in `bound_ui::draw_regions` already anchors the HUD inside a rect. Possible follow-ups: canvas zoom (100%), image widgets in the canvas (needs off-thread PNG load), editing `when` conditions in the effect form.

**Gotchas added:** PowerShell `Set-Content -Encoding utf8` writes a BOM and mangles non-ASCII — use `[IO.File]::WriteAllText(…, UTF8Encoding($false))` or the Edit tool. `R` is a PowerShell alias (Invoke-History): don't name helper functions `R`. In egui 0.31, widgets inside a layer moved with `set_transform_layer` still win hit tests (selectable labels steal clicks even with `Area::interactable(false)`) — read the raw pointer instead. Release build of `axiom` took 36 min with other agents compiling.
## 2026-11-09 (night) — Claude (Opus 5.5) — editor M6: state machine graph + rule table + behavior templates (worktree branch, committed)

**Done (branch `worktree-agent-a1917b2856104aa86`):** core `ops_graph.rs` (re-exported from `ops`): fsm machine create/remove, `fsm_edit` (`FsmEdit` state add/remove/rename/set, initial, transition add/remove/move/set), `fsm_set_node` (positions in the new `editor.layout` resource, registered in core with budgets; runtime never reads it), `fsm_add_agent`, `add_behavior` (patrol/guard/dialogue), `new_rule`/`set_rule`/`program_selection`, `fsm_problems`. ACL verbs `fsm …` and `behavior …` (rules use existing `append|remove|reorder resources[id=behavior.program] rules` / `set rules[id=..]`). Runtime: `FsmSystem::agent_states()`, `fsm::editor_kinds` (kind templates + typed schemas next to the validator). Editor: new `editor/graph.rs` (self-made canvas — snarl's unordered pin-pair wire set can't hold ordered / duplicate / `*` transitions; ADR in plan), `graph_tests.rs`; Graphs tab = State machine / Rules / Overview; side panel typed forms (kind dropdown + M3 `form::show`), live commit, drag = 1 revision on release; Problems STATE MACHINES section; Inspector ▸ Behavior dropdown (FSM Agent / Patrol / Guard / NPC Dialogue dialogs with ACL line) + fsm.agent header Edit Graph; commands `behavior.*`, `graph.*`; `editor_view open graph:M | rules:ID`; `observe editor.graph`; Play preview overlay window with live states (one call in app.rs; Graphs tab highlights while `previewing` once M4 lets it draw). Docs: plan M6 entry, scene-editor, editor-parity, acceptance-street (GAP-8 rule table).

**Verification:** fmt / clippy -D warnings clean; workspace 553 pass / 0 fail (538 + 15); editor-smoke ok:true (worktree data/ DB deleted); editor-world-parity identical:true (1→13); street-editor-parity identical:true (8→16); build-street leaves content/street unchanged; CLI `axiom scenario examples/town-dance.scenario.json` ok before and after `fsm lumi state add rest; fsm lumi transition add greet rest` (+ in-process egui test). Release A/B (base b02ce69 rebuilt locally into `artifacts/perf-m6/base`, M6 in `artifacts/perf-m6/m6`, Graphs tab visible, 20 slow-frame p50, interleaved, other agents compiling): UI phase 1.80/1.90/1.89 ms base vs 1.26/1.59/1.60/1.73 ms M6 — noise, no claim; private memory 447–449 vs 449–479 MiB (two of four M6 runs higher, not decomposed). GPU captures `artifacts/captures/m6-graph-{lumi,new-state,rules,play}.png` looked at (fixed: cramped single-row layout → layered columns, node text clipping, rule rows monospace + scroll). Fresh-context review: 4 bugs + 7 risks/nits, fixed (same-frame whole-resource writes erased each other → scratch world; stale indices mid-interaction; drafts tied to indices; drafts dropped on selection change; dialogue refused existing event; per-frame program clone; component copies in checks; leftover drag state; weaker checks than runtime; observe problems stale; layout leftovers).

**Next:** zoom / fit-to-view on the canvas; narrative.graph editing; nested `all` conditions edited as JSON only; M4 merge: verify the Graphs tab highlight in the Game view path (the overlay window can then go).

**Gotchas added:** PS 5.1 `Get-Content -Raw` without `-Encoding utf8` reads ANSI and `Set-Content -Encoding utf8` writes a BOM — a round trip mangled `▸`/`±` in a Rust source; use `[IO.File]::ReadAllText/WriteAllText(path, UTF8Encoding($false))`. `R` is an alias of Invoke-History (don't name a PS function R). egui `menu_button` cannot be opened in headless egui tests — use a ComboBox for clickable pickers. New egui Windows need two frames before their rects are stable. Graph canvas: the worktree `$env:TEMP` after env.ps1 is `D:\rust_learn\.tools\tmp`.
## 2026-11-10 — Claude (Opus 5.5) — editor M5: Assets browser (worktree branch worktree-agent-a1bda56dfb745d191, committed, not merged)

**Done:** core `assets.rs` (asset kinds = existing keyed maps: animation.library/assets, ui.document/images, render.shaders materials/shaders, prefabs, fsm.machines, audio.library/clips, singletons ui.document / input.bindings; `list`, `usages` incl. prefab instances, `reference_counts`, `discover assets`), `ops_assets.rs` (`place_asset`, `create_asset`/`NewAsset`, `rename_asset`, `free_asset_id`), ACL `assets [KIND]`, `usages KIND:ID`, `asset place|create|rename`; typed REFS + `render.material/id`. Editor: `asset_browser.rs` (Assets tab rewritten: kind/folder tree, search, virtualized grid/list, details + Find Usages columns, drag to Scene / typed reference fields, New… dialogs in options.rs, Assets menu, `asset.*` commands), `thumbs.rs` (one `jobs::Job` at a time; content-hash disk cache `<db stem>.thumbs/`; GPU off-screen render + readback on the worker via cloned wgpu Device/Queue, Poll loop; LRU 64 textures; 4 uploads/frame; lazy batches of 24 for visible cells, paused after cancel), `set_gpu` hook in app.rs, `examples/verify_thumbnails_gpu.rs`. `Editor::instantiate_prefab` replaced by `place_asset` (parity test kept). Docs: plan M5 entry (spike, evidence, A/B, review, limits), editor-parity rows, scene-editor, acceptance-street.

**Verification:** fmt / clippy -D warnings clean; `cargo test --workspace --no-fail-fast` 555 pass / 0 fail (538 + 17); one earlier run had `editor_scenario_runs_in_background…` fail its 250 ms frame assertion under concurrent builds (passed 3/3 alone and in the final run). editor-smoke ok:true; editor-world-parity identical:true (1→13); street-editor-parity identical:true (8→16); build-street leaves content/street unchanged. GPU: `verify_thumbnails_gpu` on MX150 renders 4 glbs + material sphere (PNGs looked at); live editor generated 4 thumbnails on the GPU, second start all cache hits. Captures `artifacts/captures/m5-{browser,placed,usages}.png` looked at (fixed: details panel overflowing the status bar in a short dock, clipped labels). Release A/B vs b02ce69 (headless editor frame): no measurable difference, noisy. Fresh-context review: 11 items fixed, 4 documented (see plan).

**Next:** merge (coordinator). Possible: material thumbnails through the real material shader, glTF external dependency hashing, thumbnail cache cleanup, extension-type reference hooks (RTS recipe prefabs) so rename can fix them, clip choice on model drop.

**Gotchas added:** a tab body with SidePanel/CentralPanel `show_inside` can paint past the dock (over the status bar) in the real window though not in headless tests; keep tall content inside a ScrollArea. `Maintain::WaitForSubmissionIndex` holds the device fence while waiting (blocks other threads' submits); poll with `Maintain::Poll` from workers. PowerShell double-quoted strings eat `` `r `` / `` `d `` in Rust doc text (a bare CR broke a doc comment).

## 2026-11-09 (late night) — Claude (Opus 5.5) — editor M3: Inspector 2.0 (typed forms, live apply, arrays, mixed values, option dialogs, play_on), not committed

**Done (uncommitted, for review):** core `typed_schema.rs` (typed schema derived from registry description text + default value + small ref table; `discover typed:ID`), `ArrayEdit::Move` + ACL `reorder SEL F FROM TO`, `ops::reset_component` + ACL `reset SEL COMPONENT` (prefab instance → drop override; camera keeps `active`). Editor: `form.rs` rewritten (cached `Spec`, ranged/unit drags, enums, colour, Euler, entity picker + Hierarchy drop, event/resource-key dropdowns, arrays ▲▼+x / Add item paged at 32, JSON fallback, field filter, tooltips); Live Inspector (`prefs.live_inspector`, commit when nothing held/typed, `Draft::mark_committed`, waits while `saving>0`, `apply_staged` keeps an in-progress edit, Esc cancels, light/mesh draft preview in `render_frame`); mixed values "—" (`MixedCache`); component header (Enabled, Reset, Copy/Paste, Remove, Make Main Camera, ▶ Play → `Action::PlayClip`); Resource inspector typed + live + arrays; `options.rs` create dialogs (interact, tween clip incl. play_on, audio source, new audio clip ID, follow path, nav agent, camera follow) with live ACL line; timeline Play on (bind/unbind); `editor_view open component:ID|options:COMMAND`; `discover editor_inspector`. Docs: plan M3 entry (ADR, evidence, measurements, limits), editor-parity, acceptance-street (GAP-8/10/14 closed), scene-editor.

**Verification:** fmt / clippy -D warnings clean; `cargo test --workspace --no-fail-fast` 538 pass / 0 fail (518 + 20); editor-smoke ok:true (data/ DB deleted); editor-world-parity identical:true (1→13); street-editor-parity identical:true (8→16); build-street export unchanged; GPU captures `artifacts/captures/m3-*.png` looked at. Release A/B vs `artifacts/perf-scratch/m2c-current` (HEAD 4c02c00), 2 interleaved rounds: street UI p50 0.85→0.92 ms (consistent small increase, not decomposed), typed form open 1.10/1.47 ms; gen4096 within noise, form open ≤5.4 ms p50 / 7.0 max. Fresh-context review: 4 bugs + 3 risks fixed (see plan entry).

**Next:** prefab override markers / per-field Revert / Apply to Prefab (rest of plan M3), M4 Game view (Play hides the Inspector), optional-field add in forms, tighten derived schemas where text is ambiguous (vfx enums).

**Gotchas added:** egui Windows/Areas lay out invisibly on their first frame — rects from that frame are wrong in tests (draw one more frame). Bundled fonts lack ✕ ▾ ▸ (show as boxes); ▲ ▼ ▶ — ✓ work. Inspector fields far down are clipped in 1280×900 tests: load the "Tall Inspector" layout. Measurement scripts (session scratch): `m3-live.ps1` (captures + phases, `-Typed`), `m3-ab.ps1`; release exe copy `artifacts/perf-scratch/m3-current`. Don't write files with .NET `[IO.File]` relative paths from PowerShell (its CWD differs → stray empty files).
## 2026-11-09 (late) — Claude (Opus 5.5) — editor M2c: dockable panels + saved layouts, not committed

**Done (uncommitted, for review):** `egui_dock =0.16.0` (egui ^0.31 per crates.io; no `serde` feature; +3 lock packages). New `editor/layout.rs` (tab names, own persisted spec v1, built-ins Default / Tall Inspector, reopen rules, fingerprint, `Layout`), `editor/dock_tests.rs`. Every panel is a dock tab (`Dock` enum extended: hierarchy/scene/inspector/world + old bottom tabs); `TabHost` in ui.rs; World window → `world_tab` (floating by default). Commands `window.hierarchy|scene|inspector`, `window.close [TAB]`, `layout.save_as|load|delete NAME`, `layout.reset`, Window ▸ Layouts. Prefs `layout` (raw JSON, bad → Default + status notice) / `layouts`; old `dock` still honoured. `editor_view {dock}` opens/focuses any tab; `observe editor.tabs` + `scene_visible`; `discover editor_layout`. Scene hidden → `RenderFrame.draw_world=false` (no extraction / world passes; UI pass clears). Renderer `last_acquire` → slow-frame phase `render_present_acquire_wait`. Docs: plan M2c entry (ADR + measurements), parity + scene-editor docs.

**Verification:** fmt / clippy -D warnings clean; workspace 518 pass / 0 fail (511 + 7); editor-smoke ok:true (its data/ DB deleted); editor-world-parity identical:true; street-editor-parity identical:true; captures `artifacts/captures/m2c-{default,tall-inspector,custom-split,scene-closed}.png` looked at. Release A/B (2 interleaved rounds, baseline exe `artifacts/perf-scratch/baseline-32b23a2`): UI/extract phases unchanged within noise on street and gen4096; Scene hidden cuts extract to ~0 and render CPU (minus acquire) ~1.3 → ~0.6 ms. Memory unchanged.

**Next:** M3 Inspector 2.0. Possible dock polish: minimum split sizes, `game` tab in M4 (same composition as Scene).

**Gotchas added:** egui_dock `Node` fraction = share of the LEFT/TOP child (its doc says "old node", wrong for Split::Left/Above); build trees with Split::Right/Below only. Default `TabViewer::id` uses the title — override it when titles carry counts. A tab's ScrollArea with `scroll_bars [false,false]` still wraps the body. Don't `Stop-Process cargo` broadly (auto-mode refuses; Codex may be building). Measurement scripts: `C:\Users\gino\AppData\Local\Temp\claude\...\scratchpad\m2c-live.ps1` / `m2c-ab.ps1` (session scratch, not in repo).

## 2026-11-09 (night) — Claude (Opus 5.5) — editor-only street gaps: tags, World panel, add component, arrays, events, multi-edit, Euler (GAP-1/3/8/9/10/11), not committed

**Done (uncommitted, for review):** new `axiom-core/src/ops_world.rs` (re-exported from `ops`): `edit_tags`, `known_tags`, `requirements` (type capability + same-capability systems that read it + their `after` systems), `add/remove_capability` (`capability_in_use`), `add/remove_system` (`system_in_use`), `create/remove_resource` (`default_value`: ops presets / serde defaults / `{}` validated; `no_default`), `set_world_id/title`, `add_component` (+ requirements; `component_exists`), `component_requirement_edits`, `edit_array` (`index_out_of_range`), `declare_event` + `undeclared_event`, `set_rotation`, `set_fields`; `Placement.rotation` (`rot=`). ACL verbs `tag`, `world id|title`, `capability`, `system`, `resource create|remove`, `add`, `append`, `insert`, `remove SEL F I`, `event declare`, `rotate`; `set` of a resource list that loses items warns (`warnings`, items matched by id/event, nested lists checked); commit errors about undeclared events get "declare it first: event declare NAME"; `set …/99` hints `append`. Editor: Inspector tag chips (suggestions incl. trigger/interact filter tags, multi-select, cached per revision+world version), Window ▸ World (`window.world`, World menu; rows cached per revision; resources open in Inspector), Resource inspector form mode, Add component lists all components and adds what they need (no default → JSON draft, Stage adds requirements), multi-object transform/form edits (`multi_object_edits`, same-type fields only, no mixed-value display), Problems ▸ Declare event (writes declaration + waiting draft in one revision); commands with `arg` (Command.arg, `run_command_with`, `editor_view {arg}`, `axiom view --arg`). Street seed `00-seed.apply.json` → `00-seed.acl`; 4 `set …/tags` → `tag`; export unchanged. `scripts/editor-world-parity.ps1` (empty world, 12 editor commands vs ACL). Docs: editor-parity rows + remaining AI-only table; acceptance gaps status + live section. Tests 492 → see below.

**Verification:** fmt / clippy -D warnings clean; `cargo test --workspace --no-fail-fast` 511 pass / 0 fail (492 + 19); `build-street.ps1` rebuild leaves world.json / manifest.json byte-identical, `tests/street.rs` pass, street scenario 21/21 (CLI); `editor-smoke-test.ps1` ok:true (its data/ DB deleted); `editor-world-parity.ps1` (real GPU editor, empty world, 12 steps) identical:true rev 1→13, 4,721 B, 309–1,085 ms/step; captures `artifacts/captures/editor-world-panel.png`, `editor-resource-form.png` looked at. Debug unit-test timing, street world, whole editor frame p50 closed 2.1/3.0 ms vs World open 2.6/3.0 ms (2 interleaved runs, noisy, not a GPU measurement); row builds 1. Fresh-context review found 7 items; fixed: Declare event lost the draft (now declare + draft in one revision), Add component combo ignored label/transform dirtiness, multi-edit wrote fields into mismatched shapes (box vs capsule), typed World id/title overwritten by new revisions, tag input cleared on refusal, stale open_component_after, cache keyed by Arc address; warning wording for id-less changed items left (documented).

**Next:** GAP-8 editor half (array add/remove in forms), mixed-value display for multi-edit, GAP-14 (`play_on` UI, creation options), GAP-4 binding payload templates.

**Gotchas added:** egui ComboBox items below the popup's scroll height are not clickable in egui tests (pick an item near the top). Inspector writes are staged → `apply_staged` resets drafts, so any write while a draft is dirty loses it unless the draft's edits go in the same batch. Dropping a world Arc off-thread can let a new world reuse its address: cache by an editor `world_version`, not `Arc::as_ptr`.

## 2026-11-09 (evening) — Claude (Opus 5.5) — final acceptance: street demo + gaps report (plan-engine-components item 9), not committed

**Done (uncommitted, for review):** `content/street` (Axiom Street / 黃昏街口) + `Play Street.cmd` (debug, `data\street.sqlite`). The world is not hand-written: `content/street/build/00-seed.apply.json` (typed `apply`: world id/title, capabilities, `behavior.execute`, empty shells of behavior.program / render.environment / nav.grid / narrative.graph / ui.document — GAP-3, no editor/ACL path) + six ACL stages (293 statements, one revision each) replayed by `scripts/build-street.ps1` (fresh DB under `target/street-build`, verify, export world.json + manifest). Contents: road loop with 3 prefab cars (headlights, engine audio) that pause at red via per-car stop-line triggers → rules → `path.pause` and resume on green; signal = 3 once tween clips chained by `on_finish` + rule `delay`; 5 sidewalk walkers on paths + 1 nav agent crossing on red; NPC Ming and barista with `interact.target` dialogue; cafe (blocker walls, physics.collider lintel/roof as camera blockers, door hinge tween + creak + E toggle, doorway trigger that bounces the player while closed, inside trigger → HUD 「你進入了咖啡廳」, ambience, camera.follow.set); player = click-to-move `nav.agent` + `camera.follow` (GAP-2: action.actor owns its camera). `examples/street.scenario.json` (3000 ticks, 20 intermediate + 21 final assertions). Tests `crates/axiom-runtime/tests/street.rs` (replay script == exported file; scenario). Scripts `street-editor-parity.ps1` (real GPU editor via editor_view vs ACL, 8 steps, export byte-identical) and `street-smoke-test.ps1` (release game, 4 captures driven by nav.go / interact.use). Docs `docs/acceptance-street.zh-TW.md` (parity table, 23 gaps with severity/owner, how to run, perf), parity doc reverse-direction note, plan item 9, perf-baseline section. No engine code changed.

**Verification:** fmt / clippy -D warnings clean; `cargo test --workspace --no-fail-fast` 492 pass / 0 fail (490 + 2); pack verify ok; `axiom scenario examples/street.scenario.json` ok (CLI and test); editor parity identical:true (rev 8→16 both); release GPU captures `artifacts/street-20261109-125548/{street,talk,door,room}.png` looked at; editor gizmo captures `artifacts/captures/street-editor-{crossing,gizmos}.png`; `editor-smoke-test.ps1` ok:true (its DB deleted). Perf release: street step p50 0.009 ms, allocs 18/step (max 158, not decomposed), GPU main-thread CPU < 0.5 ms/frame, present 250–510 ms/frame.

**Next:** gap owners in the acceptance doc. Highest value: editor tags field (GAP-1) and resource/capability creation (GAP-3) — both block "human builds this in the editor only"; binding args from event payload (GAP-4); dynamic nav obstacles for doors (GAP-6); zero-alloc event path (GAP-22).

**Gotchas added:** Bash heredocs with CJK + quotes failed to parse in this harness; write files with the Write tool. `ContentPackage::load` fills ui.document defaults, so compare a rebuilt world with the exported file text, not the loaded pack. In smoke mode each frame = 1/60 s sim (interactive caps 0.1 s/frame → slow motion at 250 ms frames). `ui.document.session_controls` defaults true and overlaps the compact chrome. editor_view `{select, command}` in one request drives selection-based menu commands. Editor `object.tween_clip` on an obstacle is refused (`tween_conflict`) like ACL.
## 2026-11-09 (afternoon) — Claude (Opus 5.5) — follow camera with collision (plan-engine-components item 8), not committed

**Done (uncommitted, for review):** core `axiom-core/src/camera.rs`: `camera.follow` (target, distance/min/max, yaw/pitch/min/max pitch in degrees, look_height, position/rotation smoothing half-lives, `input` axis names yaw/pitch/zoom + speeds, `collision {enabled, radius, recover}`, enabled), schema, `validate_world` (`invalid_camera`: system, render.camera, root only, target exists/not self/not a follow camera/has transform, axes bound; `camera_conflict`: other mover or a resource with top-level `camera` = this id, e.g. action.session; `camera_budget` 8 cameras / 8192 blockers, blockers only checked when a camera collides), `collect_blockers` (physics.collider, nav.blocker with own-mesh height else unbounded, tag `camera_blocker` mesh parts; movers/path followers and their children skipped), pure `damp`/`damp_vec`/`damp_angle`/`orbit_direction`/`look_rotation`. Shared pure `axiom-core/src/raycast.rs` (`Shape` box/capsule, sphere cast by inflation, near-wall origin rules; `BlockerGrid` hashed 4 m cells, big-shape list, dedupe marks, per-cast budget). `camera.follow` registered as a mover (tween/path/nav conflicts automatic); tween check also refuses `camera_blocker` meshes under animated transforms; `navigation::moved_by_system` extracted (nav plan uses it, same behaviour). Runtime `axiom-runtime/src/camera_rig.rs` (`camera.rig`, phase 44, fixed step): input goals, smoothing, look point trails but is cast from the pivot (1 mm back-off), instant pull-in / smooth recover only after a pull (zoom follows at once), min_distance clamp, 512 tests per cast (over budget → min_distance + counter); actions `camera.follow.set|activate|inspect|summary`, observe `camera`; hot reload keeps pose (and goals / runtime target while the component is unchanged; activation while authored active flags are unchanged); checkpoints refused; spawned follow cameras halt; `camera.activate` refused with input contexts or inactive scene. Ops `add_camera_follow` (+ `make_main_camera`) = ACL `camera SEL follow TARGET [..]` = editor `object.camera_follow` / `object.main_camera` (closes the old ⚠️ "camera main has no editor UI" row); RIG badge, gizmo (orbit line, min/max ticks, distance ring). `perf_bench --generated-camera CxB`. Docs `docs/camera-follow.zh-TW.md`, parity rows, plan item 8, perf-baseline section. axiom-town not changed (action.simulate owns its camera and its yaw drives movement; documented; adding follow there is a tested `camera_conflict`). Tests 467 → 490.

**Measured (release):** 8 cameras × 1024 wall boxes: step p50 0.0124–0.0125 ms, allocs p50 0 / max 1, build 0.5–0.9 ms. Town A/B 9 interleaved rounds vs `8a35fcd` worktree build: step p50 0.0179 → 0.0177 ms, allocs 69/82 same; p95 bimodal (~0.019 / ~0.033) in both binaries (2/9 vs 4/9 high), treated as noise, not decomposed.

**Verification:** fmt / clippy -D warnings clean; `cargo test --workspace --no-fail-fast` 490 pass / 0 fail; headless e2e on scratch DB (`--pack content/editor-lab`, ACL room of obstacles + tagged cube + nav hero + follow camera; scenario `nav.go` into the room: camera z 3.80 (< inner face 4.0), hit `wall/south_right`, actual 2.884 vs desired 6; CLI conflicts `tween_conflict` / `nav_conflict` / `not_found` with rev unchanged); `editor-smoke-test.ps1` ok:true (its data/ DB deleted); GPU captures `artifacts/captures/camera-follow-{gizmo,doorway,room}.png` (inside the room, no wall in front; in the doorway the camera sits at min_distance 0.5 behind the hero). Fresh-context review found 7 items: fixed input goals lost on reload, NaN yaw via follow.set, look point on a wall surface (back-off; regression test does not fail without the fix — float-exact case), far shapes coarsening the grid (hashed cells), activate with contexts/inactive scene, follow cycles, budget check without collision, ops default distance outside min/max; `fsm.agent` was already a mover (finding wrong).

**Next:** street demo (item 9). Possible: mouse orbit, lateral shoulder offset, dynamic blockers (doors), occluder fade, render interpolation.

**Gotchas added:** `physics.collider` JSON is `{"shape":{"shape":"box","half_extents":[..]}}` (tagged enum inside a field). Baseline worktree builds need `D:\rust_learn\scripts\env.ps1` (the worktree has no `.tools`); exes kept in `artifacts/perf-scratch/{baseline-8a35fcd,camera-current}`.## 2026-11-09 (noon) — Claude (Opus 5.5) — positional audio (plan-engine-components item 7), not committed

**Done (uncommitted, for review):** core `axiom-core/src/audio.rs`: `audio.library` moved to core and extended with `clips` (procedural synth definitions: wave/frequency/sweep/seconds/gain peak-normalised/harmonics/2-pole lowpass/tremolo/jitter/attack/release/seed; presets tone, engine, fountain, creak, footstep; no audio files), `audio.source` (clip, volume, pitch, loop, autoplay, spatial, min/max distance, rolloff inverse|linear, priority, enabled), `audio.listener` (active, volume, forward -z|+z), pure `attenuation` / `pan` / `pan_gains` (constant power), `validate_world` (`invalid_audio`, `missing_clip`, `audio_listener_conflict`, `audio_budget`; library 8M samples). Capability `audio` + `audio.spatial` descriptor (phase 45) in `Registry::core`. Runtime `spatial_audio.rs` (`audio.spatial`): clip PCM cache by content hash (FNV + text check, 32 MiB, evicts unused, explicit error), listener = authored or first enabled active camera (input-context aware), per-step gains/pans, 32 voices by priority → distance → order with stable slots and `steals`, first step after play publishes offset 0, actions `audio.play|stop|inspect|summary`, observe `audio`, hot reload keeps time/token/voice slot when clip hash/loop/enabled unchanged, spawn → halted, checkpoints refused. `audio_mix.rs`: seqlock voice block, `ClipTable`, allocation-free `Mixer` (ramps, fade on token change, cue voices, displaced Arcs handed back). `audio.rs`: the WinMM worker now streams `waveOut` (4×512 frames, 22,050 Hz stereo) mixing cues + voices (cues now overlap instead of queueing — behaviour change); `observe audio.output` (device, rendered, underruns, mix_us_max, write_errors…); `Output::with_device(false)` for headless. world.rs merges cue counters into the `audio` section. Ops `add_audio_source` / `add_audio_clip` / `set_audio_clip` / `add_audio_listener` / `free_audio_clip_id` = ACL `audio SEL source …`, `audio ID listener`, `audio clip ID PRESET` = editor `object.audio_source`, `object.audio_listener`, Inspector ▸ Audio source (clip dropdown, New clip presets); SND/EAR badges; gizmo min/max spheres + EAR. `perf_bench --generated-audio N` (+ mixer timing/allocs). `#![recursion_limit = "256"]` in axiom-runtime (editor discovery json! grew past 128). Docs `docs/audio.zh-TW.md`, parity rows, plan item 7, perf-baseline section. Tests 441 → 467.

**Measured (release):** 256 sources/32 voices step p50 0.029–0.030 ms, 1024: 0.102–0.104 ms; step allocs p50 0 / max 1; mixer 512 frames p50 0.10 ms, 0 allocs. Town A/B (5 interleaved vs `9094f2c`): step p50 0.0178 → 0.0180 ms (+~1 %, not decomposed), allocs 69/82 same.

**Verification:** fmt/clippy -D warnings clean; `cargo test --workspace --no-fail-fast` 467 pass / 0 fail; headless e2e (scratch DB from `--pack content/editor-lab`, ACL road + car follow + engine loop + listener; `call audio.summary --ticks 0..720`): gain 0.049 → 0.333 (3 m) → 0.014, pan −0.99 → 0 → +0.99; errors `missing_clip`, `audio_listener_conflict`, CJK clip ID works. `editor-smoke-test.ps1` ok:true (its data/ DB deleted). GPU editor screenshot `artifacts/captures/audio-gizmo.png` (SND sphere, badges); Play with device: `device open`, buffers rendered, 0 underruns, `voices_mixed` 1 — nobody listened, audibility unverified. Fresh-context subagent review found 6 issues; fixed: first-step offset, voice slots across reload, stale clip table pinning cache, WinMM prepare/flags via raw pointers, ACL `audio clip source X`; documented: Add Audio Source replaces the component.

**Next:** street demo (item 9) — car on a path, fountain loop, door creak on tween `on_finish`; item 8 (follow camera). Possible: preview-play button, WAV import, occlusion.

**Gotchas added:** `Add-Content -Encoding utf8` appends CRLF lines to LF files (normalize after). `git add -N` for diffing changes the index; `git reset -- FILES` undoes it. A fresh `--target-dir` for a baseline worktree rebuilds all deps (~15 min); the previous session's release exe predates its commit, so build the baseline from the commit. Baseline exe kept at `artifacts/perf-scratch/baseline-9094f2c/`.
## 2026-11-09 (late morning) — Claude (Opus 5.5) — editor commits on a background writer (perf "not met" item 1), not committed

**Done (uncommitted, for review):** `axiom-runtime/src/writer.rs` (writer thread `axiom-editor-writer` with its own SQLite connection sharing the decoded-revision cache; `stage()` = clone + apply + compile of the optimistic world on a `jobs::Job`; `Store::interrupt_handle()` added in core). `app.rs`: every editor commit (`Action::Write` incl. Preview, Restore/undo/redo, RestoreTo, ResolveProposal) goes to a main-thread FIFO (`MAX_PENDING` 8, one in flight, CAS `expected_rev` resolved at send from the previous result). Editor shows the staged world (`Editor::apply_staged`), adopts commits when the queue drains (`commit_landed`: keeps undo/drafts/drags), reverts on failure (`revert_staged`). Refusals with reason (`editor_saving`): queue full / previous edit still staging / undo-restore-proposal pending; Play refused while saving. Failure → Problems (`revision_conflict` etc.) + `write_discarded` for everything queued behind; no overwrite. Watchdog 30 s → SQLite interrupt, +5 s → writer detached (`writer_stalled`, sync fallback). `run()` flushes on exit (`close_writes`, 30 s) and errors out listing unconfirmed edits. Bridge `editor_view` waits a frame when the queue can't take it and replies after its commit. `observe editor.pending_commits / last_commit_ms / writes{…}`, status bar `saving N…`, frame profile now starts at frame begin (`writes_bridge` phase). 0.25 s external poll skipped while writes are queued. Durability unchanged. `perf_bench` default = writer (`--sync-writes` = old path; `edit_live.editor_main_ms/editor_piece_max_ms/staged_ms`), `perf-summary.ps1` rows, `perf-live-edit.ps1 -EditorCommand [-EditorSelectPrefix]`, `m2-smoke-test.ps1 -TimeoutSec` (default 60 unchanged). Docs: `docs/perf-baseline.zh-TW.md` (appended section), `docs/lessons-editor-stalls.zh-TW.md` (not-met note updated). Tests 432 → 441.

**Measured (release, 5 interleaved rounds vs HEAD 1bf44ac worktree build):** editor main thread per commit p50/p95: 4096 313/551 → 1.18/2.62 ms; small packs ~112–147 / 149–339 → 1.29–1.58 / 1.78–2.12 ms (target ≤16 p95 met). Headless edit→live: small packs within noise; 4096 p50 347 → 375 ms (+28, writer commit 313 → 334, probably CPU contention with staging; not decomposed). GPU editor (`editor_view` commands, 1 run each): edit→live +~1 frame (light-lab 517 → 768 ms, 4096 827 → 1053 ms at ~250 ms/frame on this MX150) because the commit now finishes during present and the runtime goes live the next frame.

**Verification:** fmt/clippy -D warnings clean; `cargo test --workspace --no-fail-fast` 441 pass / 0 fail; `editor-smoke-test.ps1` ok:true (its data/ DB deleted); GPU live editor runs above: revisions 2..12 all `apply` in order, 11 committed / 0 failed. m2 smoke `-TimeoutSec 900` (full chain incl. QA/M0/M1/M1.5, stress 3 runs): PASS in 403 s; its data/ DBs deleted.

**Next:** recover the GPU one-frame edit→live delay (wait for the activation within the frame budget after a write result, like item 12) and the 4096 +28 ms (option (c): reuse one compile between staging and commit / cache latest `CompiledWorld`). Bridge cannot build a queue deeper than 1 (serial connections, reply after commit); deeper queues are covered only by unit tests.

**Gotchas added:** `perf-bench.ps1 -Packs a,b` via `powershell -File` passes one string; call it with `&` and an array. `perf-summary.ps1` needs splatting (`& script @files`). Bridge replies for queued editor writes are held in the queue item; the first reply of a burst shows the commit in `editor.writes.last_commit_rev` (authoring_rev moves when the queue drains). Generated 4096 world is at the entity budget: `object.cube` fails there (use `edit.delete` with `-EditorSelectPrefix box/`). Baseline binaries: `git worktree add --detach D:\axiom-baseline 1bf44ac` + copy `target/release` to reuse deps (5 min per binary); copies in `artifacts/perf-scratch/baseline-1bf44ac/`.
## 2026-11-09 (morning, 2) — Claude (Opus 5.5) — property tweens (plan-engine-components item 6), not committed

**Done (uncommitted, for review):** `tween.clips` (capability `tween`, `axiom-core/src/tween.rs`): named clips (≤16) of tracks (≤16) of keys (≤256, `{t, v, ease}`), easing linear/step/ease_in/ease_out/ease_in_out (ease = segment arriving at the key), duration (auto = last key), mode once/loop/ping_pong, speed, autoplay (one per component, first write on the first step), on_finish (text fields entity/clip, once only). Properties: `core.transform/position|rotation(Euler XYZ°)|yaw|scale`, `render.light/color|intensity`, `render.mesh/color|emission` (all parts), `behavior.program/variables/NAME` (number/int → UI progress/text/when). Compile checks `invalid_tween` / `tween_conflict` (movers incl. path.follow; nav.blocker/physics.collider in an animated subtree; two components on one property) / `tween_budget` (2048 comps, 16,384 tracks, 131,072 keys). Runtime `axiom-runtime/src/tween.rs` (`tween.animate`, phase 14): typed writes resolved at build, flat key arrays, per-track segment hint, 0 allocs/step; actions `tween.play {clip, reverse, restart}|stop|seek|inspect|summary`; observe `tween`; on_finish queue (64/step, rest next step, keeps clip index); hot reload keeps playback when the clip definition is unchanged and re-applies; spawned tweens halt; checkpoints refused. Ops `add_tween_clip / set_tween_clip / remove_tween_clip / add_tween_track / remove_tween_track / edit_tween_key / free_clip_name` (+ `play_on=E` appends `tween.play` to `runtime.bindings`, removed with the clip) = ACL `tween …` = editor `object.tween_clip`, `tween.record_key`, `tween.remove_key`, Inspector "Tween timeline" (`editor/timeline.rs`: clip tabs, mode/autoplay, key markers, scrub preview for the frame only, key drag, add track, remove clip; live playhead in Play), TWEEN badge. ACL scripts with a leading UTF-8 BOM now run. Scenario `field` records gained `rotation`/`scale`. `perf_bench --generated-tween NxT`. Docs `docs/tweens.zh-TW.md` (incl. why skeletal clips were not generalised, nav.blocker not supported + demo workaround). Tests 409 → 432.

**Measured (release):** 1024×4 tracks step p50 0.130–0.134 ms, p95 0.148–0.174, allocs p50 0 / max 1; 1024×1 0.084–0.087; 256×4 0.032. Town A/B (5 interleaved, base = `32a5d77` worktree build): step p50 0.0180 → 0.0177, p95 0.0188 → 0.0213 (ranges overlap), allocs 69/82 both, observation 0.0349 → 0.0346 ms.

**Verification:** fmt/clippy clean; 432 tests pass; headless e2e on scratch DB (`--pack content/editor-lab`, ACL file *with BOM* builds hero + door + leaf + interact + clip `open` with `play_on=use_door`; scenario `interact.use` → door rotation y=w=0.7071068, `tween.inspect` stopped t=1, emitted 1; CLI `nav hero agent; tween hero clip …` → `tween_conflict`, no revision); `editor-smoke-test.ps1` ok:true (its data/ DB deleted); screenshots `artifacts/captures/tween-timeline-inspector.png` (edit mode, Inspector timeline) and `tween-door-open.png` (Play, door swung 90°; Play preview hides the Inspector, so two shots).

**Next:** street demo; dynamic nav obstacles (needed for doors that really block); M7 UI effects (opacity/offset properties for tween tracks).

**Gotchas added:** scenario field assertions take `op` names (`ge`, `le`), not symbols, and a JSON pointer with a leading `/` (`/rotation/1`; `rotation/1` is escaped as one key). Core-only `Registry::core()` has no `runtime.bindings` resource (runtime registers it); core tests must register a stand-in. egui `drag_started` fires after the pointer moved; hit-test at `pointer.press_origin()`. Bridge `call` works only during Play preview. `TaskStop` stops a stuck background cargo; `Stop-Process` on it is refused.

## 2026-11-09 (morning) — Claude (Opus 5.5) — interactables (plan-engine-components item 5), not committed

**Done (uncommitted, for review):** `interact.target` (range, exit_margin hysteresis, view_angle vs interactor +Z, prompt = catalog key or literal, action = `input.bindings` button name, event with text fields interactor/target, cooldown s, once, enabled, priority, interactor filter = `TriggerFilter` default tag player) in `axiom-core/src/interact.rs`; checks `invalid_interact` / `interact_budget` (256 targets). Runtime `axiom-runtime/src/interact.rs` (`interact.focus`, phase 7): per target scan of its filter candidates (budget 16,384 pairs, brute force measured), focus = priority → distance → facing → authored order; the bound button's rising edge uses the *previous step's* focus of the local interactor (first enabled living candidate); re-checks enabled/scene/once/cooldown at use. Prompt via new `ui.document` text binding `{"kind":"prompt"}` (`[E] text`, `{key}` substitution; default prompt box when no widget binds it); `Gameplay.prompt` holds `Arc<str>` only. Actions `interact.use|inspect|summary`, observe `interact`, Play overlay focus line. Hot reload keeps uses/cooldown/focus/held keys and refocuses; checkpoints refused; spawned targets halt (prompt cleared). Ops `make_interactable` (adds capability/system, declares event, binds KeyE if free) = ACL `interact SEL [event= prompt= range= action=]` = editor `object.interactable`; USE badge + range/release gizmo; parity tests. axiom-town: Lumi/Rin talk via interact.target (nearby var, interact input event, near rules removed; FSM greet/bye kept); `examples/town-dance.scenario.json` asserts `/interact/focus/hero` instead of `nearby`. `perf_bench --generated-interact TxP`. Docs `docs/interaction.zh-TW.md`. Tests 390 → 409.

**Measured (release):** 256×64 (budget) step p50 0.090–0.099 ms, 0 allocs p50; town A/B 5 rounds (final code): step p50 0.0179 → 0.0178 ms, allocs 71/84 → 69/82, observation 0.0344 → 0.0342 ms. Squared-distance pre-reject tried: slower (0.105 ms), reverted.

**Verification:** fmt/clippy clean; workspace tests 409 pass; town equivalence test (960 E taps, node entries per tick identical; fails if phase is 26); headless e2e on scratch DB (ACL remove + `interact npc/rin …`, scenario walks hero, `interact.use` → node rin, trace event talk_rin); `editor-smoke-test.ps1` ok:true (its data/ DB deleted); Play screenshot shows `[E] 和露米聊聊`.

**Next:** item 6 (tweens / door animation). Known gaps: Rin's 170-tick bow window difference (documented); town hero `model_yaw` 0 faces −Z, so view_angle on it needs model_yaw π; ACL script files with a UTF-8 BOM fail (`unknown statement '\u{feff}interact'`, pre-existing).

**Gotchas added:** PowerShell `@(@('a', 'b' + "`n" + 'c'))` splits at the comma (array concat) — replacement pairs silently no-op; use the Edit tool. `R` is still `Invoke-History`. Inserting into app.rs's `let overlay = if …` block makes rustfmt reflow 50 lines; compute extra overlay data in a separate block (`nameplate::active_view`). Release perf_bench rebuild ≈ 4.5 min.

## 2026-11-09 (early morning) — Claude (Opus 5.5) — navigation agents (plan-engine-components item 4), not committed

**Done (uncommitted, for review):** `nav.agent` (point / entity target, speed, acceleration + braking, turn_rate, radius, arrive_distance, follow_target, avoidance, on_arrive / on_fail with text fields agent/target/reason, enabled) and optional `nav.grid` resource (cell_size, bounds, floor_y, colliders, expansions_per_step default 4096, pointer_agent) in `axiom-core/src/navigation.rs`; compile checks `invalid_nav` / `nav_conflict` (`Registry::movers` + `nav.agent → nav.steer`) / `nav_budget` (1024 agents, 262,144 cells, 1024 obstacles). Shared resumable A* `axiom-core/src/grid_search.rs` (generation stamps, packed per-cell state, reusable heap; Four = old RTS order bit for bit, Eight = octile, no corner cutting, deeper-first ties); `axiom_rts::nav::Grid::search` delegates to it with per-thread buffer reuse (`tests/nav_equivalence.rs`: 3,200 random cases identical to a verbatim copy of the old search). Runtime `axiom-runtime/src/nav_agent.rs` (`nav.steer`, phase 13): clearance raster (u16 mm) built at runtime build, cached by exact content key (8 entries); FIFO path queue with per-step work budget (A* nodes + line-of-sight cells + snap cells), straightening to ≤128 waypoints, bucket-grid separation with head-on keep-right, exact `push_out`, stuck → re-plan ×3 → `stuck`; entity targets re-plan when they move; arrival/fail/stop cancel stale re-plans; hot reload keeps state by ID (path too when the grid is unchanged); checkpoints refused; spawned agents halt. Actions `nav.go|stop|inspect|summary`, primary-click pointer agent, `observe` metric `nav`. Ops `add_nav_agent`, `set_nav_target`, preset `obstacle`; ACL `create obstacle`, `nav SEL agent [speed= radius=]`, `nav SEL target x,y,z|ID|none`; editor commands `object.obstacle`, `object.nav_agent`, `nav.target_object`, `nav.target_point` (click ground), `nav.clear_target`, `view.nav_grid` overlay, NAV badge, gizmo (radius, target line, bounded cached route preview for the selected agent), Play overlay routes. `perf_bench --generated-nav N [--nav-budget B]`. Docs `docs/navigation.zh-TW.md` (ADR + limits). Tests 369 → 390.

**Measured (release):** 256 agents chasing moving markers on a 256×256 grid, default budget 4096: step p50 0.64–0.70 ms, p95 0.80–1.03, max 0.97–1.41 ms, allocs p50 0 / max 1; budget 16384: max 2.9–3.5 ms. Grid build ~1.1–2 ms. A/B (5 interleaved rounds): frontier and town within noise; rts-bench p50 +~1 µs (0.0195 → 0.0205 ms, cause unconfirmed).

**Verification:** fmt / clippy -D warnings clean; workspace tests all pass; headless e2e on a scratch DB (ACL room with 1 m door, `call nav.inspect --ticks 1500` = arrived inside, scenario with `nav.go` passes 4 assertions); `scripts/editor-smoke-test.ps1` ok:true; editor screenshot shows NAV gizmo + green route.

**Next:** street demo (item 9) will exercise this; possible follow-ups: dynamic obstacles / doors (incremental grid patch), avoiding FSM agents and the player, multi-floor, explaining the rts-bench microsecond.

**Gotchas added:** subagent review found arrival not cancelling queued re-plans (double `on_arrive`) — fixed with a regression test that fails without the fix. Walls thinner than a cell may have no blocked cell centers (`blocked_cells` 0) — clearance still blocks normal radii. Release `perf_bench` rebuild ≈ 5 min; stash + rebuild gives the HEAD baseline binary for A/B.
## 2026-11-09 (late night) — Claude (Opus 5.5) — paths and path following (plan-engine-components item 3), not committed

**Done (uncommitted, for review):** `path.spline` (2..256 local points, `closed`, `linear` | centripetal `catmull_rom` sampled 8 pieces/segment) and `path.follow` (path by entity ID, speed, `start` | `start_fraction`, `end` loop / ping_pong / stop + `on_arrive` behavior event with `follower` / `path` text fields, yaw `orient` (+Z forward) with `turn_rate` / `yaw_offset`, lateral `offset` with 1 m corner blending, `paused`, `enabled`) in `axiom-core/src/path.rs`; compile checks `invalid_path` / `path_conflict` (new `Registry::movers`: core.motion, fsm.agent, rts.unit, action.actor, fps.controller/sentinel) / `path_budget` (256 paths, 65,536 polyline nodes, 2048 followers). Runtime `axiom-runtime/src/path_follow.rs` (`path.move`, phase 12): flat node table with arc lengths built once, piece search from the previous piece, 0 allocs per steady step, 64 events/step budget halts explicitly, spawned paths/followers halt explicitly, checkpoints refuse explicitly, hot reload keeps progress when path + start/end/paused are unchanged. Actions `path.pause|resume|set_speed|restart|inspect|summary`; `observe` metric `path`. Ops `follow_path`, `edit_path_point` (+ preset `path`); ACL `create path`, `follow SEL PATH [speed= end= offset=]`, `path ID add|insert|move|remove`; editor commands `object.path`, `object.follow_path`, `path.add_point`, `path.remove_point`, "+ Object ▸ Path", Inspector ▸ Path points, gizmo (polyline, crosses, arrow, PATH/FOLLOW, start lines), draggable point handles (horizontal plane, snap), badges PATH / FOLLOW, parity tests. `perf_bench --generated-paths PxF`. Docs `docs/paths.zh-TW.md`. Tests 351 → 369.

**Measured (release):** 64 paths × 1024 followers step p50 0.201 ms (0 allocs), 64 × 2048 0.425 ms, 256 × 2048 0.412 ms; `path.move` build 0.6–1.7 ms. axiom-town A/B (5 interleaved rounds): step 0.0224 → 0.0215 ms, allocs 71/84 unchanged, observation 0.0425 → 0.0414 ms.

**Next:** item 4 (navigation agents). Possible follow-ups: Play-preview path overlay, vertical drag of point handles, cheaper yaw (≈0.2 µs/follower now, mostly atan2/sin/cos), checkpoint section for follower progress.

**Gotchas added:** `axiom editor --screenshot X.png` also writes `X.json`; do not redirect stdout to that same name (os error 32). Followers take the path's Y as their pivot, so a cube follower on a ground path sinks by half its height: lift the path (or offset the mesh part). `axiom import FILE` takes a world JSON file, not a package dir; a fresh `--db` with `--pack DIR` initializes from the package.
## 2026-11-09 (night) — Claude (Opus 5.5) — trigger zones (plan-engine-components item 2), not committed

**Done (uncommitted, for review):** `trigger.zone` component (box / sphere, world transform incl. parents, scale ignored; filter `{tags, components}` with selector AND semantics; `on_enter` / `on_exit` behavior.program events with optional text payload `trigger` / `entity`; `once`, `enabled`, `exit_margin` hysteresis) in `axiom-core/src/trigger.rs`, compile-time checks (`invalid_trigger`, `trigger_budget`: 256 zones; needs `trigger.detect`). Runtime `axiom-runtime/src/trigger.rs` (phase 25): hashed XZ grid (4 m cells, counting sort into reused arrays, fallback to the full list above 64 cells), sorted inside-vectors, 64 events/step and 262,144 candidate tests/step budgets that halt explicitly, spawned zones halt explicitly, checkpoints refuse explicitly, hot reload keeps occupancy. `observe` metric `trigger` + `trigger.inspect` / `trigger.summary`. Presets `trigger.box|sphere` (ACL `create trigger box|sphere`, editor `object.trigger_*`, "+ Object"), `TRIG` badge, wireframe gizmo, Play-preview Behavior overlay draws zones (pink when occupied). New ACL verb `remove SEL COMPONENT` (`ops::remove_component`, also used by Inspector ▸ Remove component). axiom-town bench / hair-clip FSM+near spots replaced (same at_bench/at_clip changes on the same ticks in a scripted walk). `perf_bench --generated-triggers ZxM`. Docs `docs/triggers.zh-TW.md`. Tests 331 → 351.

**Next:** item 3 (path following). Possible follow-ups: checkpoint support for occupancy (needs a per-system checkpoint section), stay events, bounds-based (not pivot) overlap.

**Gotchas added:** first brute-force version cost 0.93 ms/step at 256×1024 (release) → grid (0.076 ms). In editor Play preview the scene view is replaced by the game view, so play-time feedback must go into the app's Behavior overlay (app.rs), not the viewport gizmo. Parity tests compare JSON numbers literally: ACL `[2,1,0.5]` ≠ form-written `[2.0,1.0,0.5]`. The old town FSM spots were pushed by `nav.blocker` on step 1 ((6,0,4)→(6,0,3.85), (-2.3,…)→(-2.5,…)); zones are authored at the pushed positions.

## 2026-11-09 (later) — Claude (Opus 5.5) — perf baseline + editor stall fixes, not committed

**Done (uncommitted):** benchmark harness (`examples/perf_bench.rs` with counting allocator, `scripts/perf-bench.ps1`, `perf-summary.ps1`, `perf-live-edit.ps1`), baseline + results in `docs/perf-baseline.zh-TW.md`. Fixes: editor scenarios are background jobs (`jobs.rs`: cancel, progress, watchdog, timed join; Scenarios tab + status bar + `observe editor.jobs`); revision activation builds the next runtime on a worker and adopts it on the main thread (`WorldRuntime::adopt`, `RuntimeSystem: Send`), store decoded-revision cache shared with the bridge, editor `Arc<World>`, change-list diff and old runtime/world freed off-thread; animation asset / procedural geometry caches; RTS templates compiled in one pass; single production spawn without state clone; event delivery without consumers skips the state clone; static mesh vertices shared and not re-uploaded; shader pipelines cached by WGSL content with a 512-pipeline budget (`observe shader_gpu`); per-frame slow-frame profiler (`observe frame`).

**Next:** editor-local commits still block the main thread (SQLite fsync ~110 ms + double compile + JSON round trip; 4096 world ~330 ms) — needs async editor writes or a durability decision by the owner. Swapchain acquire (`get_current_texture`) blocks 200–475 ms per frame on this MX150/Optimus machine in every build (see `observe frame.last_slow`); try present mode / frame latency / backend.

**Gotchas added:** release `-j4` incremental rebuild of axiom-runtime ≈ 4–6 min (the first release build of the example after a profile change rebuilt all deps, 22 min). `observe` flattens metrics (use `$o.reload`, not `$o.metrics.reload`). `fps` in observe is smoothed with a 0.1 s cap and hides 250 ms frames; use `frame.frames`/`slow_frames`. No Python here; probes are temporary Rust examples (delete after use).

## 2026-11-09 — Claude (Opus 5.5) — lighting system (plan-engine-components item 1), not committed

**Done (uncommitted, for review):** `render.light` component (directional / point / spot / approximate area; strict validation; budgets 4 directional + 32 local) and `render.environment` resource (ambient color | gradient trilight, optional exp² fog) in `axiom-core/src/light.rs`; GPU packing `axiom-runtime/src/lighting.rs` + shared WGSL prelude `lighting.wgsl` (Globals 1184 → 2992 B, stride 3072). Defaults are pixel-identical (before/after diff on axiom-town, fps, shader-lab, action, effects-tour: ≤2 px differ by 1/255). Presets `light.*`, ACL `create light KIND`, editor commands `object.light_*`, "+ Object" entries, gizmos, `LIGHT` badge, parity tests. `content/light-lab` + `Play Light Lab.cmd`. Docs `docs/lighting.zh-TW.md`.

**Next:** spot shadows (measured: one 2048² shadow pass ≈ +0.9 ms/frame on rts-bench, debug build, vsync off), configurable sky gradient, shadow matrix following the camera (texel-snapped).

**Gotchas added:** Smoke screenshots take the window size from the primary monitor (1805×950 vs 960×600 changed mid-session); capture BEFORE/AFTER back to back (`git stash` tracked changes, build, capture, pop). Smoke runs are vsync-capped (AutoVsync), so frame-time A/B needs a temporary `AutoNoVsync` build. PowerShell variables are case-insensitive (`$long` == `$Long`). There is no Python on this machine; image diffs use C# via `Add-Type`.
## 2026-11-08 (night 3) — Claude (Opus 5.5) — Effects Atlas camera, editor plan, editor M1

**Done:** Effects Atlas mouse camera + navigation (`d86eb1e`; smoke PASS after the machine recovered). Editor plan `docs/plan-editor-human-tuning.md` (Godot/Unity parity, M1–M10) with spikes S1–S4 recorded (egui_dock 0.16 / egui-snarl 0.7.1 work with egui 0.31; Game view/camera preview via viewport composition, no offscreen pass; typed schema conforms on all 41 instances, ~3.5x bytes so projected on demand). **M1** editor shell: `editor/commands.rs` registry (32 commands) drives menu bar, Ctrl+Shift+P palette, shortcuts (overridable), F1 shortcut table, preferences (`*.editor-prefs.json`), status bar, `editor_view {command}` / `view --command`, `discover editor_commands`, preview Pause/Step. 257 tests, editor smoke ok.

**Next:** M2 (hierarchy context menu/rename/visibility/lock/reorder, fly camera, ortho views, box select, component gizmos, **egui_dock panels** moved here), then M3 Inspector 2.0 (typed schema, live apply). See plan file.

**Gotchas added:** egui 0.31 has no `Button::selectable`; use `Button::new(..).selected(..)`. Labels are selectable by default; node-graph drags need `selectable_labels = false`. Shortcut matching must treat `ctrl` and `command` as the same key (tests send CTRL without COMMAND). Glyphs like ▾ ❚❚ ⤒ are missing from the bundled fonts; prefer plain text or "…". Windows PowerShell 5.1 piping text into a native exe's stdin fails JSON parsing; pass a request file instead (effects smoke fixed). A bridge capture taken in the same request as a UI-changing command shows the previous frame; capture in a second request.
## 2026-11-08 (night 2) — Claude (Opus 5.5) — RTS Frontier playable + polish

**Done (pushed `8ba9d24`):** `content/rts` is now "Frontier" (generator `axiom-rts/src/frontier.rs`, export with `export_rts_pack frontier`): `rts.session.opponent` AI director, tower `attack`, `rts.attack.engage` (attack-move), depot-based victory, `approach()` cell spreading, shots/death presentation, health/production bars, minimap (`minimap: true`), `rts.camera`, `team_colors`. Core `ui.document.styles` + `chrome:"compact"`. Old 64-unit fixture = `content/rts-bench` (byte-identical to old pack); m2/animation/shader smoke and `build-m4-content.ps1` point there. `Play RTS.cmd` uses `data/frontier.sqlite`. 250 tests; m2(+M1.5/M1/M0), combat, m4 smoke PASS; release stress PASS.

**Next:** user feedback on Frontier feel/difficulty (opponent knobs live in `rts.session.opponent`; scripted win at 4:08 in `tests/rts_frontier.rs`, `FRONTIER_TRACE=1` prints a 30 s timeline). Ideas: fog of war, upgrades, more production buildings, mascot units.

**Gotchas added:** Smoke scripts were written for PowerShell 7; under 5.1 add `$null=$p.Handle` after `Start-Process -PassThru` and `Get-Content -Encoding utf8` before `ConvertFrom-Json` (fixed in m2/combat/m4; `build-m4-content.ps1` still needs pwsh because of `-AsHashtable`). `cargo test` stops at the first failing test binary; use `--no-fail-fast` to see all failures. `serde_json::to_value` of f32 differs from the written file (shortest f32 text); compare via a text round-trip. GPU/debug frame timings on this laptop swing 2–5x with other load; do not compare single runs. `gh` is not installed in PowerShell; query CI via the public API by `head_sha`.
## 2026-11-08 (late night) — Claude (Opus 5.5) — Axiom Town, HUD regions, collision

**Done (pushed):** Axiom Town social demo (`content/axiom-town`, `Play Axiom Town.cmd`, `runtime.bindings`, FSM `wander/face/clip`, `ui.nameplate`). `9429b54`: `ui.document.regions` (anchored HUD), core `nav.blocker` (module `axiom_core::blocker`) shared by Action obstacles + FSM agents, agent separation, wander resampling. 242 tests, M1 smoke PASS.

**Next:** RTS demo is not fun: the enemy faction has no AI at all (only idle soldiers auto-attack within 4 m), no health bars, hit/death feedback, or fog; units are primitive boxes. User asked to look at it — proposal pending (enemy AI director + feedback visuals + map/content tuning).

**Gotchas added:** Do not name a core module `nav`: `axiom_rts` also exports `nav`, and tests glob-import both crates (E0659 ambiguity). `cargo test` can fail with "failed to remove axiom.exe" (os error 5) if a smoke/play process is still exiting; rerun. After `env.ps1`, `$env:TEMP` points to `.tools\tmp`, so read logs after sourcing it.
## 2026-11-08 (night) — Claude (Opus 5.5) — round 2: CI, data-only combat, benchmark, editor polish

**Done (pushed):** `.gitattributes` + Windows CI (green from `b567f5b`). FSM `attack` + state `emit` → `content/skirmish` (data-only victory/defeat). `benchmarks/ai-tasks.json` + `docs/benchmark-ai-tasks.md` (ACL 9.5 KB vs selective JSON 18.8 KB vs legacy 136.6 KB, replay, bytes not tokens). Editor `ab42cc4`: search `tag:/has:/prefab:`, component picker, Global/Local gizmo (Rotate default changed to Global), skinned-mesh picking/focus, `view --open`. 234 tests.

**Next candidates:** agent-driven benchmark (real exploration/retries), death visuals + ranged attacks, mascot as a controllable character, cross-platform build check.

**Gotchas added:** In PowerShell, `R` is an alias of `Invoke-History`; never name helper functions `R`. Commit messages containing double quotes break native arg passing in PS 5.1, so use `git commit -F file`, and write the file with `[IO.File]::WriteAllText` (no BOM); `Set-Content -Encoding utf8` adds a BOM that ends up in the subject (happened in `ab42cc4`). Poll CI by `head_sha`, not "latest run".

## 2026-11-08 (evening) — Claude (Opus 5.5) — editor milestones M8–M12 done; plan complete

**Done (pushed):** M8 `076e339` schema forms, History, Problems. M9 `44dfb38` multi-select, clipboard (egui Copy/Paste events), drag reparent, snap, grid. M10a `b667169` proposal queue (`propose`/`proposals`/`resolve_proposal`, ACL `--propose`, Proposals tab). M10b `c77714d` `editor_view` (select/focus/dock/capture), selection context, request bytes. M11 `feb1849` FSM overlay in Play preview, Scenarios tab, `view --play`. M12 `7a09af2` prefab + material inspectors, color pickers, Graphs tab. Workspace tests: 228 passed.

**In progress (not committed by me):** a background agent is building the mascot (`scripts/blender-mascot.py`, `content/mascot/`, `docs/mascot.zh-TW.md`) from the owner's design sheets in `D:\newExport` with overlay verification. The outfit is deliberately fully covered (sheet lists a child-like 125–135 cm height). Review its overlay report before committing.

**Known gaps (recorded in the plan):** local/world gizmo toggle; picking imported skinned meshes; GUI automation for drag-reparent; material inspector not screenshot-verified; FSM/RNG not in FPS Rapier checkpoints; VRAM unavailable on Vulkan (wgpu 24).

**Gotchas added:** bridge `observe` answers from a snapshot thread, so it can succeed before the first frame; wait on side effects (e.g. capture file size stable). `git add -A` is unsafe while another agent writes files; stage explicit paths.

## 2026-11-08 (later) — Claude (Opus 5.5) — milestones M4–M7 + README

**Done (pushed):** M4 `bc73b91` generic FSM (`fsm.rs`, `content/behavior-lab`, `fsm.inspect`, `fps.inspect`, `axiom call`). M5 `46e5dea` seeded RNG (`core.rng`, checkpoint `rng`), FSM `chance`, scenario `field`/`call` assertions, `state_hash`. README rewritten for open source (`40de979`; old one is `docs/user-guide.zh-TW.md`). M6 `2d4fa4b` `verify --measure`, gpu/process memory; spike S1 → no binary cache. M7 `f9302ca` `Plugin`, `RuntimeRegistry::with/try_with`, CLI is now a lib (`axiom::main_with`), example `crates/axiom-cli/examples/custom_plugin` + `examples/spin-pack`.

**Next:** M8 editor schema-driven component forms + history timeline + diagnostics panel; then M9 (multi-select, clipboard, drag-reparent, snapping, picking, grid, tree-filter depth), M10 (proposals table + review panel, selection→ACL context, bytes, CAS conflict view, bridge editor.select/focus/screenshot), M11 (scenario panel, FSM overlay in play-in-editor), M12 (prefab body, material controls, graph read-only view).

**Gotchas added:** `cargo fmt` reflows freshly written files; re-read before follow-up edits. wgpu 24 on Vulkan returns no allocator report (VRAM honestly `available:false`). Release build: `cargo build --release -p axiom -j1` (~5–10 min); don't edit CLI sources while it runs. Workspace tests: 212 passed at M7.

## 2026-11-08 — Claude (Opus 5.5) — AI authoring gaps, milestones M0–M3

**Plan:** `docs/plan-ai-authoring-gaps.md` (milestones M0–M12; M13 dropped — the engine is driven by AI agents through the CLI, not through an external model API). Each milestone has an execution-log entry with evidence.

**Done (all pushed to https://github.com/gino07172002/axiom-game-engine `main`):**
- M0: Codex's showcase work committed separately (`92c29a1`). Logo added: `assets/branding/`, `crates/axiom-runtime/src/branding.rs` (window icon + editor toolbar), README/docs headers.
- M1 `b304196`: editor bugs (resource overwrite after failed load, stale drag, modifier shortcuts + Ctrl+Y, same-frame CAS coalescing, scene-id message, F-focus bounds) + editor smoke script ExitCode fix.
- M2 `255e471`: `Selection.id_glob/where/format=lines`, `local::matches()`, `CoreEdit::SetWhere`.
- M3 `aaed4f0`: ACL (`axiom-core/src/acl.rs`, `Request::Acl`, `axiom acl`, `discover acl`), display-only float rounding.

**Next:** M4 generic behavior layer (`behavior.fsm` resource + `axiom-runtime/src/behavior.rs`) and per-entity `inspect` (incl. FPS sentinel state). Then M5 scenario assertions + seeded RNG, M6 load/RSS measurement (spike S1 decides binary cache), M7 plugin registration, M8–M12 editor features.

**Environment / gotchas:**
- Always `. .\scripts\env.ps1` before cargo. Gate = `cargo fmt --all`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (197 passed at M3).
- `ensure!(cond, Diagnostic::error(..))` loses the structured diagnostic code (anyhow wraps it as text). Use `if !cond { return Err(Diagnostic::error(..)) }`.
- Adding fields to `Selection` trips clippy `large_enum_variant`; it is boxed in `Request::Select` and `CoreEdit::SetWhere`.
- egui tests: `i.modifiers` comes from `RawInput.modifiers`; Ctrl shortcuts need `Modifiers::CTRL | Modifiers::COMMAND`.
- Windows PowerShell 5.1: `Start-Process -PassThru` needs `$null = $p.Handle` or ExitCode is `$null`; embedded `"` in native args must be written `\"`.
- Codex may work in parallel: check `git status` for foreign edits before each milestone. Never commit third-party assets (PMX/FBX/Unity exports live under ignored `data/`).
- QA databases go under the scratchpad / `artifacts`, never the user's `data/*.sqlite`.
