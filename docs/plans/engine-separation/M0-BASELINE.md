# M0 基線與遷移計畫(引擎／玩法解耦)

狀態:M0 盤點完成;測試與 golden 基線結果見 §4(執行結果以 `CONFORMANCE.csv` 為準)。

## 1. 鎖定基線

| 項目 | 值 |
|---|---|
| HEAD | `d372853aad08feda04102d93aa57bdba8b1fcf35`(main,= tag `plugin-sdk-m5.1` 之後只有 worklog commit) |
| 工具鏈 | rustc 1.99.1 (58cf8f9c3 2026-10-13)、cargo 1.99.1,host `x86_64-pc-windows-gnu`(`rust-toolchain.toml`,`scripts/env.ps1`) |
| 平台 | Windows 11 Home 10.0.26300,GPU MX150(先前紀錄) |
| Workspace features | **無**:9 個 crate 都沒有 `[features]`,所以目前的耦合不是靠 feature flag 隱藏的,而是無條件依賴 |
| 工作樹 | 基線時有未追蹤的 `content/lotus-spa/`、`docs/lotus-*`、`scripts/lotus-*`、`Play Lotus Spa.cmd`,這些是別人的進行中工作,本案不讀不改也不 commit。worktree `.claude/worktrees/town`(branch `ui-v2`)是另案 Axiom UI,本案不碰 |
| 原始資料 | `target/engine-sep/m0/`(metadata.json、closure.txt、toolchain.txt、fmt.log、test.log、golden/)。`target/` 被 git 忽略,摘要抄進本文件 |

## 2. Cargo 依賴圖(production closure,`scripts/dep-closure.cjs`)

```
axiom (cli)    390 crates; workspace: action, animation, combat, core, fps, rts, runtime
axiom-player   376 crates; workspace: action, animation, combat, core, fps, rts, runtime
axiom-runtime  375 crates; workspace: action, animation, combat, core, fps, rts   ← E01 確認
axiom-action    41;  combat, core
axiom-rts       41;  combat, core
axiom-fps       40;  core
axiom-animation 72;  core
axiom-core      39;  —
axiom-combat    13;  —
```

`scripts/dep-closure.cjs` 讀 `cargo metadata` 的 resolve graph(feature unification 後的結果),只沿 `kind == null`(normal)邊走,dev 跟 build 依賴分開算。`--forbid` 列出的 crate 一旦出現在 closure 裡,就回傳 exit 1,DEP-01/04/07 與 CI 用的就是這支。

## 3. 耦合盤點(E01–E11,以 `d372853` 行號)

| ID | 實際證據 | 結論 |
|---|---|---|
| E01 | `crates/axiom-runtime/Cargo.toml` 無條件依賴 `axiom-combat/fps/rts/action` | 確認 |
| E02 | `axiom-runtime/src/lib.rs` `installed_registry()` 註冊 fps、rts、action、combat、rhythm、showcase 以及所有通用模組、`ibl` resolver、editor topics。`RuntimeRegistry::core()`(`world.rs:849`)本身是中性的(behavior.execute、motion.integrate、core/camera/debug/render actions) | 確認。中性基底已經存在,只是沒有對外的中性組合 |
| E03 | `world.rs:149-177` `RuntimeState.health: Vec<Option<Health>>`、`combat: Option<combat::Combat>`、`gameplay`;`RuntimeSystem::combat_bodies/combat_obstacles/combat_commit`(`world.rs:694-700`);`build` 依 `combat.session` 建 Combat,收集 obstacles 與 bodies(`2234`、`2261-2278`);`adopt` 重新 snapshot(`2433-2443`);`transfer_state` 的 combat outbox 規則與 health delta 合併(`2558-2567`、`2646-2657`);`step` 先 snapshot,所有 system step 完後 `combat::resolve`,再呼叫每個 system 的 `combat_commit`(`2680-2715`);observe `metrics.combat`(`3435`) | 確認。`gameplay`(behavior.program)屬通用 typed state/event/UI 執行器,不算 genre |
| E04 | `axiom-core/src/registry.rs:252-257` `core.health` 由 owner `core` 註冊;`ir.rs:209` compiler 特例解出 `CompiledEntity.health`(`ir.rs:1201`),`Health` 型別在 `ir.rs:753`;ACL grammar/範例(`acl.rs:227-229`)、discover 範例(`registry.rs:660,1043`) | 確認。另外**通用 FSM** 也耦合了 health:`fsm.rs:61` `health_below` 條件,`fsm.rs:490,993,1007,1118` 以 health 判斷目標存活並扣血。scenario `state_hash` 對 `state.health` 做雜湊(`scenario.rs:141`),scenario field `health`(`scenario.rs:419`)也讀它 |
| E05 | `rhythm.rs`(741 行,`mod rhythm` 私有,phase 35,egui HUD)、`showcase.rs`(837 行,phase 98,draw_ui+extract)、`animation_demo.rs`(452 行,CLI `animation-demo` 用) | 確認。它們只用到 runtime 的公開 API(見 §3.1) |
| E06 | `axiom-cli/src/lib.rs:402-412` `initial()`:沒給 pack 時讀 `content/fps`,不存在就用 `axiom_fps::demo_world()`。只在建立新 DB 時呼叫(`lib.rs:1219`) | 確認。使用者的 `data/axiom.sqlite` 已經存在,不受影響;`Play Axiom.cmd` 沒帶 `--pack` |
| E07 | `RuntimeSystem::draw_ui(&egui::Context, ..)`(`world.rs:728`),由 fps、action、rts、rhythm、showcase、nameplate 實作;`WorldRuntime::draw_ui`(`world.rs:2958`) | 確認(M5 處理) |
| E08 | `checkpoint.rs:14-18` `EntityState.health`;`checkpoint.rs:82-85` 遇到 runtime-spawned entity 就拒絕;`RuntimeSystem::save_state/load_state` 已經存在 | 確認。fps/rts/action/combat/rhythm/showcase 都**不支援** checkpoint(`checkpoint_supported` 預設 false),所以存檔裡的 health 只出現在 FSM/behavior 類型的世界 |
| E09 | `world.rs:796-848` `RuntimeRegistry{authoring,factories,plugins}`、`Plugin{id,register}`、`try_with` 會拒絕重複 plugin id、覆寫 system factory 或 action schema;`axiom-player` 的 `ensure_plugins(game.plugins)`;`CHANGELOG.md` tag `plugin-sdk-m5/m5.1` | 確認,直接擴充。缺口:不檢查 schema/resource/capability/topic 覆寫,沒有版本或依賴,也沒有 descriptor |
| E10 | `AGENTS.md` 要求「native FPS gameplay belongs in `axiom-runtime/src/fps`」「native integration belongs in `axiom-runtime/src/rts.rs`」「`axiom-runtime/src/combat.rs`」 | 確認,M1 先加新規則,M3 搬完後改寫 |
| E11 | `docs/architecture.md` 仍寫「RuntimeState 保存位置、生命」「`axiom-runtime/fps` 保留…」 | 確認,文件落後,M7 更新 |

### 3.1 Genre 模組使用的 runtime 內部介面

| 模組 | 用到的 crate 內部項目 |
|---|---|
| rhythm.rs | `ui::{Action,UiState}`、`world::*`(皆 pub);egui |
| showcase.rs | `presentation::RenderFrame`、`ui`、`world::*`(皆 pub) |
| fps/ | `presentation`、`ui`、`world`;直接使用 rapier3d |
| rts.rs | `combat::{snapshot,submit}`、`nameplate::active_view`、`ui::draw_generic`、`installed_registry`(測試) |
| action.rs | `combat::{snapshot,submit}`、`animation::AnimationCues`、`ui` |
| app/editor/world | **沒有**任何地方以型別引用 fps/rts/action/rhythm/showcase 系統(`system::<T>` 只用在 trigger/nav/fsm/interact/animation/tween/static_mesh/spatial_audio) |

這些模組幾乎只碰公開 API,所以把它們搬到依賴 `axiom-runtime` 的外部 crate 是可行的,不需要先重寫。

### 3.2 外部 SDK consumer(唯讀盤點)

私人遊戲外掛(`game-plugin`,釘在 tag `plugin-sdk-m5.1`)用到:`fn combat_bodies/combat_obstacles/combat_commit`、`state.combat`、`axiom_runtime::combat::{submit,snapshot}`、`state.set_health`、`fn draw_ui`(egui)、`axiom_runtime::installed_registry`、`axiom_action::{Session,Ability,Window,Obstacle,CameraTuning}`。M3 和 M5 對它是**破壞性**變更,必須發新 tag,並在 `CHANGELOG.md` 寫明遷移方式(本案不修改該 repo)。

### 3.3 受影響的內容與存檔

- 使用 `combat.session` 的內容:`content/m4`。使用 `core.health` 的內容:action、axiom-town、behavior-lab、fps、rts-bench、rts、skirmish(另有 `assets/worlds/` v1 fixture,經 `axiom-fps` legacy adapter 讀取)。使用 rhythm 或 showcase 的內容:effects-tour、love-no-war。
- Checkpoint v1(`save_version 1`)的 `EntityState` 帶有 `health` 鍵,並設了 `deny_unknown_fields`。舊存檔必須能繼續讀取。
- 預設 observe 投影(`axiom-core/src/observe.rs:41-72`)寫死了 `/player_health`、`/enemies_*`、`/rts/*`、`/rhythm`、`/action`、`/combat`、`/showcase`。欄位不存在時會進 `missing` 清單,不會產生假值,但清單本身含有 genre 名稱(M5 改成由 registry 提供)。

## 4. 基線結果

見 `CONFORMANCE.csv` BASE-01/02,原始輸出在 `target/engine-sep/m0/`,摘要如下:

| 檢查 | 指令 | 結果 |
|---|---|---|
| fmt | `cargo fmt --all -- --check` | 乾淨 |
| tests | `cargo test --workspace --no-fail-fast`(debug) | 91 個 test binary,**1342 passed / 0 failed / 7 ignored**,25 分 47 秒 |
| clippy | `cargo clippy --workspace --all-targets -- -D warnings` | 乾淨,7 分 01 秒 |
| golden scenarios | `scripts/engine-sep-golden.ps1`(每個 case 一個新 DB) | **21/21 ok**。三次執行的 `state_hash` 完全相同(同 build 下確定性成立)。摘要在 `evidence/m0-golden.json` |
| M0+M1 smoke | `scripts/m1-smoke-test.ps1` | PASS(FPS、空世界、雙相機、preview、activation、ADV 三種結局、locale、checkpoint、live command、data-only edit),53 秒 |
| combat smoke | `scripts/combat-smoke-test.ps1` | PASS(shared collision、集火、敵人死亡、聯合結局、hot reload、projected observe、冪等重試),28 秒;`support.png` 已人工檢視 |

Golden 不收 `skirmish-defeat`,因為它是 `docs/benchmark-ai-tasks.md` 某個 AI 任務編輯後才會出現的預期結果,存放的 pack 本身會得到 victory。`town-ui-effects` 會先套用 `examples/town-ui-effects.acl` 再跑。基線沒有任何既有失敗。

沒在 M0 跑的項目:effects、duet、m2 smoke 和 release 效能。效能 A/B 的做法是在 M6 用 `d372853` 開一個 worktree,和新版在同一個 session 建置、交錯量測,這比拿 M0 的舊數字直接比較更公平。

## 5. 架構決策與最小增量計畫

### ADR-SEP-01 Crate 佈局(修訂規格 §4 的「放哪裡」)

純演算法 crate(`axiom-fps`、`axiom-rts`、`axiom-action`、`axiom-combat`)維持只依賴 `axiom-core`,它們的 headless 測試因此不必連結 wgpu。原生整合搬進新的外掛 crate,外掛 crate 依賴 `axiom-runtime`:

```
crates/plugins/axiom-plugin-combat   (axiom-combat + runtime)       M3
crates/plugins/axiom-plugin-fps      (axiom-fps + runtime)          M3
crates/plugins/axiom-plugin-rts      (axiom-rts + plugin-combat)    M3
crates/plugins/axiom-plugin-action   (axiom-action + plugin-combat) M3
crates/plugins/axiom-plugin-rhythm   (runtime)                      M2
crates/plugins/axiom-plugin-showcase (runtime;展示範例)              M2
crates/axiom-official                (聚合:official_registry())    M2
```

替代方案是把 native 程式碼直接放進 `axiom-fps` 這類 crate。這樣做會讓純 schema 或演算法 crate 也拉進 wgpu 跟 egui,所以不採用。

### ADR-SEP-02 組合根

- `axiom-runtime` 提供 `base_registry()`(= 目前的 `RuntimeRegistry::core()`,只有核心和 behavior/motion)以及 `standard_registry()`(通用 engine modules:animation、audio、input、geometry、static_mesh、fsm、trigger、interact、path_follow、tween、nav_agent、physics、camera_rig、nameplate、ui_effects、vfx、postfx、shader、ibl resolver、editor topics、font verify)。
- `axiom-official::official_registry()` = standard + 全部官方玩法外掛。舊的 `installed_registry()` 在 M1 先保留,變成 `standard_registry()` 加上仍留在 runtime 內的 genre(過渡期),到 M2 從 runtime 移除,由 `axiom-official` 提供同名相容函式。
- `axiom` CLI(`main.rs`)與 `axiom-player` 的 `main.rs` 改用 `official_registry()`,行為不變。中性 player 是 `axiom-player` 這個 lib 加上 `standard_registry()`,以 example 或 bin 形式提供。

### ADR-SEP-03 通用 tick 階段取代 combat hook(M3)

目前的順序是:snapshot(所有 system)→ steps → `combat::resolve` → 每個 system 的 `combat_commit` → 事件交付 → `finish_step`。M3 用三個通用、可給非戰鬥外掛使用的 `RuntimeSystem` hook 表達同一順序:`begin_tick`(所有 step 之前,schedule 順序)、`resolve_tick`(所有 step 之後)、`commit_tick`(所有 resolve 之後)。另外加 `world_ready`,在 build 與 adopt 之後呼叫一次。Combat 的狀態放進 `RuntimeState` 的**具名 extension 槽**:註冊時需要 key、owner、Clone,並宣告存檔政策,不提供任意 `Any` locator。Golden trace 必須和基線一致(COM-01)。

### ADR-SEP-04 Health(M3)

`Health` 不再是 `CompiledEntity` 與 `RuntimeState` 的固定欄位。`core.health` 這個字串名稱維持不變,避免改壞內容,改由可選的 `axiom-plugin-stats`(或 combat 外掛的子能力)註冊。執行期資料改存在通用 typed column 或外掛擁有的 extension。FSM 的 `health_below` 與攻擊扣血改成透過「已註冊的 health 服務」取得,沒裝該服務時,只在 world 真的使用這些功能時拒絕載入。Checkpoint v1 reader 保留 `health` 鍵,寫出時移進 `systems` 或 `components`,`save_version` 2 的 reader 與 v1 並存。`state_hash` 對 health 投影保持相同的序列化,既有 recording 的 hash 不變;若做不到,就用一筆記錄過的格式遷移說明。

### ADR-SEP-05 執行期生命週期與存檔 envelope(M4)

結構變更走 `RuntimeState::apply_structure`(spawn、despawn 的原子批次,先整批驗證再套用),不另建命令緩衝:呼叫端都在 system step 或 extension hook 裡,本身就是同步點。只能 despawn runtime spawn 的 entity;authored entity 改用停用。刪除 policy 是「拒絕非葉節點,不 cascade」。被刪的 slot 進 free list,下次 spawn 重用時配新的 generation,所以舊 handle 解析不到新 entity。持有 per-slot 狀態的 system 用 `SlotTracker`(沒有結構變化時 O(1)),extension 用 `spawned`/`despawned` hook。insert/remove component 與 reparent 在出現兩個不相關的用例之前不提供。

外掛狀態以 envelope 存檔:extension 是 `{owner, version, state}`,system 是 `systems` 加 `system_versions`(沒有時視為 1)。比目前更新的版本、owner 不符、外掛未安裝、world 沒在跑的 system,一律拒絕;還原會先建好新 runtime 並驗證,成功才交換。runtime spawn 的 entity 是 transient,存檔時明確拒絕,還原時丟棄。

### 里程碑順序(依實際程式修正規格)

1. **M1**:`base_registry`、`standard_registry`;擴充 `Plugin`(在保留 `id`/`register` 的前提下加 `version`、`requires`,提供預設實作,不破壞既有外掛);讓 `try_with` 同時檢查 schema、resource、capability、topic、system descriptor 的覆寫,檢查依賴並做原子提交;排程循環與缺依賴的 diagnostic(先確認 core compiler 已有的部分);out-of-workspace 最小外掛 fixture(`tests/fixtures/external-plugin/`,獨立 `[workspace]`,以 path 依賴);discover 加 `plugins` topic,列出 owner 與 version。
2. **M2**:rhythm、showcase 搬到外掛 crate;建立 `axiom-official`;CLI 沒給 pack 時改成中性空世界(`--pack content/fps` 與 launcher 明確帶入);`game.json` 加 capability/version 需求與舊 manifest 相容策略;benchmark、`rts_stress`、`animation_demo` 移到 CLI/dev host。
3. **M3**:先做 ADR-SEP-03 的 hook 和 extension 槽,並用 golden 驗證等價;再把 combat、fps、rts、action 搬出去;最後處理 Health。
4. **M4–M7**:照規格表推進,每一步都更新 CSV。

## 6. 遺留與風險

- 這份計畫的工作量跨多個 session。`CONFORMANCE.csv` 只有附實測證據的項目才會標 PASS。
- M3 會改動 SDK(破壞性),私人外掛需要跟著遷移,所以 M3 完成時要發新 tag。
