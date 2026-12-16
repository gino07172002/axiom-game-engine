# Axiom Engine — 引擎／玩法解耦重構規格書

**版本：1.0-pre　｜　日期：2026-12-16　｜　狀態：可交付 Agent 實作，需 M0 核對基線**

## 0. 給開發 Agent 的執行摘要

本案是對既有 Axiom Rust workspace 的增量式架構重構，不是重寫引擎、刪除玩法或另建一套 ECS。目標是讓空世界、非戰鬥遊戲與任意第三方遊戲可使用通用引擎，不必編譯或註冊不相關的 FPS、RTS、Action、Combat、Rhythm、Showcase；現有玩法應成為可選用的外掛或範例專案。引擎仍需支援 AI 透過 ACL、Schema、交易、觀測、Scenario 開發與驗證遊戲。

先執行 M0 並提交盤點證據，再按 M1–M7 小步遷移。每個里程碑須有可執行測試、前後差異、回滾方案、相容性說明與更新的驗收表。不得用 feature flag 隱藏不合理的反向依賴來宣稱最終解耦；不得透過刪除既有功能、測試或內容使驗收通過。本文的目標模組名、trait 及示例語法屬設計提案，需依實際程式碼修訂；驗收不以檔名數量判定。

**優先順序：** P0 為真正的引擎／玩法分離及其必要 SDK；P1 為解除同一耦合所需的生命周期、存檔與通用能力；完整 UI 重寫、進階渲染、開放世界、網路等另案，不阻擋本次重構。

## 1. 前因後果與目標

Axiom 的差異化價值不是內建最多遊戲玩法，而是 AI-first 的通用世界資料、能力發現、可驗證的修改與可重現執行。既有架構已提供 World IR、Registry、SQLite revision、ACL、Headless API、Scenario、Native Plugin SDK、固定步進與 hot reload。這些機制必須保留。問題在於多種 Demo 的快速開發逐步把特定玩法的資料結構、步進 hook、UI、預設內容與包裝邏輯放入宿主。即使執行時某個玩法未啟用，編譯期與 API 仍可能依賴它，妨礙第三方外掛與未來通用用途。

本案須區分「能力」與「規則」：引擎提供 raycast、碰撞、計時、事件、動畫、資料儲存與輸入；射擊傷害、生命值意義、敵我規則、資源採集、節奏判定是可選玩法。高階玩法可由官方維護，甚至與引擎同一 repo 發行，但不得反向成為通用核心的依賴。不是把每項功能抽成 crate 就算完成，而是實際移除不必要的知識、依賴與生命週期耦合。

範圍以單機、通用 3D、AI-first 為主；不要求動態 Rust dylib ABI、第三方二進位沙箱、多人 lockstep、全新渲染器。既有固定步進 120 Hz 及同 build／平台可重現性須先維持；跨平台浮點完全一致不在本案承諾內。

## 2. 原始碼基線與已知問題

2026-12-16 透過公開 GitHub `main` 讀取以下檔案；未鎖定 commit SHA、未完整 clone、未編譯或跑 repository 測試。以下是已觀察到的程式結構，非修改後結果。Agent 必須在 M0 取得自己的 HEAD SHA、Cargo graph、完整搜尋及測試基線。若程式已變更，以當前證據更新盤點，不重複實作已完成項目。

| ID | 來源（repo 相對路徑） | 觀察及風險 |
|---|---|---|
| E01 | `crates/axiom-runtime/Cargo.toml` | runtime 直接依賴 `axiom-combat`、`axiom-fps`、`axiom-rts`、`axiom-action`。 |
| E02 | `crates/axiom-runtime/src/lib.rs` | `installed_registry()` 同時註冊上述玩法、Rhythm、Showcase 以及通用模組；另公開 demo、benchmark、editor 相關功能。 |
| E03 | `crates/axiom-runtime/src/world.rs` | `RuntimeState` 內建 `health`、`combat`、`gameplay`；`RuntimeSystem` 有 `combat_bodies`、`combat_obstacles`、`combat_commit`；世界建立、替換、固定步進具有 combat 專用流程。 |
| E04 | `crates/axiom-core/src/registry.rs` | `core.health` 預設隸屬 core，discovery 例子與 ACL 亦引用它。 |
| E05 | `crates/axiom-runtime/src/rhythm.rs`、`showcase.rs` | 前者具雙人表演及節奏命中規則；後者有展覽站點、控制、導覽資料與流程，均非引擎必要功能。 |
| E06 | `crates/axiom-cli/src/lib.rs` | `initial()` 在無 pack 時載入 `content/fps` 或 `axiom_fps::demo_world()`；CLI 預設啟動體驗與玩法耦合。 |
| E07 | `crates/axiom-runtime/src/world.rs` | `RuntimeSystem::draw_ui` 接受 egui 型別，`WorldRuntime::draw_ui` 直接呼叫系統 HUD。SDK 與 UI backend 耦合。 |
| E08 | `crates/axiom-runtime/src/checkpoint.rs` | `EntityState` 有 health 專用欄位；checkpoint 明確拒絕 runtime-spawned entity；原生 system state 已有 save/load 擴充介面。 |
| E09 | `CHANGELOG.md`、`crates/axiom-player/src/lib.rs` | 已有 Plugin、Registry 組合、custom CLI/Player 與 package plugin ID 檢查。應擴充而非重造。 |
| E10 | `AGENTS.md` | 既有指導明確將 FPS、RTS、Combat native integration 放進 runtime；需同步更新規範。 |
| E11 | `docs/architecture.md` | 已規定 authoring/runtime 分離、固定步進、穩定 ID、parity、遷移、事件與可觀測性；這些是回歸契約。文件可能落後程式。 |

來源連結：repo https://github.com/gino07172002/axiom-game-engine/tree/main ；各相對路徑可由同一 main 版本查閱。正式證據應改用 `blob/<SHA>/...#Lx-Ly`，並記錄查閱日期。

## 3. 邊界判準與 ADR

### 3.1 分層責任

| 層 | 何者屬於此層 |
|---|---|
| Core / Authoring | World IR、Schema、能力註冊、穩定 ID、引用、Prefab、交易、ACL、驗證、版本、差分 |
| Simulation Runtime / SDK | 系統生命週期、排程、固定時鐘、RNG、元件儲存、Entity 管理、事件、命令、通用 checkpoint、觀測與擴充契約 |
| Engine Modules | Render、Physics、Animation、Audio、Navigation、Input、通用 UI、FSM、Tween、Trigger、Camera、Asset；按需要安裝，不代表全部必須拆 crate |
| Gameplay Plugins | Health／Combat、FPS、RTS、Action、Rhythm、Narrative 的特定玩法層，以及其他可重用遊戲規則 |
| Game Projects | 地圖、角色、武器數值、科技樹、關卡、故事、勝負、具體 UI、專案資產及組合根 |
| Tools / Examples | Editor、CLI、Scenario harness、packager、benchmark、展示導覽與測試內容 |

判斷新功能：不相關的遊戲是否需要理解其語意？能否使用通用元件、事件與資料組合？是否迫使 RuntimeSystem 加專用 hook？如只為單一 Demo 存在，優先放 Demo；如可跨遊戲重用但屬規則，放可選 Plugin。例外必須提交 ADR 與至少兩種異質使用情境，且不得破壞依賴規則。

### 3.2 架構決策（已定方向）

- ADR-01：依賴向下，Core/SDK/通用 Runtime 不得依賴 Gameplay、Examples 或 Editor；同一 workspace 不表示強制連結。
- ADR-02：遊戲以顯式 composition root 選取 engine modules 與 gameplay plugins；預設中性 Player 不裝 genre。Editor 可用明確的 all-official profile，不能讓其反向污染 Runtime。
- ADR-03：沿用既有靜態 Rust Plugin SDK；外掛不等於執行時任意載入 dylib。只在有必要時抽 SDK crate，避免大規模無效搬檔。
- ADR-04：所有能力必須可 discovery、驗證、版本化；外掛不應為了提供 schema、system 或 command 而修改引擎。
- ADR-05：維持 authoring/runtime 資料及回滾語意區分；不允許外掛直接寫 SQLite 或繞過驗證。
- ADR-06：遊戲規則狀態由外掛擁有，核心只提供通用儲存、排程與讀寫契約；健康、傷害、戰鬥步驟不得是核心固定欄位。
- ADR-07：保留既有內容、舊版遷移及執行行為；不相容版本需明確 diagnostic 和可選相容外掛，不得默默丟失資料。
- ADR-08：Editor、AI、Scenario 使用同一組 authoring ops 和 typed runtime commands；現有 parity 不可退步。
- ADR-09：Render/UI extraction 不知 genre，不以 egui 作為正式 Gameplay SDK 必需型別；遵循另案 Axiom UI 規格，保留過渡 adapter。
- ADR-10：以實際 Cargo 依賴閉包、第三方外掛、空世界與跨玩法組合測試驗收，而非檔案位置、feature 數量或名稱。

## 4. 拆分清單與責任歸屬

| 現有區域 | 目標位置／處置 | 必須保留在通用層的能力 |
|---|---|---|
| `axiom-fps` + `runtime/fps/` | 可選官方 FPS plugin；將 native integration 與 schema adapter 移至同一外掛邊界；武器數值/關卡在 content | Input、Raycast、Capsule/Character Controller、Camera、動畫與音訊 |
| `axiom-rts` + `runtime/rts.rs` | 可選 RTS plugin；經濟、生產、人口、編隊、選取規則歸外掛或遊戲 | 通用 Navigation、Spatial Query、Entity lifecycle、輸入、UI 選取原語 |
| `axiom-action` + `runtime/action*` | 可選 Action plugin；攻擊、Combo、閃避無敵規則、能力及 actor schema 歸外掛 | 移動、碰撞、動畫事件、Timer、FSM、通用運動 |
| `axiom-combat` + `runtime/combat.rs` | 可選 Combat plugin；純演算法可保留獨立 library。跨 RTS/Action/FPS 規則由各外掛明確依賴或 adapter | 幾何、query、event、typed store、phase ordering |
| `core.health`、Health 專用 API | 移出必需 Core；Health 可做單獨可選 gameplay stats 或 Combat 子能力；保留舊資料的相容 decoder/adapter | 泛型元件資料、讀寫、Schema、保存、引用 |
| `rhythm.rs` | Rhythm plugin 或 duet example；依賴實際重用範圍決定 | 音訊時鐘、時間同步、動畫、精確輸入時間戳 |
| `showcase.rs`、`animation_demo` | 範例專案、展示 plugin；展覽分類/站點/展示相機/測試流程不可進 Runtime | VFX、材質、相機、程序化 geometry、骨架、RenderTexture |
| `rts_stress`、benchmark / measure | Benchmark host、dev harness；通用 profiler instrumentation 可保留 | 統計、固定步進、測量接口 |
| `gameplay.rs`、`core/gameplay.rs`、`narrative.rs` | 先按符號分類，不整檔搬走。通用事件／typed variables／behavior executor 保留為通用模組；對話、選項、結局、劇情 graph 等可選 Narrative；通用 UI Document 與 Localization 獨立 | 共用 event bus、bindings、FSM、Action、場景管理、typed state、UI |
| `nameplate.rs`、`interact.rs` | 通用世界空間標籤、互動 query/dispatch 可選 engine module；血條/敵我色、NPC 互動規則放玩法 | 可掛載 UI、距離／方向／遮擋 query |
| `editor`、`app`、`bridge`、`packaging`、`scenario` | 分開 host/tool 與 simulation；通用協定及 runtime service 留 SDK；發行 Player 不需 Editor、開發橋接與 benchmark | headless 可驗證性、受控 command mailbox、必要 runtime loader |
| `ui`、`bound_ui`、`ui_effects` | 通用 UI module；HUD 樣式與頁面在玩法/內容；egui adapter 保留至新 UI 對等 | Document、Binding、layout observation、typed action、通用特效 |

不得把「健康」換名為通用 `core.stats` 卻仍硬編碼扣血及死亡。不要一開始拆成二十個 crate；先移除 gameplay 反向依賴，再由實測耦合決定通用模組的實體分包。

## 5. 目標依賴與組合

示意（名稱非強制）：

```text
Game project / Custom player / Demo host / Editor host
       |                 |
       v                 v
Official gameplay plugins    Optional engine modules
  FPS / RTS / Action / Combat    physics / render / animation / ui ...
       |                 |
       +---------> Runtime SDK / Generic Runtime
                             |
                             v
                  Core IR / Authoring contracts
```

可有 `axiom-plugins-official` 聚合 crate，僅供相容 CLI、Editor 或明確選取的遊戲使用；基礎 runtime 不能依賴聚合 crate。建議公開 `base_registry()`（核心及明確指定通用能力）、`standard_registry()`（通用模組預設集合），`legacy_registry()` 或 `official_registry()` 由外部組合根提供。既有 `installed_registry()` 的呼叫端先做相容過渡，最終應遷移到顯式選擇；不允許為保住舊函式而讓 runtime 重新依賴 gameplay。若需保留舊路徑，使用相容 façade / 聚合 host 與有紀錄的 SDK breaking release，禁止循環依賴。

提供至少四種可建置組合：core/headless minimal、neutral standard、單玩法 custom player、all-official editor/demo。通用 CLI 無指定內容時載入中性空世界或要求選 pack（需固定契約），FPS demo 以顯式 `--pack` 或範例 executable 保留。manifest 必須依內容解析 required capability/plugin ID 和版本，含 transitive requirements；缺失、不相容、重複 ID/衝突需在載入前拒絕，禁止自動加裝隱藏玩法。現有 player 的 plugin ID 檢查必須保留並補足 capability/version 檢查。舊 manifest 需提供明確兼容策略。

## 6. Plugin SDK 目標契約

優先擴充現有 `Plugin`、`RuntimeRegistry`、`RuntimeSystem`、`RuntimeState`，不要先創造全新 ABI。以下為契約示意，不要求照抄 Rust 簽章：

```rust
// Illustrative API only; adapt to the actual registry and ownership model.
struct PluginDescriptor { /* id, version, engine_compat, requires, provides */ }
trait Plugin {
    fn descriptor(&self) -> PluginDescriptor;
    fn register(&self, registry: &mut Registration) -> Result<()>;
}
trait RuntimeSystem {
    fn step(&mut self, ctx: &mut StepContext, input: &ActionMap) -> Result<()>;
    // optional generic lifecycle / extraction / versioned state hooks
}
```

### 6.1 服務與擴充點

| 契約 | 需要提供的能力 |
|---|---|
| Registration | schema、resource、capability、system、action、migration、validation、discovery topic、package resolver；可檢查 owner 與版本 |
| Data access | 具型別 component query/read/write、通用 resource、穩定 handle、受驗證修改；禁止任意直接寫共享陣列破壞不變式 |
| Lifecycle | build/initialize、step、finish、transfer/hot reload、restore、dispose；失敗時不得部分啟用 |
| Scheduling | phase、before/after（可採現有 after 機制）、reads/writes、決定性排序、缺依賴及 cycle diagnostic |
| Command/Event | typed args/payload、owner、sequence、bounded queues、跨 plugin delivery、錯誤語意、避免無限遞迴 |
| Services | 通用 collision query、animation/audio cue、RNG、scene、input、asset、時間與實體管理；服務缺失明確拒絕或宣告 optional |
| Extension state | 可選 system-private state 與註冊的 typed resource；明確 ownership、snapshot、rollback、migration |
| Presentation | RenderFrame 或 backend-neutral UI/overlay 描述，不將 gameplay trait 綁死在 egui/wgpu 具體 context |
| Observation | 命名空間統計、投影 snapshot/delta、trace、diagnostic、系統及 capability 發現；不啟用的玩法不產生假欄位 |

Registration 必須可預驗證及原子提交；拒絕 namespace 衝突、重複 ID、覆蓋他人 schema/actions、缺 dependency 與循環。不能用 `Any` service locator 作為任意共享可變狀態的逃生門；若需要 type-erased resource，須有明確註冊 key、owner、借用規則、生命週期與存檔政策。所有 runtime service 的能力範圍與限制要能透過 `discover` 取得，且文件隨 API 一起更新。

### 6.2 Combat 解耦（高風險核心）

目前專用 hooks 應最終從通用 trait、world initialization、replace、step、checkpoint、observation 中移除。不能只將 `combat_bodies` 更名為 `plugin_bodies` 卻仍傳 combat-specific 型別。建議將原有流程用通用 phase/after 與 typed intent/resource/message 表示：

1. Combat plugin 在明確 phase 建立本 tick 需要的 body/obstacle snapshot（或採等價 pre-step system）。
2. Controller plugins 透過已宣告的 combat API 提交 intents；不要要求所有 RuntimeSystem 實作戰鬥方法。
3. Combat resolver 依現有順序決議，commit 一次；維持 generation/owner、friendly-fire、dodge window、資源守恆、single death transition。
4. 向跨包 event bus 發送 typed results；保持舊 event delivery 的先後、失敗回滾與重試語意。

這只是推薦映射；M0 需記錄舊步進精確順序、snapshot 時點、命令/事件 flush 與 hot reload 行為，使用 golden trace 驗證等價。若需增加通用 phase，應可被非戰鬥 plugin 利用。不要將現有 partial runtime batch 錯誤誤改為全域交易；維持 `batch_partial`/applied_count，除非版本化新 API。Authoring 原子性與 runtime batch 契約分別驗收。

### 6.3 Health 與既有內容遷移

最終 generic RuntimeState 不包含 `Vec<Option<Health>>` 或 `set_health`；schema 不屬無玩法的 base registry。可先保留舊字串 `core.health` 由可選 compat/stats plugin 註冊，避免大規模破壞內容，再按實際需求提供新 `stats.health` 或其他 namespace 的版本化 adapter。不得只做字串全域替換。盤點 typed struct、compiler special cases、ACL、discovery、tests、observation、diff、checkpoint、FPS v1 adapter、UI binding、assets。遷移須保持 min/max 校驗、邏輯 entity ID、數值、references、可重現 trace，舊 SQLite revision 不被覆寫。未知必要 schema 明確拒絕，保留舊資料可匯出，不可忽略欄位。舊 checkpoint 由明確支援的 reader 恢復；不支援的版本不可成功但丟狀態。

## 7. 解除耦合所需的通用能力

### 7.1 Entity 生命週期（P0 基礎／P1 擴展）

現有 spawn/generation handles 是基礎。先盤點是否已有 despawn、insert/remove component、reparent；未實作部分依本案交付需求逐步補齊。提供統一命令緩衝或等價安全同步點：spawn prefab、despawn、insert/remove、reparent；slot reuse 必須 bump generation，stale handle 拒絕且不影響新 entity。對 parent cycle、引用失效、刪除 parent 的 cascade/detach policy 做明確契約（建議預設拒絕未宣告 policy 的非葉節點刪除）；spatial/tag index、physics/animation/render/plugin 私有引用、scene enable state 一致更新。批次結構操作在容量/驗證失敗時不可部分提交；勿與既有 runtime command batch 的部分提交語意混用。

保留現有資源上限及錯誤可預期性，不要求無限 Entity；量測大規模 spawn/despawn 是否有 slot 洩漏或全世界複製瓶頸。Runtime entity 不應新增 authoring revision。必要的 storage 讀寫、query、生命週期事件與 pending command 管理需可被第三方 plugin 使用，不可直接依賴某個 Demo。

### 7.2 Checkpoint（P1，與拆分可分階段）

利用已有 system save/load hooks 建立具版本的 plugin state envelope：plugin/system ID、schema version、payload、持久化政策（persistent/transient/unsupported）；不把 gameplay private state 硬寫進宿主格式。短期容許對未支援動態 Entity 或待處理 queue 的情境明確拒絕存檔，不能降低舊能力。完整目標為 authored + runtime spawned entity 的 stable logical IDs、prefab identity、components、relations、active/disabled state、tick、RNG、plugin state、必要 pending events、可重建引用；transient entity 必須明示且不得被 persistent ref 無聲引用。先建立新 runtime、驗證版本/依賴/引用，再原子交換；舊狀態不可因壞存檔而變更。保留 checksum/上限/安全路徑、暫存寫入、相容 reader。對 same build/platform 比較 checkpoint → restore → N ticks 的 normalized state hash 與事件 trace；不宣稱跨平台 determinism。

### 7.3 通用 Behavior 與 Character Controller（P1）

保留現有 FSM、behavior.program、typed vars、event bindings，補上必要的 component read/write、spawn/despawn、query、timer、animation/audio calls。不要為了每個新規則增加宿主 action；用外掛註冊或 data-only behavior 組合。限制運算預算、queue 深度、型別、權限和副作用。Character Controller 抽取真正可跨 FPS、Action、NPC 的 capsule movement、ground、slope、step、moving platform、shape cast；保留各玩法速度、跳躍條件、瞄準、閃避及 AI 決策於外掛。既有平面導航保留，勿順便重做 NavMesh 或 physics backend。抽取新原語需有兩種獨立使用案例，且不破壞舊的 collision tolerance。

## 8. 與 Axiom UI、Editor 和 AI 介面的關係

本規格與另案 `Axiom_UI_SPECIFICATION_1.0-pre.md` 並行：通用 UI 核心不得依賴遊戲玩法；Gameplay 提供資料 binding、命名 Action、UI Document／AUL、backend-neutral overlay；Editor Inspector 由通用 schema 與外掛 metadata 生成。不要等待 AUL GPU backend 完成才拆玩法：建立暫時的 legacy egui adapter 及 host-side presentation extension，保留現有 FPS/RTS HUD 與 UI 行為；最終通用 simulation `RuntimeSystem` 不公開 egui Context。不要在本案重做整套 UI 或擅改 AUL 規格。

AI-first 不可回歸：同一 authoring op 支援 ACL、JSON API、GUI，preview 無寫入，apply CAS、undo append revision、durable authoring receipt、session-scoped runtime receipt、observable runtime revision。外掛新增內容操作亦遵循 parity；新能力 discover/schema 具 owner、version、參數、合法範圍、錯誤與 examples。外掛 observe trace 可查，但預設只回必要投影與 budget。Scenario 能從 host registry 執行同一 typed commands，無需 GUI 或 FPS 特例。診斷必須 machine-readable。不要用 serialized bytes 宣稱 Token 改善；如提出 token claims 須用實際 tokenizer/同等任務。

## 9. 分階段開發與退出條件

| 里程碑 | 實作工作 | 退出條件（驗收 ID 見 CSV） |
|---|---|---|
| M0 基線 | 鎖 SHA；盤點 Cargo deps/features、Registry、各符號 ownership、所有 pack/save/SDK consumers；跑官方 tests/smoke；記錄 trace/hash/screenshots/bench | BASE-01–03；明確列出原有失敗，不可藏匿 |
| M1 SDK 與 composition root | generic registration、profile、版本、service、phase；建立 neutral host、外部最小 plugin fixture；過渡相容 façade | DEP-01–03、SDK-01–04、AI-01；新路徑可跑空世界 |
| M2 低風險拆出 | showcase、rhythm、animation demo、benchmark；CLI neutral default；移除 default registry 的 genre registration（舊 host 另裝） | MIG-01–03、PKG-01–02；原有 showcase/rhythm 行為回歸 |
| M3 核心解耦 | 通用 phase/intent storage、Health adapter、Combat ownership；搬 FPS/RTS/Action native integration；去除 core 特例 | DEP-04–06、COM-01–03、MIG-04–05；三玩法/混合案例等價 |
| M4 生命週期與存檔 | 補安全 structural changes；跨 plugin state checkpoint、restore、遷移；通用 movement/query（視盤點） | LIFE-01–03、SAVE-01–04；明確不支援項不得被當完成 |
| M5 工具與呈現 | 分離 editor、benchmark、dev bridge 與 neutral player；egui adapter 及 backend-neutral 契約；拆 Narrative/UI 邊界 | DEP-07、AI-02–04、UI-01–02、PKG-03 |
| M6 外部遊戲驗收 | out-of-workspace custom plugin/player、data-only puzzle 或 sandbox、單玩法及跨玩法 composition；確認無核心修改 | EXT-01–03、REG-01–03、PERF-01 |
| M7 收尾 | 清除過渡反向依賴/legacy shim（保留外部相容 host）、文件/AGENTS/SDK tag/遷移指南、CI 禁止違反依賴 | DOC-01、ALL-01；驗收表無未解釋 fail |

里程碑可以交錯，但每次 PR 須可建置、可測、可回滾，且不以暫時 shim 冒充最終解耦。禁止一次巨大重構後才跑測試。M0 基線含失敗項目時，需修復或由維護者接受具體豁免，不能自行宣稱 PASS。

## 10. 驗收方法與交付證據

### 10.1 Cargo 與來源稽核

使用 `cargo metadata --format-version 1`、`cargo tree -p <target> --no-default-features -e normal`、選定 features 的 `cargo tree` 與 inverse tree，建立依賴閉包檢查（使用 package ID/resolve graph，分開 dev/build dependencies 及 workspace features）。`--all-features` 的官方聚合 host 可以包含玩法；neutral/core production closure 不可包含任何 gameplay/demo/editor crate，即使標 optional 但被 feature unification 啟用也要算失敗。不能只檢查 Cargo.toml 表面。CI 應分開建置 neutral、單玩法、official host。源碼稽核檢查 core schema、state、trait、step、checkpoint、dispatch、observe、UI 是否仍有 genre-specific 型別、hook 或依賴；測試 fixture 與 compatibility façade 明確列入 allowlist，不得對整個目錄豁免。

### 10.2 行為與視覺回歸

沿用 `AGENTS.md` 指定 Windows 環境 bootstrap 與測試：`. .\scripts\env.ps1`（必要時 `scripts/setup.ps1`），`cargo fmt --all`、`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`，以及 M0/M1/combat/effects smoke 等已存在腳本；M0 核實實際路徑及參數。測試使用隔離 DB、save 與 outputs；禁止動使用者的預設世界或存檔。對原有玩法記錄同一 seed、tick、input、typed commands、state hash、trace、事件與 screenshots；對比 semantic fields 時允許記錄過的 namespace/manifest 格式遷移，不得忽略真正 gameplay state。跨平台 GPU 比較以同後端、同相機、同素材、合理且事先記錄的容差及人類視覺檢查；不要宣稱像素完全一致除非實測。

### 10.3 效能驗收

M0 固定 machine/build/seed/scene/ticks，預熱後至少 5 次比較 median/p95 step time、CPU/RSS、GPU timing（如涉及渲染）、allocations（能測則測）、spawn/despawn throughput、binary size/依賴數。初始建議門檻：在同一環境舊玩法 median/p95 step time 不劣化超過 10%，無不斷增長的 slot 或資源洩漏；若測量噪音或架構必要成本使門檻不適用，先提交證據與替代門檻由維護者批准。這不是目前實測效能。編譯時間與 package 體積改善必須實測才能宣稱；不以 binary strip 掩蓋依賴耦合。

### 10.4 狀態與追蹤

交付 `CONFORMANCE.csv` 的更新副本（不刪原 ID），每條附 commit、測試路徑、執行命令、結果檔、環境、PASS/FAIL/BLOCKED/APPROVED_WAIVER、失敗原因。所有項目預設 NOT_RUN；本文未實作或執行 repository 測試。對 P0 必須 PASS 才可宣稱解耦完成；P1 未驗證只能宣稱階段性完成並列遺留。最終需可供另一 Agent 或人類重跑，不接受僅文字自評。

## 11. AGENTS.md 建議新增／替換規則

```text
The engine provides mechanisms, not game rules. Core and generic runtime
must not depend on gameplay, demo, or editor crates. Genre systems belong to
explicitly selected plugins, and demo rules belong to examples or game content.
Do not add genre-specific state, callbacks, event dispatch, or special cases to
the generic RuntimeSystem/RuntimeState. Add only the smallest reusable SDK
capability when a plugin cannot implement its behavior through public APIs.
Preserve authoring/runtime boundaries, headless/editor parity, stable IDs,
transaction semantics, hot reload, deterministic same-build scenario replay,
and explicit checkpoint compatibility. Do not write the user's DB directly.
Maintain an optional legacy composition host while migrating existing games.
Run dependency-boundary CI and external plugin tests along with existing tests.
Do not remove egui until the separate Axiom UI project passes parity gates.
Do not claim performance or token savings without measured evidence.
```

保留現有平台、測試、資料安全指示；移除或改寫原有要求 FPS/RTS/Combat native integration 放在 runtime 的段落，避免互相衝突。不要直接以本段覆蓋整份 AGENTS.md。

## 12. 非目標與完成定義

本次不是引擎全面功能擴充；Asset cooking/streaming、進階 renderer、完整 NavMesh、網路、通用腳本 VM、原生 UI 完整實作另列 roadmap。若解除耦合確實需要其中的最小能力，只做必要子集並寫 ADR。不要以抽象化為由使核心成為無型別通用 service bag，也不要將所有功能無差別變成外掛。可保留現有通用 module 的原生資料布局、效能與好用 API。

最終成功條件：全新的非戰鬥遊戲、單玩法官方遊戲、混合玩法與 out-of-workspace 第三方遊戲均能透過公開 SDK／資料建立；不修改通用引擎就能加新玩法；基礎 runtime production dependency closure 無 genre；舊功能、存檔、AI workflow 與必要效能通過驗收，且新架構有 CI 防止反向依賴復發。
