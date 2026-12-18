# 引擎／玩法解耦:里程碑紀錄

每個里程碑寫一段:做了什麼、怎麼驗證(指令與結果)、架構決策、還沒完成的項目。逐項狀態以 `CONFORMANCE.csv` 為準。重跑方式寫在各列的 `command` 欄。

## M0 基線(`d372853`)

見 `M0-BASELINE.md`。fmt 與 clippy 都乾淨;測試 1342 / 0 / 7;golden 21/21(三次執行的 hash 相同);M0+M1 與 combat smoke 都 PASS;沒有任何既有失敗。

## M1 SDK 與組合根

**做了什麼**

- `axiom_runtime::base_registry()`(核心)、`standard_registry()`(核心加上通用 engine modules,不含 genre)。`installed_registry()` 保留為過渡期的 legacy 組合,不改它的註冊順序。
- `Plugin::version()`、`Plugin::requires()`、`PluginRequirement`,都有預設實作,舊外掛不必修改。新增 `RuntimeRegistry::try_add`:預先驗證後原子提交,失敗時 registry 不變。外掛只能新增項目,修改或刪除任何已安裝項目都會被拒絕,涵蓋 capability 版本、component/resource/action descriptor(含 validator/normalizer 位址)、system descriptor、factory、topic、native event、event consumer、resource merger、migration、mover,以及 validator 等 hook 不得被移除或重排。
- `discover plugins` 列出 installed `{version, requires, provides}`。
- package lock 匯出的 native event 若沒有任何已安裝外掛宣告,診斷改為 `missing_capability`(原本是 `invalid_value`)。
- 外部 fixture `fixtures/external-plugin`:有自己的 `[workspace]`,只依賴公開 crate。
- `AGENTS.md` 新增「Engine and gameplay boundary」段落,並把原本「genre 放在 runtime」的指示改成過渡說明。
- 工具:`scripts/dep-closure.cjs`(production closure 與禁用清單)、`scripts/engine-sep-golden.ps1` 加 `-diff.cjs`(golden 對照)、`scripts/conformance-set.cjs`(只改指定那一列)。

**驗證**

| 指令 | 結果 |
|---|---|
| `cargo fmt --all` | 乾淨 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 乾淨(2 分 43 秒) |
| `cargo test --workspace --no-fail-fast` | 92 個 binary,**1345 / 0 / 7**(比基線多 3 個 composition 測試) |
| `cargo test --manifest-path fixtures/external-plugin/Cargo.toml` | 7/7。第一次建置 26 分鐘,沒有共用主 workspace 的 artifacts |
| `scripts/engine-sep-golden.ps1` 加 `-diff.cjs` | 21 個 case,0 差異(hash 與 M0 相同) |
| `tests/composition.rs` | 25 個中性 pack 在 standard 與 legacy 上跑 240 步,hash 相同;8 個玩法 pack 都以 `missing_capability` 拒絕 |

**決策**

- 內建 engine modules 不登記成 `Plugin`(沒有 plugin id)。它們是 engine 本體,如果登記成外掛,`game.json` 就會列出一堆 player 不需要也無從挑選的 id。官方玩法在搬出 runtime 時才變成有 id 的外掛(M2 起)。
- Plugin 的 schema 遷移沿用既有的 `TypeDescriptor.normalize`。這個機制只處理陣列形式的舊格式,已記入 SDK 限制,這次不擴大範圍。

**未完成**

- SDK-04:外部外掛的跨 package 事件,以及服務缺失時的宣告與行為,預計 M3 與通用 tick 階段一起做。
- DEP-01/02 的 Cargo 部分:要到 M3(genre)與 M5(editor/app)才會解除。

## M2 低風險拆出

**做了什麼**

- Rhythm 與 Showcase 搬出 `axiom-runtime`,改成外掛 crate `crates/plugins/rhythm`(`axiom-plugin-rhythm`,`RhythmPlugin`,id `axiom.rhythm`)與 `crates/plugins/showcase`(`axiom-plugin-showcase`,`ShowcasePlugin`,id `axiom.showcase`)。版本取自 crate 版本。
- 新增官方組合 crate `axiom-official`:`official_registry()` 是 `standard_registry()` 加上過渡期 genre(FPS/RTS/Action/Combat 仍在 runtime,透過 `#[doc(hidden)] register_transitional_gameplay` 註冊,M3 搬出),再 `try_add` 官方外掛。`axiom_runtime::installed_registry()` 已移除。runtime 自己的單元測試用 `#[cfg(test)] test_support`,以 `#[path]` 編譯外掛原始碼組出同一個 registry,所以 runtime 的正式依賴沒有反向依賴外掛。
- 開發工具 `animation_demo`、`benchmark`、`rts_stress` 搬到 `axiom-devtools`。`process_memory` 是通用量測,移到 `axiom_runtime::measure`。`animation_demo` 改用 `standard_registry()`,不需要任何玩法。
- 中性 CLI:沒給 `--pack` 時,新資料庫從中性空世界開始(與 `content/empty` 相同)。`Play Axiom.cmd`、`Edit Axiom.cmd`、`scripts/play.ps1` 只在資料庫不存在時才明確傳 `--pack content\fps`,所以既有使用者的存檔與世界不受影響。
- `game.json`:`package` 用 `required_plugins` 依內容解析必要外掛,依據是 `plugins` topic 的 `provides` 與 world 的 capability/system/component/resource,包含遞移的 `requires`;沒有在 topic 描述的外掛則保守地保留。新增 `plugin_versions` 欄位。player 要求 major 相同且版本不低於打包時的版本。舊 `game.json` 沒有 `plugin_versions` 時只比對 id,內容 capability 在載入時以 `missing_capability` 把關(PKG-02 的相容策略)。
- **更正 M0 的判斷**:M0 寫「genre 模組只用 public API」,這對 rhythm 不成立。它直接讀寫 `RuntimeState` 的私有欄位 `animation_cues`(檢查 clip、排入播放、hot reload 時轉移待播放的 cue),搬出後編譯失敗才發現。已改用既有的公開服務 `animation_clips`、`play_animation`、`cancel_animation_play`、`pending_animation_plays`,沒有開放新的 runtime 介面。行為等價:`play_animation` 同樣保留每個 actor 最新的 cue;`transfer` 執行時新狀態的 clip catalog 已經建好,而建構階段已檢查過 clip。golden 的 duet-lab 與 town-dance hash 不變。Action(`action.rs`)也直接使用 `animation_cues`,M3 搬 Action 時要用同樣的方式處理。

**驗證**

| 指令 | 結果 |
|---|---|
| `cargo fmt --all -- --check` | 乾淨 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 乾淨 |
| `cargo test --workspace --no-fail-fast` | 100 個 binary,**1349 / 0 / 7**(比 M1 多 4 個測試:官方組合、舊 `game.json`、內容決定外掛清單、中性 CLI) |
| `scripts/engine-sep-golden.ps1 -Exe target\engine-sep\m2-axiom.exe` 加 `-diff.cjs` | 21 個 case,0 差異(`evidence/m2-golden.json`) |
| CLI(隔離 DB,`target/engine-sep/m2/cli`) | 沒給 pack:`{"id":"empty","capabilities":{"core":1},"entities":0}`;`--pack content\fps`:`proving-ground`,有 fps capability;`discover plugins` 列出 `axiom.rhythm` 與 `axiom.showcase`,版本 0.4.0 |
| `schema` 與 M0 對照 | 唯一差異是 `package_topics` 多了 M1 的 `plugins`;capability、component、action 都相同 |
| `node scripts/dep-closure.cjs … axiom-runtime --forbid axiom-plugin-rhythm,axiom-plugin-showcase,axiom-devtools,axiom-official` | exit 0(`evidence/m2-closure.txt`) |
| `cargo test --manifest-path fixtures/external-plugin/Cargo.toml` | 7/7 |
| `scripts/effects-smoke-test.ps1` | PASS(`artifacts/effects-20261216-224025-452/report.json`):36 站截圖、即時編輯、重試、emitter 狀態、頂點階段拒絕。截圖已人工檢查(overview、P02),外掛提供的 showcase 面板正常。前兩次 M2 執行失敗,見下方「未完成」 |

**決策**

- 官方玩法登記成有 id 的外掛;通用 engine modules 仍不登記(見 M1 的決策)。
- `axiom`(CLI)與 `axiom-player` 這兩個 exe 目前依賴 `axiom-official`,因為 stock exe 要能跑所有官方內容。把它們拆成中性 host library 加官方 exe 是 M5 的工作(DEP-02/03 的 Cargo 部分)。
- `game.json` 的外掛清單依內容解析,不再列出 host 所有外掛。玩家程式要裝齊 `plugins` 列出的外掛,版本也要相容,才會啟動。

**未完成**

- FPS/RTS/Action/Combat 仍在 runtime(M3)。
- `axiom_runtime::register_transitional_gameplay` 是公開函式(doc hidden),M3 結束後移除。
- **effects smoke 的間歇性失敗,原因不明**:M2 前兩次完整執行都卡在最後的 live helper(`play --smoke-frames 900` 在 60 秒內沒有結束,stdout/stderr 都是空的)。第一次執行時外部 fixture 正在同時建置,第二次執行時機器沒有其他建置。之後 M2 再跑 7 次都通過(包括與 M0 交錯的 3 次;沒有加輪詢、等待條件與原腳本相同),M0 跑 4 次都通過;程序結束時間 M2 16–18 秒、M0 16–19 秒。沒能重現,所以無法認定是 M2 回歸,也無法排除。若再發生,`effects-smoke-test.ps1` 應在逾時時先 observe 一次,記下 tick/fps/activation 再結束程序。失敗的那次留在 `artifacts/effects-20261216-220654-623`。

## M3a 通用 tick hook 與 extension 槽(ADR-SEP-03)

**做了什麼**

- 新模組 `axiom_runtime::extension`:外掛以 `RuntimeRegistry::extension(key, ExtensionSpec)` 宣告具名 extension。`ExtensionSpec` 包含 `create(&World)`(world 需要時才建立)、checkpoint 政策(目前只有 `Refused`:存在時拒絕 checkpoint,不會默默丟掉),以及可選的 `begin_tick`/`ready`/`transfer`/`observe` hook。狀態放在 `RuntimeState` 的 extension 槽,只能以 key 加型別取得(`extension`、`extension_mut`、`with_extension`、`has_extension`),沒有只靠型別的查找。`with_extension` 會把槽暫時移出,讓 hook 同時拿到自己的狀態與其餘 state,不配置記憶體。
- `RuntimeSystem` 移除 `combat_bodies`/`combat_obstacles`/`combat_commit`,新增通用的 `world_ready`、`begin_tick`、`resolve_tick`、`commit_tick`。`RuntimeState.combat` 欄位移除。build、adopt、step、observe、checkpoint 只呼叫通用 hook。
- Combat 改用這套機制:extension `combat`(`combat::KEY`,存取用 `combat::combat`/`combat_mut`),`begin_tick` 清空 bodies,`ready` 驗證 config 與 scene,`transfer` 負責 hot reload 時的事件 backlog 檢查與計數繼承,`observe` 提供 `/metrics/combat`。`CombatSystem::resolve_tick` 結算傷害。Action、RTS 在 `world_ready` 提供靜態障礙物,在 `begin_tick` 提供 body snapshot,在 `commit_tick` 套用結果。
- 新測試 `tests/extensions.rs`:用一個與戰鬥無關的外掛驗證 hook 順序、沒有 capability 時不建立槽、checkpoint 拒絕、hot reload 經由 owner 的 transfer 搬移狀態、外掛不能取代已安裝的 extension。

**驗證**

| 指令 | 結果 |
|---|---|
| fmt、clippy `-D warnings` | 乾淨 |
| `cargo test --workspace --no-fail-fast` | 101 個 binary,**1354 / 0 / 7**(多出 5 個 extension 測試) |
| golden(`target/engine-sep/m3/axiom-m3a.exe`)對照 M0 | 21 個 case,0 差異 |
| `scripts/combat-smoke-test.ps1` | PASS(`artifacts/combat-20261216-235655-995`),support.png 已檢查:聯合結局,英雄 HP 264/300 |

**決策**

- 錯誤訊息與排序保持原樣:combat 的 config 驗證原本在 snapshot 之前,現在在 snapshot 之後的 `ready` 執行。只有 config 與 scene 同時無效時,先報哪一個才會不同。
- extension 的 `transfer` 只在同一個 world 的 reload 執行,和原本 combat 的行為相同。

**未完成**

- combat、fps、rts、action 的程式碼仍在 `axiom-runtime`(M3b 已搬出,見下節)。
- COM-03(跨外掛事件回滾)尚未補專門證據;SDK-04 的事件發佈與服務缺失行為仍待補。

## M3b FPS/RTS/Action/Combat 搬到外掛 crate(DEP-04)

**做了什麼**

- 新 crate:`crates/plugins/{fps,rts,action,combat}`(`axiom-plugin-*`),各自有 `Plugin`(`axiom.fps`/`axiom.rts`/`axiom.action`/`axiom.combat`)。原始碼用 `git mv` 搬移,保留歷史。`axiom-official` 依序登錄 fps、rts、action、combat、rhythm、showcase。
- combat extension 的共享狀態 `Combat` 移到純 crate `axiom_combat::session`(加上 `EventBus` trait,事件發佈由外掛以 runtime 的 `publish_event` 實作)。Action 與 RTS 各有一個小 `combat` 連結模組,只透過 `axiom_runtime` 的 extension API 加 `axiom_combat` 存取,不依賴 `axiom-plugin-combat`。
- Action 原本直接用 runtime 私有的 `animation_cues`/`audio`,改用公開的 `play_animation`、`cancel_animation_play`、`pending_animation_plays`、`audio_cues`、`emit_audio_at`(和 M2 的 Rhythm 同一套)。
- `nameplate::active_view` 改為 `pub`:RTS HUD 需要它,nameplate 本身是另一個用途。
- runtime 的單元測試仍用 `#[cfg(test)] test_support`,以 `#[path]` 編譯外掛原始碼組出官方 registry,所以外掛原始碼不能用 `crate::` 指向 runtime(已寫進 AGENTS.md)。

**驗證**

| 指令 | 結果 |
|---|---|
| `cargo metadata` → `node scripts/dep-closure.cjs target/engine-sep/m3/metadata.json axiom-runtime --forbid <全部玩法/外掛/official/devtools crate>` | exit 0。runtime closure 371 個 crate,workspace 成員只有 axiom-core、axiom-animation |
| golden(`target/engine-sep/m3/axiom-m3b.exe` → `golden-b`)對照 M0 | 21 個 case,0 差異。schema 只差 M1 已加的 `plugins` topic |
| `discover plugins` | fps、rts、action、combat、rhythm、showcase,皆 0.4.0 |
| fmt、clippy `-D warnings` | 乾淨(`fmt-b.log`、`clippy-b.log`) |
| `cargo test --workspace --no-fail-fast` | **1359 / 0 / 7**(107 個 test result)。doctest 第一次編譯到同時在改的 M3c 原始碼而失敗;把 M3c stash 掉後重跑 `cargo test --workspace --doc`,exit 0(`doc-b.log`) |
| `scripts/combat-smoke-test.ps1` | 功能斷言全過(headless 聯合結局、跨 controller 重試、hot reload authoring 重試、單次死亡)。最後 1200 幀的 live capture 沒在 60 秒內結束:這個 session 的 m4 場景只有約 6 幀/秒,M3a 的 exe 在同樣條件下也失敗(3 次),判定為環境問題,不是回歸。M3a 時的 PASS 見 `artifacts/combat-20261216-235655-995` |
| `scripts/m1-smoke-test.ps1` | PASS(含 M0 與 FPS live bridge)。先修了 `scripts/smoke-test.ps1`:M2 起 CLI 沒給 pack 會開中性空 world,這支腳本卻沒帶 `--pack content/fps` 就套 FPS 編輯(1ac34be) |

**未完成**

- Editor 仍在 `axiom-runtime`(M5),所以 DEP-01/DEP-02 的完整條件還沒達成。
- Health 仍是 runtime 內建狀態(M3c,ADR-SEP-04)。

## M3c Health 改由可選外掛擁有(ADR-SEP-04,DEP-06、MIG-04)

**做了什麼**

- `axiom_core::health`(新):`Health`(原本在 `ir.rs`,保留 re-export)、`HealthColumn`(每個 slot 的目前血量加 authored 值)、`register(&mut Registry)`,以及 `alive`/`defeated`/`value` 查詢函式。`Registry::core()` 不再註冊 `core.health`;`CompiledEntity::health`、`RuntimeState::health`、`RuntimeState::set_health` 都移除了。
- 新外掛 `axiom-plugin-stats`(`StatsPlugin`,id `axiom.stats`):註冊 schema,並以 extension `health` 擁有執行期血量:`create` 從編譯後(含 prefab 合併)的 components 建立、spawn 時擴充、`transfer` 處理 hot reload(目前值 + 新 authored − 舊 authored,clamp 到新 max,只處理 authored entity,規則和原本相同)、`ready` 驗證、checkpoint `Saved { save, load }`。`axiom-official` 第一個加入它;FPS、RTS、Action 外掛 `requires` 它。
- 通用引擎模組(FSM、interact、scenario、editor 檢視)改用 extension 查詢,沒有 column 時等同「沒有 entity 有血量」。FSM 的 machine 用到 `health_below` 或 `attack`、卻沒有任何外掛擁有 `core.health` 時,world 載入會被拒絕。
- Extension SDK:`ExtensionCreate` 改收 `&RuntimeState`(需要合併後的 components 與 slot 順序);`ExtensionCheckpoint::Saved`;checkpoint 新增 `extensions` 欄位。hot reload 時 extension 的 `transfer` 改在各 system 的 `transfer` **之前**執行。原本的血量邏輯就在 system transfer 之前;放在後面時,RTS/Action 先寫回的血量會被再加一次差值(`shared_combat` 測試抓到:42 變 14)。
- Checkpoint 相容:沿用這個 codebase 加選用欄位不升版的慣例(`rng`、`systems`、`events` 都是這樣加的),`save_version` 仍是 1。新存檔把血量寫在 `extensions.health`;舊存檔的 entity `health` 由 v1 reader 轉進 extension,layout 檢查不變。
- `state_hash`:沒有 column 時以全空陣列序列化,和原本 `Vec<Option<Health>>` 的 bytes 相同。

**驗證**

| 指令 | 結果 |
|---|---|
| `cargo test -p axiom-runtime --test health_plugin`(新) | 5/5:只有 stats 擁有 `core.health`;沒有 owner 時內容與 FSM 攻擊被拒;checkpoint 新格式、舊格式、layout 不符與未安裝 extension;hot reload 差值與 clamp;有無 owner 的 hash 相同 |
| `cargo test -p axiom-core` | 247/0 |
| fmt、clippy、`cargo test --workspace` | fmt、clippy 乾淨;**1364 / 0 / 7**(112 個 test result,含 doctest)。第一次全量跑出 31 個失敗,都是測試自己用 base registry 搭配 `core.health`,外加上面那個 transfer 順序 bug 與一個 editor dock 測試(單獨重跑 504/0/6 通過,全量重跑也過,視為偶發) |
| golden(`target/engine-sep/m3/axiom-m3c.exe` → `golden-c`)對照 M0 | 21 個 case,0 差異(scenario state hash 全部相同) |
| `scripts/m1-smoke-test.ps1` | PASS |
| `scripts/combat-smoke-test.ps1` | 同 M3b:headless 聯合結局與各功能斷言通過,最後 live capture 在這台機器目前的幀率下逾時(M3a exe 同樣失敗),環境問題 |

**決策與偏離**

- ADR-SEP-04 原本寫「`save_version` 2 reader 與 v1 並存」。實作改成不升版、加選用欄位,理由是 codebase 既有慣例,而且舊 reader 讀不到新欄位時本來就會拒絕(`deny_unknown_fields`),不會默默丟資料。
- `Health` 型別和 `HealthColumn` 放在 `axiom-core`(純資料),讓 runtime 的 FSM/interact 與各外掛不必依賴 stats 外掛 crate 就能讀寫;擁有權(schema 註冊、生命週期、checkpoint)在外掛。

## M4 執行期生命週期與存檔契約(ADR-SEP-05,LIFE-01..03、SAVE-01..04)

**做了什麼**

- **Despawn 與 slot 重用**(`RuntimeState::despawn`、`apply_structure`):只能移除 runtime spawn 的 entity。authored entity 一律拒絕(請停用或從內容刪除);有子節點的 entity 不會 cascade,子節點要先刪或同批刪。被移除的 slot 會清空 ID、tags、components、typed column row、transform 與控制旗標,並停用(`sync_scenes` 不會再把它打開)。之後的 spawn 優先重用最後釋放的 slot,並拿新的 generation,所以舊 handle 永遠解析不到新 entity。`resolve` 改成 O(1):以 handle 的 slot 直接比對 generation。
- **原子結構批次**(`StructuralOp::{Spawn, Despawn}`):整批先驗證(handle、重複、authored、子節點、ID 衝突、非有限座標、transform、component 值、entity/instance/camera 預算),全部通過才開始套用;任何一項失敗,整批都不生效。同一批內先 despawn 後 spawn,所以可以釋放一個 ID 再立刻重用。`spawn`/`despawn` 就是只有一個操作的批次。批次不會產生 authoring revision,也和 runtime command batch 的部分提交語意分開。
- **索引一致**:`TagIndex::assign`/`clear`;`ComponentTable::remove_slot`(也把指向被移除 entity 的 entity 欄位設為 None);`push` 依 slot 順序插入 row,而且先解析值再改 column,值無效時 table 不變。
- **通用 slot 追蹤**(`world::SlotTracker`、`SlotChange`):system 用來取代只會往後掃的 `scanned` 計數器。沒有 spawn/despawn 時為 O(1)(`RuntimeState::structure` 計數);有變化時回報 `Despawned(slot)`/`Spawned(slot)`,包含「刪除後被重用」。trigger 與 interact 會遺忘被刪除的候選者:被刪除的 entity 靜默離開 zone,不發 exit 事件(它已經不存在,事件無法指名它),也會清掉它在 `recent` 的紀錄。camera rig、nav agent、path follow、spatial audio、tween、physics 原本就拒絕 spawn 出來的對應元件;現在連重用的 slot 也會檢查,原本只往後掃的做法會漏掉。
- **Extension 生命週期 hook**:`ExtensionSpec::spawned`/`despawned`,由 `spawn`/`despawn` 呼叫。stats 外掛用它們維護血量 column,取代 M3c 在 `spawn` 裡的血量特例。
- **存檔 envelope**(SAVE-01):
  - Extension 的存檔狀態改成 `{owner, version, state}`(`checkpoint::ExtensionEnvelope`):owner 是註冊它的外掛(`try_add` 自動記錄),version 來自 `ExtensionCheckpoint::Saved { version, save, load }`,`load` 會收到存檔時的版本。
  - 新增 `ExtensionCheckpoint::Transient`:這類狀態不存,還原時沿用外掛從內容建立的狀態。
  - System 狀態加上 `Checkpoint.system_versions` 與 `RuntimeSystem::state_version`/`migrate_state`;舊存檔沒有這個欄位時視為版本 1。
  - 拒絕的情況:比目前更新的版本、owner 不符、外掛未安裝、world 沒在跑的 system。
- **還原與 runtime spawn**(SAVE-02 部分):`restore_checkpoint` 以前在 runtime 有 spawn 過的 entity 時一律拒絕(entity 數不符)。現在會丟掉那些 entity,它們的 handle 不再解析,generation 仍單調遞增。`checkpoint` 仍然**明確拒絕**含 runtime spawn entity 的狀態。

**驗證**

| 指令 | 結果 |
|---|---|
| `cargo test -p axiom-runtime --test lifecycle`(新) | 7/7:stale/偽造 handle 被拒,且不影響重用該 slot 的新 entity;authored entity 被拒;批次失敗時完全不變(重複 ID、NaN、重複 despawn、人口預算 +1);200 次 spawn/despawn 循環後無殘留;重用的 slot 會被重新掃描;hot reload;預算邊界與 free slot 計算 |
| `cargo test -p axiom-runtime --test save_contract`(新) | 5/5:envelope 與舊版(無 `system_versions`)reader;11 種壞存檔被拒且 runtime 不變;外掛未安裝被拒;還原時丟掉 runtime spawn 的 entity;checkpoint → 還原 → 120 tick 每 10 tick 的 hash 與 FSM 摘要,和不中斷的執行一致(同一 runtime、新 runtime、JSON 往返三種情況都一樣) |
| fmt、clippy(`-D warnings`)、`cargo test --workspace --no-fail-fast` | fmt、clippy 乾淨;**1375 passed / 1 failed / 7 ignored**(115 個 test result)。唯一的失敗是 `animator` 測試的假舊存檔只清了 `systems`、沒清新的 `system_versions`,被新的一致性檢查擋下。已把 fixture 改成真實的舊存檔(兩個都清掉);`physics` 與 `vfx` 的同類 fixture 也一併修正,讓它們回到原本要測的路徑。修正後這些 target 重跑通過(`target/engine-sep/m4/m4-tests.log`) |
| golden(`target/engine-sep/m4/axiom-m4.exe` → `golden`)對照 M0 | 21 個 case,0 差異 |
| `scripts/m1-smoke-test.ps1` | PASS(M0、QA、M1 的 checkpoint、live command 等) |
| `fixtures/external-plugin` `cargo test`(獨立 workspace,用 path 依賴) | 7/7(`target/engine-sep/m4/fixture.log`) |

**決策與偏離**

- 規格 LIFE-02 列的 insert/remove component 與 reparent **沒有實作**。目前沒有任何呼叫端需要,依 AGENTS「兩個不相關用例才加 SDK 能力」暫不提供,所以 LIFE-02 標 PARTIAL。批次原子性與容量失敗有測試。「拒絕非葉節點、不 cascade」的檢查有實作,但目前碰不到:runtime spawn 的 entity 沒有 parent,authored entity 本來就不能 despawn。所以這條沒有測試,等 reparent 出現時再補。
- SAVE-02 的完整目標(authored 加 persistent runtime entity、prefab identity、relations)**沒有做**。runtime spawn 的 entity 是 transient,存檔時明確拒絕,所以標 PARTIAL。之前已經能存的案例都沒有退步(既有 checkpoint 測試全過)。
- Hot reload 不保留 runtime spawn 的 entity,這是原有行為;RTS 這類外掛由自己的 `transfer` 重建單位。測試已鎖住這個行為。
- `extensions` 的格式從 M3c 的「直接放值」改成 envelope。M3c 只存在這條分支上、沒有發行,所以不另寫 reader;正式發行版的舊格式(entity `health`)仍由 v1 reader 讀取。

## M5 工具與呈現(DEP-07、AI-02..04、UI-01/02、PKG-03)

**做了什麼**

- **UI-01 HUD adapter**:`RuntimeSystem::draw_ui(&egui::Context, …)` 移除,改為 `RuntimeSystem::legacy_hud() -> Option<&dyn legacy_hud::LegacyHud>`。egui 的 `draw_ui` 搬到明確的 adapter trait `axiom_runtime::legacy_hud::LegacyHud`。通用模擬 trait、`Plugin` 與 extension SDK 不再出現任何 UI 後端型別。FPS、RTS、Action、Rhythm、Showcase 與 nameplate 的 HUD 改實作這個 adapter,程式碼本身沒有改動。宿主入口 `WorldRuntime::draw_ui` 不變。
- **PKG-03 玩家程式組合**:`axiom-player` 改成只有 lib,不再依賴 `axiom-official`。內建的 `axiom-player.exe` 移到新套件 `axiom-player-official`,執行檔名稱不變;新增 `axiom-player-neutral`(`standard_registry()`,不含任何玩法外掛);新增範例 `rts_player`(standard 加 stats、combat、rts)作為單玩法玩家程式。圖示建置腳本由兩個執行檔共用(`axiom-player/icon_build.rs`)。外部遊戲依賴的 lib API(`main_with`)不變。
- **AI-02**:parity 測試新增外掛擁有元件(`core.health`)的編輯,GUI(Add component + Inspector 表單)、ACL、JSON `apply` 三條路徑結果相同;沒有擁有它的外掛時,三條路徑一樣拒絕。parity 表也加了這一列。
- **AI-03**:外掛元件也通過交易測試:preview 不寫入、超出 max 被拒、CAS、undo 以新增 revision 還原且受 CAS 檢查、durable receipt 重試只套用一次、同 id 不同 payload 視為衝突、失敗的 request 不會用掉 id;live runtime 經 hot reload 跟上每個 revision。
- **AI-04**:中性 world 在 base、standard、official 三種 registry 下都沒有玩法欄位;外掛指標可用 `observe_delta` 的 fields 投影,超過 `max_bytes` 會明確拒絕,delta 只回報投影範圍內的變化。Scenario 使用 typed command 由 golden 證明(21 個 case,含 RTS、FPS、Action 外掛場景)。
- **UI-02**:ADV(敘事、事件、behavior、UI document、locale)不需要玩法外掛。四個 ADV scenario 在 `standard_registry()` 與 official 組合下的 state hash 與 assertion 完全相同。引擎原始碼裡沒有 ADV 專用的特例。

**驗證**

| 指令 | 結果 |
|---|---|
| `cargo test -p axiom-runtime --lib plugin_owned_component` | 1/1 |
| `cargo test -p axiom-runtime --test plugin_transactions --test plugin_observation --test ui_boundary --test narrative_boundary` | 2/2、2/2、2/2、1/1 |
| `scripts/player-composition-smoke.ps1` | PASS(`artifacts/player-composition-20261217-034711/report.json`):中性 ADV 與單玩法 RTS 都正常啟動並截圖(兩張圖已人工檢視:ADV 的 UI 與 RTS 的 HUD 都由 adapter 畫出);把中性 player 換進 RTS 包後,啟動在載入前被拒,crash.log 列出 `axiom.stats, axiom.rts`,資料庫與既有存檔的 SHA-256 不變 |
| `node scripts/dep-closure.cjs target/engine-sep/m5/metadata.json axiom-player-neutral axiom-player axiom-runtime --forbid <玩法/官方/devtools/cli>` | exit 0;`axiom-player-neutral` 的 workspace 閉包只有 `axiom-animation`、`axiom-core`、`axiom-player`、`axiom-runtime`(373 crates);`axiom-player-official` 為 385 crates,含全部官方外掛(`target/engine-sep/m5/closure.txt`) |
| fmt、clippy(`-D warnings`)、`cargo test --workspace --no-fail-fast`、`fixtures/external-plugin` | fmt、clippy 乾淨(第一次 clippy 抓到 RTS 的 adapter impl 被放在測試模組之後,`items_after_test_module`;已移到前面,重跑通過);**1385 / 0 / 7**(120 個 test result);fixture 7/7(`target/engine-sep/m5/`) |

**沒做完(誠實列出)**

- **DEP-07 的 editor 部分**:中性 player 的閉包已經不含玩法、demo(showcase)、benchmark(devtools)與 CLI,但 **editor 仍在 `axiom-runtime` 裡**(`src/editor` 約 5.3 萬行,`egui_dock` 在閉包內)。視窗宿主 `app.rs` 有 682 處引用 editor,而且 play 模式本身也會用到 editor 的子模組(`editor::game` 的 HUD 縮放、`editor::record`、`editor::Action`)。要拆開需要先把 `app.rs` 分成通用的 play 宿主與 editor 宿主,再把 editor 搬成獨立 crate;這是好幾個 session 的工作,這次沒做,所以 DEP-07 標 FAIL(部分)。開發橋接的政策是明確的:玩家程式預設不開 loopback 埠,只有自動化參數 `--port P` 才會開。

## M6 外部 SDK、遊戲組合與回歸(EXT-01..03、REG-01..03、PERF-01)

**做了什麼**

- **EXT-01**:外部外掛 fixture(獨立 `[workspace]` 與 lockfile,不屬於引擎 workspace)新增熱更新:`beacon.blink` 實作 `transfer`,同一個 world 換 revision 時保留燈的亮暗與計數,週期改用新內容。SDK 依賴加上版本需求(`path` + `version = "0.4"`),引擎 SDK 版本不符時 Cargo 會拒絕。CI 新增 fixture 測試步驟。
- **EXT-02**:`physics-lab`(沙盒)與 `joint-lab`(關節謎題)兩個純資料包,在 `standard_registry()`(沒有外掛、沒有 `core.health`、沒有任何 extension、沒有玩法 capability)上跑完既有 scenario,state hash 與 assertion 和 official 組合完全相同(`tests/neutral_games.rs`)。
- **EXT-03**:單玩法玩家程式從範例改成獨立套件 `axiom-player-rts`(standard + stats + combat + rts)。它的依賴閉包不含 FPS、Action、Rhythm、Showcase、official、devtools 與 CLI。`tests/partial_compositions.rs` 驗證三件事:RTS 遊戲在只有 RTS 的組合上結束狀態與 official 相同;RTS/Action 混合包 `content/m4` 的兩個 scenario 在「RTS + Action + 共用」組合上與 official 相同;同一個混合包放到缺 Action 的組合會被拒絕。
- **REG-03**:hot reload 失敗路徑補上兩種:外掛 system 的 `transfer` 拒絕(fixture 的 `fixture.fragile`)與 extension owner 的 transfer hook 拒絕(`tests/extensions.rs`)。兩種情況都保留舊世界(rev、tick、狀態不變,之後繼續跑),錯誤寫在 `observe` 的 `activation_error`。
- **工具**:新增 `scripts/visual-diff.ps1`(同名截圖逐像素比較,容差 16、平均差 ≤ 2.0、超出比例 ≤ 1%)。`scripts/dep-closure.cjs` 的 `--forbid` 支援 `prefix-*`。**之前的 M5 指令寫了 `axiom-plugin-*`,但腳本當時不支援萬用字元,這一項其實沒有檢查到**;M5 的結論沒有錯(印出的閉包清單裡沒有任何外掛),但檢查本身比指令看起來弱。現在已修正,並附上反向對照(official player 用 `axiom-plugin-*` 會 exit 1)。CI 新增依賴邊界步驟。

**驗證**

| 指令 | 結果 |
|---|---|
| `cargo test -p axiom-runtime --test neutral_games --test partial_compositions --test extensions` | 2/2、4/4、6/6 |
| `cargo test --manifest-path fixtures/external-plugin/Cargo.toml` | 10/10(新增熱更新、無效編輯保留舊世界、外掛 transfer 失敗三個測試) |
| `node scripts/dep-closure.cjs …`(`evidence/m6-closure.txt`) | runtime/core、neutral player、RTS player 三組 exit 0;`axiom-player-rts` 378 crates,workspace 閉包只有 animation、combat、core、player、plugin-combat、plugin-rts、plugin-stats、rts、runtime;反向對照 exit 1 |
| `scripts/m1-smoke-test.ps1`(目前 HEAD 的 debug exe) | PASS:M0、QA、M1 三份報告(`artifacts/{m0,qa,m1}-20261217-0425*`) |
| `scripts/combat-smoke-test.ps1` | 功能全部通過,但最後一步等 live player 結束的 60 秒上限沒過:這台機器 debug 跑 1200 frame 要 138 秒。**同一台機器、同一份腳本用 M0 基線 exe 也要 140 秒**,所以不是這次重構造成的退步,是環境。把等待上限放寬的診斷版本兩個 exe 都 PASS;腳本本身沒改(記入 backlog) |
| `scripts/visual-diff.ps1`,M0 基線截圖對 HEAD(`evidence/m6-visual.json`) | 13 張全部在容差內;9 張逐像素相同(empty、gameplay、menu 的平均差 ≤ 0.05)。`support.png`(combat live 截圖)平均差 0.14:那是 bridge 依牆鐘送指令的 live 畫面,M0 exe 自己跑兩次也差 0.18–0.19;兩張已人工比對,HUD、血量、tick、結局相同,只差一個單位的位置。確定性的 scenario state hash 三次都是 `7858059e80f1036c` |
| `scripts/player-composition-smoke.ps1`(改用 `axiom-player-rts.exe`) | PASS(`artifacts/player-composition-20261217-043622`),RTS 截圖已人工檢視 |
| PERF-01:release A/B,M0 `d372853`(D: 上的 worktree)對 HEAD,`m2-stress-test.ps1 -Runs 5` 交錯跑兩輪(每邊每種人口 10 次,fresh process) | 最差 step 比例 ×1.042(128 單位 p95),門檻 ×1.10 內,PASS。p50:64 單位 ×1.016、128 ×1.017、256 ×1.035;p95:×0.967、×1.042、×1.026。記憶體:peak working set 多 1.0–1.3 MB,private bytes 多 1.1–1.5 MB;exe 43.0 → 45.5 MB(`evidence/m6-perf.json`)。只是 headless CPU 量測,不是 GPU 或 FPS 數字 |
| fmt、clippy、`cargo test --workspace --no-fail-fast`、fixture | fmt、clippy(`-D warnings`)乾淨;**1391 / 1 / 7**(123 個 test result,`target/engine-sep/m6/test.log`);fixture 10/10。唯一的失敗是 `audio_files::pack_file_clips_resolve_decode_and_play_like_procedural_ones`:它比較全行程共用的 PCM 快取大小,同一個測試執行檔裡平行執行的其他測試會在兩次讀取之間解碼檔案。單獨跑與 `--test-threads=1` 都通過,平行跑 6 次失敗 1 次;測試與快取在 M6 之前就存在,M6 沒有改音訊程式碼。修法:這個檔案裡會解碼的測試共用一把鎖依序執行;修好後連跑 12 次 12 次通過 |

**沒做完(誠實列出)**

- **EXT-01 的 CI**:CI 步驟已寫進 `.github/workflows/ci.yml`,本機用同樣指令跑過,但分支沒有 push,所以 GitHub 上還沒有實際跑過。fixture 是 repo 內的獨立 workspace,不是獨立 repo。
- **記憶體**:每個 fresh process 多出 1–1.5 MB,原因沒有追到(可能是外掛註冊表、extension 規格與較大的執行檔);沒有洩漏測試,只有 fresh process 的上限量測與 M4 的 slot 重用測試。

## Codex review(gpt-6.2-sol,reasoning high,唯讀)

第一輪審查範圍是 `main...HEAD`(`77c2955`),報了 5 個 P0、4 個 P1(`target/engine-sep/review/codex-1.md`)。九項都先讀程式碼確認,再寫測試重現,全部屬實,而且都是這個分支造成的,所以都修了。每個新測試都做過反向檢查:把修正改回去,測試會失敗;改回來,測試通過。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P0-1 | `scripts/play.ps1` 與兩個 `.cmd` 先檢查 `data/*.sqlite` 存不存在,再用 `--pack` 啟動;兩步之間若有別的程序建立資料庫,會被整個換成 FPS 世界 | 新增 CLI 選項 `--seed-pack DIR`:只在**新**資料庫時當作初始世界,既有資料庫一律不動;與 `--pack` 互斥。三個啟動器都改成直接帶 `--seed-pack`,不再先檢查檔案 | `crates/axiom-cli/tests/seed_pack.rs` |
| P0-2 | 空出的 slot 在 `ids[slot]` 上帶著新 generation,`resolve` 不檢查 slot 是否有實體,同一個 slot 可以被 despawn 第二次,free list 會重複 | `resolve` 不接受已釋放的 slot | `lifecycle.rs::a_free_slot_cannot_be_despawned_again_through_its_current_handle` |
| P0-3 | 讀檔時先用 `Self::new` 建好系統,才把 handle 換成現行的;系統的 `SlotTracker` 記錄的是舊 generation,下一次 spawn 時把 authored 實體當成新生成,interact 因此停擺 | 讀檔改用 `new_replacing(..., self.replacement(0))`:系統工廠執行前 handle 就已是最終值 | `reload_handles.rs::restore_after_a_reload_keeps_interaction_running_through_the_next_spawn` |
| P0-4 | 存檔少了某個 `Saved` extension 的項目時仍可讀入,該狀態默默從內容重新開始 | runtime 有、而且會存的 extension,讀檔時必須在存檔裡 | `save_contract.rs` 新增 `missing extension state` 案例 |
| P0-5 | `HealthColumn::damage` 給負值可以超過 max;存檔照存,讀檔卻拒絕 | `damage` 限制在 `0..=max`(NaN 落在 0);stats 外掛存檔前先驗證欄位 | `health_plugin.rs::health_stays_in_range_and_an_invalid_value_is_never_saved` |
| P1-1 | M4 的 O(1) `resolve` 只看 `id.slot`;hot reload 後實體換到別的 slot,保留的 handle 就找不到了(`main` 是全表搜尋) | 先看 `id.slot`,沒有再全表搜尋(handle 唯一,不會比 `main` 慢);`apply_structure` 改用 resolve 得到的 slot 來 retire | `reload_handles.rs::a_kept_handle_resolves_after_a_reload_moves_its_entity` |
| P1-2 | 被引用的實體本身在該型別表沒有 row 時,`remove_slot` 提早 return,沒清掉指向它的引用;slot 重用後引用會指到新實體 | 不論有沒有 row 都清引用 | `lifecycle.rs::a_typed_reference_never_moves_to_the_entity_that_reuses_its_target_slot` |
| P1-3 | 沒有任何生命值的內容(例如 ADV)在官方 player 存檔時也會寫出 `health` envelope,換成中性 player 就讀不了 | 沒有任何實體有 `core.health` 時,stats 外掛不建立欄位,存檔裡也就沒有 health 狀態(與 `main` 相同);讀取端本來就把「沒有欄位」當成「沒有實體有生命值」,scenario hash 不變 | `save_contract.rs::a_save_whose_plugin_is_not_installed_is_refused`(改寫)、`health_plugin.rs::content_without_health_has_no_column_and_saves_no_health` |
| P1-4 | `required_plugins` 沒把「pack 匯出或匯入的 native event 契約」算進去,缺提供者的 player 能通過 manifest 預檢 | 把 package lock 的 exports/imports events 也算進 `uses` | `packaging.rs::game_file_lists_only_the_plugins_the_content_uses`(新增事件案例) |

驗證:修正後跑完整 gate,fmt 與 clippy 乾淨、fixture 10/10、**1398 / 1 / 7**(`target/engine-sep/review/test.log`)。唯一失敗的是我自己新加的 P0-4 案例預期錯了:刪掉 `health` 項目後,存檔會被當成舊格式處理,一樣會被拒絕,只是錯誤訊息是「layout mismatch」。已改正預期,並在 `extensions.rs` 用一個非 health 的 `Saved` extension 加了通用的缺項測試(反向檢查同樣做過)。另外補了一條相容規則:這個分支較早的建置,會替沒有生命值的內容寫出全空的 health envelope;讀這種存檔時略過它(有沒有裝 stats 都一樣),其他內容照樣檢查。之後重跑受影響的測試目標(`extensions` 7/7、`save_contract` 5/5、`health_plugin` 7/7),fmt 與 clippy 也乾淨。

第二輪審查範圍是 `c4ef9be`(第一輪修正),報了 5 個 P0、3 個 P1、1 個 P2(`target/engine-sep/review/codex-2.md`)。第一輪九項中有七項確認已修好;P0-5 與 P1-4 只修了一部分,剩下的情況列在下表(R2-5、R2-8)。表中八項都先讀程式碼確認,確實存在,都是這個分支造成的,全部修正。P1-3 第一輪的修法(沒有生命值就不建立欄位)本身造成 R2-2,所以撤回,改成 R2-7 的作法。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| R2-1 | GUI 啟動時 `--seed-pack` 在開資料庫前就讀 pack:資料庫已存在、pack 卻壞了或不在,遊戲就打不開;舊版 exe 不認得這個選項,啟動器直接失敗 | 新函式 `seed_for`:資料庫存在時不讀 pack(play 與 editor 兩條路徑都用);兩個 `.cmd` 在 exit 2(clap 用法錯誤)時改用不帶它的指令。已用 M0 的 exe 確認:會 exit 2,而且不會建立資料庫 | `lib.rs::the_seed_pack_is_read_only_for_a_new_database`、`seed_pack.rs`(既有資料庫 + 不存在的 pack) |
| R2-2 | 沒有 authored 生命值的世界不建立 health 欄位,之後 spawn 的帶生命值實體就沒有生命值 | 撤回第一輪 P1-3 的作法:每個世界都建立欄位 | `health_plugin.rs::a_spawned_entity_gets_health_even_when_no_authored_entity_has_any` |
| R2-3 | 第一輪 P0-4 的「存檔必須有每個 Saved extension」會拒絕正當的存檔:extension 從 Transient 改成 Saved,或後來才裝的外掛 | 改成由 owner 決定:缺項時呼叫 `load(state, 0, Null)`,沒有東西會遺失才接受(stats:沒有實體有生命值)。契約寫在 `ExtensionLoad` 的文件 | `extensions.rs`(CountPlugin 在版本 0 時拒絕)、`save_contract.rs` |
| R2-4 | M3c 存檔把 `health` 寫成裸陣列,目前的 envelope 格式(`deny_unknown_fields`)讀不了 | `extensions` 用 `read_extensions` 解析:只有 `health` 接受裸陣列,讀成 `axiom.stats` 版本 1;其他 key 仍必須是 envelope | `health_plugin.rs::saves_with_the_first_bare_health_form_still_load` |
| R2-5 | 對 authored 實體 `put(None)` 後仍可存檔,但讀檔會以 layout 不符拒絕 | stats 存檔時檢查每個 authored slot:有沒有生命值要和內容一致 | `health_plugin.rs::a_health_layout_the_loader_would_refuse_is_never_saved` |
| R2-6 | 讀檔與 hot reload 時,extension 建構子在換成最終 handle 之前就執行,保留的是舊 handle | 先換 handle,再跑 extension 建構子與系統工廠 | `extensions.rs::handles_kept_by_extension_constructors_resolve_after_reload_and_restore` |
| R2-7 | 第一輪的相容規則只要 `health` 全是 null 就略過,不檢查 owner 與版本 | 只有在 runtime 沒有 health、owner 是 `axiom.stats`、版本 1、長度等於 authored 實體數且全是 null 時才略過 | `save_contract.rs::saves_move_between_the_official_and_the_neutral_host_only_when_nothing_is_lost`(四種應拒絕的 envelope) |
| R2-8 | 只登記 `event_consumers` 的外掛不會寫進 `game.json` | pack 匯入事件的 consumer 也納入 `uses` | `packaging.rs::game_file_lists_only_the_plugins_the_content_uses` |

P2(讀檔時 generation 配置器多前進 1)不影響正確性,列入待辦。

驗證:十個反向檢查都做過(把修正改回去,對應測試會失敗):R2-1、R2-2、R2-3、R2-4、R2-5、R2-6、R2-8 各一個,R2-7 的 owner、版本、長度三個條件各一個。完整 gate:fmt 與 clippy 乾淨,**1405 / 0 / 7**(`target/engine-sep/review/test-r2.log`);外部外掛 fixture 10/10;`axiom-runtime`/`axiom-core` 的依賴閉包檢查 exit 0。

第三輪審查範圍是 `396b473`(第二輪修正),報了 4 個 P0、3 個 P1(`target/engine-sep/review/codex-3.md`)。第二輪八項確認修好,其中三項(R2-1、R2-3、R2-5)還有未涵蓋的情況。只有 R3-4 是 `396b473` 造成的,其他是更早就存在的問題,但都在這個分支的程式碼裡,依收斂規則全部修正。R3-1 與 R3-5 取代 R2-1 的 `seed_for`,R3-4 取代 R2-3 的「版本 0」作法。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| R3-1(P0)、R3-5(P1) | `seed_for` 用路徑存不存在來判斷新資料庫:SQLite URI 寫法的既有資料庫仍會去讀 seed;空檔案或沒有 revision 的資料庫則略過 seed | 改成 `seed_database`:在 `run` 之前先用 `Store::open_lazy` 開資料庫,由開啟時的 transaction 決定是否新資料庫(與 headless 指令相同)。Windows 上絕對路徑的 URI 本來就會在 store 的 `create_dir_all` 失敗,現在 GUI 與 headless 對 URI 的處理一致 | `lib.rs::the_seed_pack_is_read_only_for_a_new_database`(空檔案、既有資料庫加不存在的 seed、新資料庫加不存在的 seed) |
| R3-2(P0) | `HealthColumn::push` 多出一列後仍可存檔,讀檔會拒絕 | stats 存檔時檢查列數等於實體數 | `health_plugin.rs::a_health_row_without_an_entity_is_never_saved` |
| R3-3(P0) | 直接呼叫 `axiom_plugin_stats::register` 的宿主,extension owner 是空字串,讀不了 M3c 存檔,中性 player 也讀不了它的存檔 | `register` 自己把 owner 設成 `axiom.stats`(`try_add` 設的值相同) | `health_plugin.rs::a_host_registering_health_directly_saves_under_the_stats_owner` |
| R3-4(P0,`396b473` 造成) | 用版本 0 呼叫既有的 `ExtensionLoad`:原本保證版本在 `1..=version`,窮舉 match 的 loader 會 panic,寬鬆的 loader 會默默接受遺失的狀態 | 改成選用的 `ExtensionSpec::missing` hook;沒設定就拒絕。`load` 的版本保證恢復原狀。stats 設定這個 hook | `extensions.rs`(沒有 hook 時拒絕;CountPlugin 的 load 對非 1 的版本 panic)、`save_contract.rs`(stats 的 hook) |
| R3-6(P1) | 背景 hot reload 建置期間,執行中的 runtime 用同一個 ID 重新 spawn 兩邊共有的實體;`adopt` 換上新 handle,建構子或系統工廠保留的 snapshot handle 就失效 | `WorldRuntime::replacement_is_current`:`poll_activation` 採用前檢查;過期就丟棄並針對目前的 runtime 重建,連續最多 3 次,之後回報 activation 失敗 | `world.rs::a_replacement_is_stale_when_an_entity_it_shares_was_respawned_meanwhile`、`app.rs::a_background_build_made_stale_by_a_respawn_is_rebuilt_not_adopted` |
| R3-7(P1) | 用到 `health_below`/`attack` 的 FSM 而沒有實體有生命值時,`game.json` 不列 `axiom.stats`,中性 player 通過預檢後才失敗 | `fsm::uses_health`;`required_plugins` 把這種世界當成使用 `core.health` | `health_plugin.rs::fsm_health_features_are_refused_without_the_owner`(新增打包斷言) |

驗證:八個反向檢查都做過(R3-1/5、R3-2、R3-3、R3-4 的 stats hook 與「沒有 hook 就拒絕」、R3-6 的判斷式與 app 接線、R3-7),把修正改回去,對應測試都會失敗。完整 gate:fmt 與 clippy 乾淨,**1409 / 0 / 7**(`target/engine-sep/review/test-r3.log`);外部外掛 fixture 10/10。

第四輪審查範圍是 `d95bbf7`(第三輪修正),報了 3 個 P0、8 個 P1(`target/engine-sep/review/codex-4.md`)。R3-2 與 R3-4 確認修好。大部分新問題來自第三輪的修正本身:R3-6 的「過期就重建」迴圈造成 1 個 P0(系統工廠自己 spawn 固定 ID 的實體時,每次重建都被判為過期,revision 永遠無法生效)和 3 個 P1(重建時清掉 retry 的取消標記、重建次數被別的 revision 用掉、在主執行緒讀取並解碼新 revision)。R3-1 的「先開一次資料庫」造成 2 個 P1(`:memory:` 的 seed 消失、第二次開啟多一個 writer lock 失敗的時間窗)。處理方式:

- **撤回 R3-6**(`world.rs`、`app.rs` 還原成 `396b473`)。它要處理的問題在這之前就存在,而且範圍很窄:背景 hot reload 建置期間,編輯新增的 authored ID 剛好等於一個 runtime spawn 的實體,而且該實體在建置期間被 despawn 或重新 spawn;結果是工廠或建構子保留的 handle 失效。第四輪另外報的「只有 despawn」變形也是同一個問題。目前沒有不會引入更大回歸的修法,**列為已知限制,未修正**(見下方待辦)。
- **R3-1 改用單次開啟**:新增 `axiom_runtime::run_lazy`,`play`/`editor` 沒有 `--pack` 時把「第一個世界」交給 `Store::open_lazy`,在 `run` 唯一一次開啟資料庫的 transaction 裡決定是否 seed。`:memory:` 與空檔案會被 seed,既有資料庫不讀 seed,也不再有第二次開啟。
- **R3-7 改為只看 agent 用到的機器**(authored 實體與 prefab 的 `fsm.agent`),而且只讀定義、不編譯:沒有 agent 使用的機器不再讓遊戲需要 stats,初始狀態不存在的定義也不會讓 `required_plugins` panic。
- **R3-3 的相容**:`health` envelope 的 owner 是空字串時讀成 `axiom.stats`(`396b473` 直接註冊的宿主寫出的存檔)。

| # | 測試 |
|---|---|
| R4 seed(`:memory:`、單次開啟) | `lib.rs::the_seed_pack_is_read_only_for_a_new_database`(空檔案、既有資料庫加不存在的 seed、`:memory:`、沒有 seed、新資料庫加不存在的 seed) |
| R4 FSM | `health_plugin.rs::fsm_health_features_are_refused_without_the_owner`(沒有 agent 使用的 attack 機器、不存在的初始狀態) |
| R4 owner | `health_plugin.rs::health_saves_with_an_empty_owner_still_load` |

第四輪的「Play 啟動失敗會留下未完成的 activation」在 `main` 就已存在(`editor_play` 先 detach 再準備 preview),不屬於這個分支,列入待辦。

驗證:三個反向檢查都做過(seed helper、FSM 只看 agent、空 owner)。完整 gate:fmt 乾淨,**1408 / 0 / 7**(`target/engine-sep/review/test-r4.log`;比第三輪少的兩個是撤回的 R3-6 測試,多一個新測試);clippy 第一次報出一個 `Ok(…?)`,修正後 clippy 乾淨,`axiom` 的測試重跑通過。實際 GUI 路徑(`target/engine-sep/review/seed-gui`):新資料庫加 `--seed-pack content/fps` 執行 `play`,exit 0,`query` 顯示 rev 1、`proving-ground`;同一個資料庫加不存在的 seed,exit 0,截圖同樣是 rev 001 的 FPS 世界;新資料庫加不存在的 seed 被拒絕(exit 1,os error 2);`--db :memory: --seed-pack content/fps` 的截圖是 FPS 世界。截圖都看過。

第五輪審查範圍是 `6f5d08c`(第四輪修正),報了 1 個 P0、4 個 P1、1 個 P2(`target/engine-sep/review/codex-5.md`),並確認 R3-6 撤回完整、啟動流程(author、migration revision、`--pack` 取代、editor-lab fallback、`load_slot`)沒有改變。由 `6f5d08c` 造成的三項都已修正:

- **P0**:讀檔時把空 owner 的 `health` envelope 改寫成 `axiom.stats`,會讓宿主自己以 `health` 為 key 註冊的 extension 讀不回自己的存檔。改成不在讀取時改寫;還原時只有在安裝的 `health` 屬於 `axiom.stats` 時才接受空 owner,其他一律照 owner 完全比對。中性 player 的略過規則仍然只接受 owner 正好是 `axiom.stats` 的 envelope。
- **兩個 P1(FSM 打包)**:只看 agent 用到的機器,會漏掉原生系統 spawn 的 agent;只讀原始轉移,又會把「萬用轉移進入唯一狀態」(編譯後沒有邊)誤算成用到生命值。改成先驗證定義(無效時回報錯誤,不會 panic),再以編譯後的結果計算每一台定義的機器。代價是:定義了卻沒用的「讀生命值」機器仍會讓遊戲需要 stats,中性 player 會在預檢時明確拒絕(已寫進 CHANGELOG)。這比預檢通過、啟動後才失敗安全。

其餘三項(`:memory:` 時 editor writer 與 bridge 各自開另一個空資料庫、bridge 啟動時的第二次 writer lock 時間窗、seed 不存在時留下沒有 revision 的資料庫檔案)在 `main` 或更早就存在,列入待辦。

驗證:三個反向檢查都做過(空 owner 只限 stats、以編譯結果計算、先驗證定義)。完整 gate:fmt、clippy 乾淨,**1408 / 0 / 7**(`target/engine-sep/review/test-r5.log`)。

第六輪審查(`ef7fea9`,`target/engine-sep/review/codex-6.md`):第五輪三項確認修好,沒有新的 P0 或 P1。審查到此收斂。

第七輪審查改為整個分支(`main...HEAD`,`target/engine-sep/review/codex-7.md`):5 個 P0、7 個 P1、1 個 P2,都是這個分支新增的 API(despawn、slot 重用、extension、單玩法 player)開出來的路徑。除了 P1-9 列入待辦,其餘都已修正:

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P0-1 | `snapshot` 在既有資料庫上一律以中性空世界取代目前世界(多一個 revision) | 只有 `--pack` 時才取代;沒有 `--pack` 時與 `play` 相同,走 `run_lazy` + `--seed-pack` | 實際執行(見下) |
| P0-2 | 系統在 `world_ready` spawn 再 despawn,同一世界 hot reload 時 `transfer_state` 用空 ID 查索引而 panic | 轉移時略過已釋放的 slot | `world.rs::a_reload_adopts_a_replacement_with_a_freed_slot` |
| P0-3 | 只註冊 `core.health` schema(沒有 stats)就能讓 FSM 的 `health_below`/`attack` 載入,之後永遠不觸發 | FSM 工廠要求 `health` extension 存在 | `health_plugin.rs::an_authoring_schema_does_not_stand_in_for_the_health_owner` |
| P0-4 | 命中排入後目標被 despawn 並重用 ID,combat 仍以快取的 body 結算 | resolve 前 `Combat::retain_current` 丟掉 generation 已變的 body | `combat.rs::bodies_whose_entity_changed_since_the_snapshot_take_no_hits`、`lifecycle.rs::combat_never_commits_a_hit_against_a_replaced_target` |
| P0-5 | 外掛註冊 `plugins` topic 時 `try_add` panic | 回傳錯誤(registry 保留這個 topic) | `packaging.rs::game_file_lists_only_the_plugins_the_content_uses` |
| P1-6 | 只透過 action 被呼叫的外掛沒寫進 `game.json` | 打包時掃 resources 裡被呼叫的 `{capability, action}` | 同上 |
| P1-7 | 已 despawn 的 RTS 生產單位留在模擬裡,reload 後重新出現;ID 重用時還會覆蓋新實體 | RTS 追蹤自己 spawn 的 handle,結構變更時把失效的單位標為死亡並不再同步或重生 | `rts_runtime.rs::a_despawned_produced_unit_stays_gone_across_a_reload` |
| P1-8 | `interact.use` 可以替已 despawn 的 interactor 動作 | 有待處理的 slot 變更時先重新掃描,再檢查 halted | `lifecycle.rs::interact_use_never_acts_for_a_despawned_interactor` |
| P1-10 | 同一批次中,引用稍後 spawn 實體的欄位存成 None | 批次放置完後再解析一次型別化的實體引用 | `lifecycle.rs::a_batch_resolves_references_to_entities_it_spawns_later` |
| P1-11 | 在 `with_extension` 裡 spawn/despawn 會跳過該 extension 的 slot hook | 這時的結構變更一律拒絕 | `lifecycle.rs::structural_changes_are_refused_inside_with_extension` |
| P1-12 | RTS 專用 player 不能排程共用 combat(`combat.resolve` 要求 `action.simulate`) | 移除 `after`;傷害本來就在所有系統的 step 之後的 `resolve_tick` 結算 | `rts_runtime.rs::shared_combat_schedules_without_the_action_plugin` |
| P2-13 | `world` schema 範例含 `core.health`,中性 registry 不認得 | 從範例移除 | — |

P1-9(spawn 後再 despawn 留下的空 slot 讓世界不能存檔)屬於 SAVE-02「存執行期實體」的範圍,只改了錯誤訊息,列入待辦。

驗證:十個反向檢查(每個修正各一,拿掉修正後對應測試失敗)全部 KILLED;`r7retain` 第一次 SURVIVED(只有純 crate 的測試),補了跑在 runtime 上的 `combat_never_commits_a_hit_against_a_replaced_target` 後 KILLED。P0-1 實際執行(`target/engine-sep/review/r7-snap`):新資料庫 `--seed-pack content/fps snapshot` → rev 1 `proving-ground`;同一資料庫再跑兩次(有/沒有 `--seed-pack`)仍是 rev 1,截圖是 REV 001 的 FPS 世界;`--pack content/fps` 內容相同也仍是 rev 1。完整 gate:fmt、clippy 乾淨,**1417 / 0 / 7**(`target/engine-sep/review/test-r7.log`);依賴邊界三組閉包 exit 0;外部外掛 fixture 10/10。

第八輪審查(`68f6dc5`,`target/engine-sep/review/codex-8.md`):1 個 P0、7 個 P1、1 個 P2,大多是第七輪修正不完整。全部處理:

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P0 | `with_extension` 的回呼把狀態還原成借出前的快照(借出數為 0),離開時減一會溢位 panic | 離開時把借出數設回進入前的值,不做減法 | `lifecycle.rs::restoring_a_snapshot_inside_with_extension_keeps_structure_usable` |
| P1 | RTS:同一個 tick 另一個單位完成訓練時,結構計數被直接更新,漏掉了較早系統做的 despawn | step 開始與生產完成時都先檢查舊 handle,不再直接取用計數 | `rts_runtime.rs::a_despawn_in_the_tick_another_unit_finishes_training_is_noticed` |
| P1 | RTS:被 despawn 的單位留在選取中,整組移動因「unit is dead」失敗 | 新增 `Simulation::remove`:生命值歸零、清路徑、移出選取、建築清空佇列(記帳與被摧毀相同) | `rts_runtime.rs::a_despawned_unit_leaves_the_selection` |
| P1 | RTS:已消失的單位仍送出 combat body,會蓋掉重用其 ID 的別人的 body | 送 body 前排除已消失的單位 | 沒有測試(見反向檢查) |
| P1 | 打包漏掉 UI template 展開後才有名稱的 action | UI 的呼叫改用 `authored_calls`(展開後) | `packaging.rs::game_file_lists_only_the_plugins_the_content_uses` |
| P1 | 打包把剛好有 `capability`/`action` 欄位的一般資料當成呼叫 | 只認 `"kind": "call"` 的物件 | 同上 |
| P1 | 打包測試的 binding 少了 `"kind": "call"`,runtime 不會接受 | 補上,並以 `EventBindings` 解析、驗證 | 同上 |
| P1 | 同批次引用:schema 預設值的引用仍依順序;`spawned` hook 看到的是修補前的值 | 批次裡所有 spawn 的 ID 在填任何一列之前就建立索引,`spawned` hook 在整批放好之後才執行;第七輪的第二次修補與 `ComponentTable::resolve_references` 移除 | `lifecycle.rs::a_default_reference_to_a_later_spawn_in_the_batch_resolves` |
| P1 | 任何以 `health` 為 key 的 extension 都能通過 FSM 的檢查 | 要求該 extension 的型別是 `HealthColumn` | `health_plugin.rs::an_unrelated_health_extension_does_not_stand_in_for_the_owner` |
| P2 | runtime 的 combat 測試在沒有任何 receipt 時也會通過 | 要求至少一筆 receipt;事件不發出由純 crate 的測試(擁有事件的 bus)涵蓋 | — |

反向檢查:8 個反向檢查中 6 個 KILLED。`r8prodforget`(生產完成時不檢查、直接取計數)SURVIVED,屬於等價變異:step 開始時已經檢查過,step 中途沒有其他系統會改結構,所以生產處的檢查只是同步計數。`r8bodies`(仍送出已消失單位的 body)SURVIVED:沒有測試,因為需要 RTS 與另一個控制器共用 combat 的世界,而 RTS 示範世界在 combat 驗證下單位彼此重疊(第七輪 P1-12 測試遇到同樣的問題);以讀碼確認,列為未驗證。

完整 gate:fmt、clippy 乾淨,**1422 / 0 / 7**(`target/engine-sep/review/test-r8.log`);依賴邊界 exit 0;外部外掛 fixture 10/10。

第九輪審查(`c797c44`,`target/engine-sep/review/codex-9.md`):2 個 P0、5 個 P1、2 個 P2。P0/P1 全部處理,兩個 P2(測試涵蓋)列入待辦:

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P0 | 批次的 spawn hook 裡再 spawn,新 slot 在批次後面 slot 的生命值列寫入之前,`HealthColumn::put` 默默忽略 | `put` 超出結尾時以空 slot 補齊再寫入 | `lifecycle.rs::spawn_hooks_see_the_whole_batch_and_may_spawn` |
| P0 | 回呼還原快照後又 spawn,離開時借出的(舊的)column 蓋掉還原後的 column,新實體沒有生命值 | 回呼換掉整個狀態(狀態裡已有同一個 extension)時保留狀態自己的版本,丟棄借出的版本 | `lifecycle.rs::a_spawn_after_a_rollback_inside_with_extension_keeps_its_health` |
| P1 | `Simulation::remove` 清掉工人攜帶的礦物卻沒記成損失,資源守恆失敗,reload 也會失敗 | 攜帶量計入 `stats.lost`(與陣亡相同) | `rts_runtime.rs::a_despawned_loaded_worker_keeps_resources_conserved` |
| P1 | 第八輪的 RTS 同 tick 測試早一個 tick 換掉單位 | 改用 probe 記錄的 tick(`step` 先遞增 tick 再執行系統) | 同一個測試;`r8stepforget` 重跑仍 KILLED |
| P1 | RTS 規劃移動與生產位置用的 combat scene 複本仍含已 despawn 的 body | 複本只保留 generation 仍相符的 body(`combat::current_scene`) | 沒有測試(同 `r8bodies`) |
| P1 | `behavior.program.variables` 剛好是 `{kind: call, …}` 時仍被當成呼叫 | behavior、narrative、UI 只用型別化的 `authored_calls` 讀取 | `packaging.rs::game_file_lists_only_the_plugins_the_content_uses` |
| P1 | 第八輪的同批次測試在 hook 時機改回之後仍會通過 | 新測試以 probe extension 記錄每次 hook 呼叫時批次的後一個實體是否已就位 | `lifecycle.rs::spawn_hooks_see_the_whole_batch_and_may_spawn` |

反向檢查:5 個中 4 個 KILLED;`r9scene` SURVIVED(沒有 RTS 與另一個控制器共用 combat 的測試世界,讀碼確認)。

完整 gate:fmt、clippy 乾淨,**1425 / 0 / 7**(`target/engine-sep/review/test-r9.log`);依賴邊界 exit 0;外部外掛 fixture 10/10。

第十輪審查(`e91cee2`,`target/engine-sep/review/codex-10.md`):1 個 P0、2 個 P1、1 個 P2(列入待辦)。第九輪七項確認修好。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P0 | 延後執行的 spawn hook 仍以 slot 執行在已被前面 hook despawn 的實體上,把重用該 slot 的替代實體生命值重設 | 執行每個 hook 前確認該批次的 handle 仍可解析,否則跳過 | `lifecycle.rs::deferred_spawn_hooks_skip_entities_an_earlier_hook_replaced` |
| P1 | 打包:rule 把 call 命令當參數傳給轉發 action 時,被轉發的 action 沒算進去(第九輪改用型別化讀取造成) | 每個型別化呼叫的參數也掃描 `kind: call` 物件 | `packaging.rs::game_file_lists_only_the_plugins_the_content_uses` |
| P1 | 回呼把狀態換成沒有該 extension 的狀態時,借出的 extension 被放回 | 每次借出有一個行程內唯一的 token;離開時狀態上的 token 不同(狀態被換掉)就不放回,借出數與 token 保持被換入狀態的值 | `lifecycle.rs::a_rollback_to_a_state_without_the_extension_does_not_resurrect_it` |

反向檢查:3 個全部 KILLED。待辦:RTS 規劃用 combat scene 的過濾仍沒有回歸測試(與 `r8bodies`、`r9scene` 相同原因)。

完整 gate:fmt、clippy 乾淨,**1427 / 0 / 7**(`target/engine-sep/review/test-r10.log`);依賴邊界 exit 0;外部外掛 fixture 10/10。

第十一輪審查(`74b94fe`,`target/engine-sep/review/codex-11.md`):2 個 P0、2 個 P1、1 個 P2。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P0 | 第一次借出期間拍的快照帶著那次的 token 與借出數;第二次借出時還原它,health extension 消失、借出數停在 1(第十輪的 token 設計造成) | 改設計:借出時在 extension 原位放一個 `Lent` 標記,「借出中」成為狀態的一部分;歸還只放回標記所在處。移除 `lent_extensions`、`loan` 欄位。帶標記的狀態不能 spawn、despawn、checkpoint(明確錯誤) | `lifecycle.rs::a_snapshot_from_an_earlier_loan_restored_in_a_later_one_keeps_the_extension`、`a_state_with_a_lent_extension_refuses_structure_and_checkpoints` |
| P0 | spawn hook 裡回滾會倒轉 generation 計數,之後的延後 hook 以「仍可解析」的 handle 重設替代實體的生命值(既有問題) | 每個批次有行程內唯一的 token 存在狀態上;某個 hook 換掉狀態(token 不同)後,其餘 hook 全部停止 | `lifecycle.rs::a_rollback_in_a_spawn_hook_stops_the_rest_of_the_batch` |
| P1 | 呼叫參數裡形狀像命令的額外資料(例如 UI 的預覽欄位)也讓打包要求對應外掛,neutral player 會拒絕 | **接受,不改**:與第五輪 FSM 的情況相同,寧可在啟動前拒絕,也不要啟動後才出現 `unknown_action`;已列入待辦的「已接受」 | — |
| P1 | 用 `$resource` 組出的轉發命令沒有算進去(既有問題) | `called_actions` 遇到 `$resource` 先用 `resolve_call_args` 合併再判斷 | `packaging.rs::game_file_lists_only_the_plugins_the_content_uses` |
| P2 | 延後 hook 檢查用的 `resolve` 是線性搜尋,可能變成平方時間 | 改為直接比較 `ids[slot]` 與 handle | 既有 `deferred_spawn_hooks_skip_entities_an_earlier_hook_replaced` |

反向檢查:6 個全部 KILLED(歸還條件、批次 token、slot 比較、`$resource`、spawn 與 checkpoint 的借出拒絕)。

完整 gate:fmt、clippy 乾淨,**1430 / 0 / 7**(`target/engine-sep/review/test-r11.log`);依賴邊界三組 exit 0;外部外掛 fixture 10/10。

第十二輪審查(`372a03d`,`target/engine-sep/review/codex-12.md`):3 個 P0、1 個 P1、1 個 P2。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P0 | 第一次借出時拍的快照在第二次借出時還原,標記相符就放回,舊 entity 拿到重用 slot 的替代實體的生命值(第十一輪造成) | 標記帶借出 token,只有同一次借出放回;其他情況狀態保持「借出中」,step 回報 `extension_lent` fault,spawn、despawn、checkpoint 拒絕 | `lifecycle.rs::a_snapshot_from_an_earlier_loan_never_takes_a_later_loans_value`、`a_snapshot_from_the_same_loan_gets_the_value_back` |
| P0 | spawn hook 回滾後,批次仍回傳原本的 handle,因 generation 倒轉而指向替代實體(既有問題) | hook 換掉狀態時 `apply_structure` 回傳錯誤,不回傳 handle | `lifecycle.rs::a_rollback_in_a_spawn_hook_stops_the_rest_of_the_batch` |
| P0 | despawn hook 回滾後,同批次繼續 retire 下一個 slot,在還原後的狀態越界 panic(既有問題) | 批次 token 在 retire 前設定,每次 retire 後檢查,狀態被換掉就回傳錯誤 | `lifecycle.rs::a_rollback_in_a_despawn_hook_ends_the_batch_without_a_panic` |
| P1 | 用 `$resource` 傳整個 resource 給轉發 action 時,resource 內的命令沒算(既有問題) | 也掃描被參照 resource 的內容 | `packaging.rs::game_file_lists_only_the_plugins_the_content_uses` |
| P2 | 每個 `$resource` 參照都深複製整個 resource(第十一輪造成) | 不再合併複製:欄位先查物件本身再查 resource,每個 resource 只掃一次 | 同上(反向檢查) |

反向檢查:5 個全部 KILLED。

完整 gate:fmt、clippy 乾淨,**1432 / 0 / 7**(`target/engine-sep/review/test-r12.log`);依賴邊界三組 exit 0;外部外掛 fixture 10/10。

第十三輪審查(`9c93193`,`target/engine-sep/review/codex-13.md`):5 個 P0、2 個 P1。前三輪在「callback 換掉整個狀態」這一類情況逐案修補沒有收斂,這輪改成通用機制:每個 `RuntimeState` 有 identity,clone 時換新,換掉狀態一定偵測得到,偵測到就明確錯誤或 fault。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P0 | despawn hook 回滾後,retire 仍把 slot 放進還原後狀態的 free list,下一次 spawn 越界 panic(既有問題) | retire 每個 hook 後比對 identity,不同就不放 free list 並回傳錯誤 | `lifecycle.rs::a_rollback_in_a_despawn_hook_ends_the_batch_without_a_panic`(兩種順序、連續三次 spawn、`assert_valid`) |
| P0 | 借出不符的狀態熱更新時,health 的 transfer 被略過,生命值重設(第十二輪造成) | 有借出中 extension 的狀態拒絕 `reconcile` | `lifecycle.rs::a_snapshot_from_an_earlier_loan_never_takes_a_later_loans_value` |
| P0 | tick 中途(`begin_tick`)造成借出不符,之後的 system 在 fault 檢查前執行,unwrap 時 panic(第十二輪造成) | `with_extension` 留下標記時立即設 fault;`begin_tick`、`step`、`resolve_tick`、`commit_tick` 每個 system 前檢查 `incomplete()` | `lifecycle.rs::a_loan_mismatch_during_a_tick_stops_the_tick` |
| P0 | 同一批次內拍的快照帶著相同 batch token 與 handle,還原後檢查通過,前一個 entity 沒有生命值(既有問題) | identity 取代 batch token:快照的 identity 一定不同 | `lifecycle.rs::a_snapshot_from_the_same_batch_is_noticed` |
| P0 | despawn hook 裡 despawn 另一個批次成員並 spawn 到它的 slot,外層批次刪掉替代實體(既有問題) | despawn hook 執行期間,spawn/despawn 一律拒絕 | `lifecycle.rs::a_despawn_hook_cannot_restructure_the_running_batch` |
| P1 | 深度上限處的 `$resource` 參照把 resource 標記成已掃,之後的直接參照不再掃描(第十二輪造成) | 只有真的會掃子節點時才標記 | `packaging.rs::game_file_lists_only_the_plugins_the_content_uses` |
| P1 | 參照物件覆寫的 resource 欄位仍被掃描,多要求外掛(第十二輪造成) | 不掃被覆寫的欄位;已掃標記包含覆寫的欄位名 | 同上 |

反向檢查:8 個全部 KILLED。其中 `r13incomplete`、`r13fault`、`r13depth` 第一次是 SURVIVED:前兩個是 runner 的判讀錯誤(平行測試的 panic 訊息插進 `... FAILED` 那一行,regex 沒抓到;改成也看 `test result: FAILED`,這個錯誤只會把 KILLED 誤判成 SURVIVED),第三個是測試把參照放在深度 40(超過上限根本不會讀),改成剛好在深度 32 後 KILLED。tick 測試加了對照步驟(不換狀態時 system 有執行)。

完整 gate:fmt、clippy 乾淨,**1435 / 0 / 7**(`target/engine-sep/review/test-r13.log`);依賴邊界三組 exit 0;外部外掛 fixture 10/10。

第十四輪審查(`bad9908`,`target/engine-sep/review/codex-14.md`):5 個 P0、2 個 P1。五個 P0 都是 callback 把狀態換成自己拍的快照(`state.clone()`)。identity 偵測之後,每一輪還是在別的時機點找到新的情況,所以這輪從來源關掉:`RuntimeState` 不再公開 `Clone`。持有 `&mut RuntimeState` 的程式碼拿不到快照,只能換上另一個 runtime 的完整狀態;這種情況由每個 callback 之後的 identity 檢查擋下。出貨程式碼裡唯一換掉狀態的地方是 RTS 外掛的批次 spawn,已改成 `apply_structure` 批次。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P0 | 最後一個 despawn hook 還原 `state.clone()`,retire 提早返回,slot 漏掉(第十三輪造成) | 外部無法再 clone 狀態;另一個 runtime 的狀態是完整的 | (情境已不可能;`a_rollback_in_a_despawn_hook_ends_the_batch_without_a_panic` 涵蓋換成外部狀態的情況) |
| P0 | 同批次快照讓兩個 minion 沒有生命值(既有,第十三輪加重) | 同上:批次中拍不到快照 | 刪除 `a_snapshot_from_the_same_batch_is_noticed`(情境不可能) |
| P0 | 背景熱更新(`adopt`)不檢查借出標記,生命值重設(既有) | 檢查移進 `adopt` 本身,所有熱更新路徑都經過 | `lifecycle.rs::a_state_with_a_lent_extension_is_refused_everywhere` |
| P0 | 在另一個 extension 的借出期間還原,不會 fault(既有) | `with_extension` 在 identity 改變、且狀態帶任何借出標記時就 fault | `lifecycle.rs::a_loan_that_puts_in_place_a_state_with_another_loan_faults` |
| P0 | `commit_tick`、`finish_step`、extension `begin_tick`、事件消費者之間不檢查(既有) | tick 開始記 identity,每個 callback 後都檢查(`halted`);命令處理器(`single`)與事件消費者也檢查 | `a_loan_mismatch_during_a_tick_stops_the_tick`(換上完整狀態與借出狀態兩種)、`a_command_handler_that_replaces_the_state_faults`。事件消費者的檢查**沒有測試**(需要事件 contract 的 fixture),只靠讀碼確認 |
| P1 | 部分走訪把 resource 標成已掃,之後的直接參照被略過(既有) | 參照只排入佇列,每個 resource 從自己的根掃描 | `packaging.rs::game_file_lists_only_the_plugins_the_content_uses` |
| P1 | 測試沒涵蓋覆寫組合,fixture 不是有效內容(第十三輪造成) | 改用未使用的 UI 模板做 fixture,會經過型別化解析;兩種順序都測 | 同上 |

反向檢查:8 個全部 KILLED。`r14halt` 第一次 SURVIVED:換上的是帶借出標記的狀態,`incomplete()` 本身就成立。補了換上完整狀態的情況後 KILLED。`r14rts` 第一次 SURVIVED:沒有任何測試在同一 tick 產出兩個單位。新增 `rts_runtime.rs::units_finished_in_the_same_tick_appear_together`(玩家陣營兩座基地)後 KILLED。

完整 gate:fmt、clippy 乾淨,**1435 / 0 / 7**(`target/engine-sep/review/test-r14.log`;刪除 3 個情境已不可能的測試,新增 3 個);依賴邊界三組 exit 0;外部外掛 fixture 10/10。

第十五輪審查(`713ee4c`,`target/engine-sep/review/codex-15.md`):4 個 P0、5 個 P1。四個 P0 都是同一類:callback 用 `mem::swap` 把手上的狀態和另一個 runtime 的完整狀態交換。另一個 runtime 是透過公開欄位 `WorldRuntime.state` 拿到的。第十一到十四輪每輪都在新的時機點補偵測,這輪由使用者決定從來源關掉(「改成私有,徹底關掉」)。

- **設計**:交換需要同時持有兩個 `&mut RuntimeState`。callback 只拿到自己那一個;hook 是函式指標,system 是 `'static`,都無法捕捉另一個。欄位改成 `pub(crate)` 後,外部只剩 `state()`(唯讀)與 `edit_state(arg, fn)`:`fn` 是函式指標,`arg` 必須是 `'static`,所以拿不到另一個狀態。`RuntimeState` 沒有公開建構子、`Clone` 或 `Default`,所以外部也拿不到自有的狀態可以 `mem::replace`。這三點由 `RuntimeState` 文件上的三個 `compile_fail` doctest 確認,另有一個正常編譯的對照範例。
- **移除偵測層**:identity、`state_replaced`、`incomplete`、`halted`、命令的 `single` 包裝、事件消費者的替換檢查、`adopt`/step/checkpoint 的借出檢查。這些只防範已無法寫出的程式碼。第十五輪曾對其中幾個時機點做反向檢查:事件派送前、命令派送前、淡入/朝向前與最後一個 `begin_tick` 的檢查 SURVIVED(前三者無法從測試觸發,最後一個是多餘的),也就是說這些檢查本來就沒有測試保護。保留的有實際觸發途徑:借出期間拒絕結構變更、despawn hook 拒絕結構變更、spawn hook 的過期 handle 檢查。
- **刪除的測試**(情境已無法寫出):相對 `713ee4c` 共 9 個:`with_extension` 裡還原快照的三個、借出狀態換入的兩個(`a_state_with_a_lent_extension_is_refused_everywhere`、`a_loan_that_puts_in_place_a_state_with_another_loan_faults`,含 helper `swap_in_a_lent_state`)、spawn/despawn hook 裡還原的兩個、tick 中換狀態的 `a_loan_mismatch_during_a_tick_stops_the_tick`(`Replacer`/`Needs`)、命令處理器的 `a_command_handler_that_replaces_the_state_faults`(`Swapper`)。這輪先前新增、尚未提交的 `no_callback_runs_after_a_replacement_in_any_tick_phase` 與 crate 內的 `adopt_refuses_a_state_with_a_lent_extension` 也一併拿掉。
- **呼叫端**:測試、範例、CLI 外掛測試與外部外掛 fixture 改用 `state()`、包裝方法與 `edit_state`。原本直接改欄位的測試(`tick`、`transforms`、`columns`、`revision`、`compiled.enabled`)改在 `edit_state` 裡改。直接呼叫 `InteractSystem::step` 的測試改用一個小 helper。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P0 ×4 | callback 用 `mem::swap` 換上另一個 runtime 的狀態:半套用批次流出、fault 後渲染 panic、命令繼續派送、`ready` hook 換掉 adopt 的版本(既有) | 欄位私有,修改只經 `edit_state`(函式指標)與包裝方法 | `world.rs` `RuntimeState` 的 3 個 `compile_fail` doctest |
| P1 | 同批次 spawn hook despawn 另一個新單位,RTS 仍保留它(`713ee4c` 造成) | 記下 handle 後先 `forget_despawned`,只對還在的單位發布 `rts.produced` | `rts_runtime.rs::a_unit_despawned_by_a_hook_in_its_own_batch_is_dead`。展示世界沒有事件 contract,所以事件的過濾只靠讀碼確認 |
| P1 | 深度 33 的 `$resource` 參照漏掃(既有) | 明確堆疊,不設深度上限 | `packaging.rs` wraps `[28, 32, 33, 200]` |
| P1 | 打包 fixture 繞過套件驗證(既有測試缺口) | fixture 改成有效內容並經過 `compile`;新增註冊 `core.forward` 的 `Forwarder` 外掛 | 同上 |
| P1 | reload 與 tick 測試沒涵蓋修正提到的入口(`713ee4c` 測試缺口) | 對應的檢查已隨偵測層移除,情境改由編譯期擋下 | (同 P0) |
| P1 | RTS 測試沒驗證批次的全有或全無(`713ee4c` 測試缺口) | — | `rts_runtime.rs::units_of_one_tick_are_placed_all_or_nothing`(第二個產出位置被佔用,整批拒絕) |

反向檢查:4 個全部 KILLED:欄位改回 `pub`(第一個 `compile_fail` doctest 失敗)、走訪加上 64 步上限(`game_file_lists_only_the_plugins_the_content_uses`)、RTS 不忘記被 despawn 的 handle(`a_unit_despawned_by_a_hook_in_its_own_batch_is_dead`)、RTS 只 spawn 批次第一個(三個 RTS 測試)。測試數 1432 比第十四輪少 3:刪除 9 個情境已無法寫出的 `#[test]`,新增 2 個 RTS 測試與 4 個 doctest(打包測試是改寫既有的)。

完整 gate:fmt、clippy 乾淨,**1432 / 0 / 7**(`target/engine-sep/review/test-r15.log`);依賴邊界三組 exit 0;外部外掛 fixture 10/10。

第十六輪審查(`67e9df2`,`target/engine-sep/review/codex-16.md`):1 個 P0、2 個 P1。審查確認私有化有效:找不到任何安全的公開途徑能拿到第二個 `&mut RuntimeState`、自有的狀態或交換狀態;機械改寫的測試保留原本的操作與斷言。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P0 | `with_extension` 回呼 panic、呼叫端以 `catch_unwind` 接住時,extension 隨 unwind 被丟掉。存檔略過生命值,熱更新重設生命值;事件消費者這樣做時,暫存狀態也會被採用(借出既有,接受不完整狀態是 `67e9df2` 造成) | 借出改成 guard,drop 時歸還(含 unwind) | `lifecycle.rs::a_panic_caught_inside_with_extension_keeps_the_extension`(`WorldRuntime::with_extension` 與 callback 內的 `RuntimeState::with_extension` 兩種) |
| P1 | 打包 fixture 的 forwarder 只有描述子;深度 200 的世界套件載入器讀不進來(`67e9df2` 造成) | 註明打包是靜態分析(假設任何被呼叫者都可能轉送參數,不需要 runtime handler);深度改為 100,並從序列化文字讀回 `World` 後再檢查 | `packaging.rs::game_file_lists_only_the_plugins_the_content_uses` |
| P1 | RTS 測試看不到多發的 `rts.produced`(展示世界沒有事件 contract,`67e9df2` 的測試缺口) | 測試世界加上 m4 squad 套件匯出的 `rts.produced` contract | `rts_runtime.rs::a_unit_despawned_by_a_hook_in_its_own_batch_is_not_announced`(有 hook 只公告 `produced/0/1`,沒有 hook 兩個都公告) |

反向檢查:3 個全部 KILLED(借出改回呼叫後才歸還、拿掉 `gone` 過濾、走訪加上 64 步上限)。

完整 gate:fmt、clippy 乾淨,**1434 / 0 / 7**(`target/engine-sep/review/test-r16.log`);依賴邊界三組 exit 0;外部外掛 fixture 10/10。

第十七輪審查(`219ac3e`,`target/engine-sep/review/codex-17.md`):1 個 P0(既有),沒有 P1。審查確認第十六輪的三個修正都成立。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P0 | 結構批次的 hook 在借出中 panic、呼叫端接住 unwind:A 的 ID 與 handle 已移除、slot 沒進 free list、B 沒 spawn,`despawn_hooks` 卡住;事件消費者接住時,暫存副本被採用(既有) | 批次以 guard 包住,unwind 時把狀態標記為 poisoned。poisoned 的狀態拒絕結構變更、tick、存檔與同一世界的熱更新(`restore_checkpoint` 或切換內容換掉它)。事件投遞遇到 poisoned 的暫存副本時丟棄並設 fault | `lifecycle.rs::a_batch_that_unwinds_poisons_the_state`、`plugin_services.rs::a_poisoned_state_refuses_to_checkpoint`、`event_rollback.rs::a_consumer_that_caught_a_batch_panic_does_not_commit_the_batch` |

說明:引擎不還原只套用一半的批次。和 `Mutex` 的 poison 一樣,它只保證不會在不一致的狀態上繼續執行或存檔。

反向檢查:6 個全部 KILLED(guard 不標記、結構變更、tick、存檔、熱更新、事件投遞各拿掉一個檢查)。事件投遞那一個第一次 SURVIVED,補了 `event_rollback.rs` 的測試後 KILLED。

完整 gate:fmt、clippy 乾淨,**1437 / 0 / 7**(`target/engine-sep/review/test-r17.log`);依賴邊界三組 exit 0;外部外掛 fixture 10/10。

第十八輪審查(`89ed0c3`,`target/engine-sep/review/codex-18.md`):3 個 P0、3 個 P1,都是 poisoned 的狀態在某個已經開始的操作中仍被使用、提交或安裝。這輪不逐點修補,改成在引擎少數幾個關卡統一檢查:驗證、tick 的階段邊界、每個事件消費者、批次的出口、命令與 call 的入口。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P0 | tick 中途 poisoned 後,同一 tick 仍執行 `resolve_tick`/`commit_tick`,命中照樣結算 | 每個 system 的 step 之前、resolve、commit、finish 之前,以及投遞與派送前後都檢查,poisoned 即結束這個 tick | `event_rollback.rs::a_tick_stops_where_the_state_is_poisoned`(後面的 step 與 commit 都沒執行) |
| P0 | 熱更新的 `transfer`、還原的 `load_state`、建置的 `world_ready` 接住 panic 後,poisoned 的替代狀態仍被安裝 | `RuntimeState::validate` 拒絕 poisoned;建置在 `extensions_ready` 後再檢查一次 | `event_rollback.rs::a_poisoned_replacement_is_never_installed`(建置與熱更新;還原走同一個 `assert_valid` → `validate`,靠讀碼確認) |
| P0 | 第一個事件消費者接住 panic 後,下一個消費者拿到 poisoned 的副本 | 每個消費者之前檢查 | `event_rollback.rs::the_next_consumer_never_sees_a_poisoned_copy` |
| P1 | 巢狀批次 unwind 後,外層批次仍回傳成功 | 批次出口檢查 poisoned,回傳錯誤 | `lifecycle.rs::an_outer_batch_over_a_poisoned_nested_one_fails` |
| P1 | poisoned 後命令仍會改狀態 | `command` 入口、出口與 `single` 都檢查;`dispatch_calls`/`dispatch_bindings` 不執行 | `lifecycle.rs::a_batch_that_unwinds_poisons_the_state`(`core.set_enabled` 被拒絕,hero 仍啟用) |
| P1 | scenario 在 poisoned 後回報跑完全部 tick(`89ed0c3` 造成) | `assert_valid` 經 `validate` 拒絕 poisoned | 同上與 `a_tick_stops_where_the_state_is_poisoned`(`assert_valid` 失敗) |

反向檢查:5 個 KILLED(`validate`、建置、批次出口、tick 內每個 system、事件消費者)。`r18tick` 第一次 SURVIVED:測試看不到後面 system 的 step,補了 step 計數後 KILLED。`single` 入口的檢查 SURVIVED:一般命令已在 `command` 入口擋下、call 在 `dispatch_calls` 擋下,它只在批次命令的後續項目有作用(需要一個會 poison 狀態的命令處理器),靠讀碼確認。

完整 gate:fmt、clippy 乾淨,**1441 / 0 / 7**(`target/engine-sep/review/test-r18.log`);依賴邊界三組 exit 0;外部外掛 fixture 10/10。

第十九輪審查(`4eb2f2f`,`target/engine-sep/review/codex-19.md`):4 個 P0、3 個 P1。其中 5 個(`begin_tick`、建置/熱更新/還原、巢狀批次的其他 hook、pointer 派送、slider)都是同一類:外掛在 callback 裡用 `catch_unwind(AssertUnwindSafe(..))` 接住引擎呼叫的 panic 後繼續執行,同一操作的下一個 callback 看到只套用一半的狀態。第十八輪起每輪都在新的 callback 迴圈找到這種情況,和第十一到十四輪一樣不收斂。**使用者決定把它列為不支援**:`AssertUnwindSafe` 本來就是呼叫端自行擔保。引擎保留 poison 關卡(不存檔、不安裝、不再執行 tick、不接受命令),並把約定寫進 `RuntimeState` 文件、AGENTS.md 與 CHANGELOG。這 5 項記入 backlog,不修。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P0 ×4、P1 ×1 | 接住引擎 panic 後繼續,同一操作的下一個 callback 看到半套用狀態(既有) | 列為不支援(SDK 約定),記入 backlog | — |
| P1 | 命令出口的檢查把部分批次錯誤換成一般錯誤,重試回條遺失(`4eb2f2f` 造成) | 只有成功結果改成錯誤,原本的錯誤保持不變 | `event_rollback.rs::a_batch_that_poisons_keeps_its_partial_receipt` |
| P1 | tick 測試沒觀察 `resolve_tick` 與事件消費者(`4eb2f2f` 測試缺口) | 新增 `resolve_tick` 計數與 `ping.b` 呼叫計數;再加上「最後一個 system 的 step 才 poison」的情況 | `event_rollback.rs::a_tick_stops_where_the_state_is_poisoned` |

反向檢查:2 個全部 KILLED(命令出口改回一律換成錯誤、拿掉 resolve 前的檢查)。後者第一次 SURVIVED:poison 的 system 排在最前面,step 迴圈就先返回了;補了最後一個 system 才 poison 的情況後 KILLED。

完整 gate:fmt、clippy 乾淨,**1442 / 0 / 7**(`target/engine-sep/review/test-r19.log`);依賴邊界三組 exit 0;外部外掛 fixture 10/10。

第二十輪審查(`6d8a885`,`target/engine-sep/review/codex-20.md`):**沒有 P0**,`6d8a885` 沒有新回歸。4 個 P1:兩個既有的入口缺口,兩個測試缺口。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P1 | 宿主在最上層接住 unwind 後,點擊畫面仍經 pointer 處理器發出遊戲命令(既有) | `screen_pointer` 拒絕 poisoned 的狀態 | `lifecycle.rs::a_batch_that_unwinds_poisons_the_state` |
| P1 | poisoned 後 `queue_call` 仍回報成功,但工作永遠不會執行(既有) | `queue_call` 拒絕 | 同上 |
| P1 | tick 測試看不到第一個消費者在暫存副本上執行(測試缺口) | 新增 `ping.a` 的呼叫計數 | `event_rollback.rs::a_tick_stops_where_the_state_is_poisoned` |
| P1 | 回條測試只檢查錯誤型別,沒經過 bridge(`6d8a885` 測試缺口) | 經 bridge 的 `Execute`:poisoned 後重試仍由回條回答、不再執行;一般命令被拒絕 | `app.rs::a_receipt_answers_the_retry_on_a_poisoned_runtime` |

反向檢查:`queue_call` 與 `screen_pointer` 的檢查都 KILLED。另外試過在 `pointer_allowed` 加檢查:測試世界本來就不擷取 pointer,這個檢查 SURVIVED 且多餘(`screen_pointer` 才是實際關卡),所以拿掉。

完整 gate:fmt、clippy 乾淨,**1443 / 0 / 7**(`target/engine-sep/review/test-r20.log`);依賴邊界三組 exit 0;外部外掛 fixture 10/10。

第二十一輪審查(`f238bba`,`target/engine-sep/review/codex-21.md`):**沒有 P0,沒有執行期回歸**,只有 2 個 P1 測試缺口,這輪只補測試,程式不變。

| # | 問題 | 修正 | 測試 |
|---|---|---|---|
| P1 | bridge 測試在回條存好之後才 poison,看不到「批次本身 poison 了 runtime」的情況(測試缺口) | 測試用 system 的 `test.poison` 命令讓批次第二項 poison 並失敗 | `app.rs::a_batch_that_poisons_during_execute_keeps_its_receipt`(回條有 `applied_count: 1`,重試由回條回答,不再花礦) |
| P1 | pointer 測試的世界沒有攝影機與 pointer 處理器,看不到遊戲派送(`f238bba` 測試缺口) | 用 Duet Lab 測:poisoned 後點身體部位 | `choreography.rs::a_poisoned_runtime_ignores_clicks_on_body_parts`(`who`/`part` 不變、pick 次數 0) |

反向檢查:2 個全部 KILLED(拿掉 `screen_pointer` 的檢查、bridge 在 poisoned 時不存回條)。

完整 gate:fmt、clippy 乾淨,**1445 / 0 / 7**(`target/engine-sep/review/test-r21.log`);依賴邊界三組 exit 0;外部外掛 fixture 10/10。

第二十二輪審查(`0add7af`,`target/engine-sep/review/codex-22.md`):**沒有 P0,沒有執行期回歸**。1 個 P1 測試缺口:pointer 測試沒涵蓋「健康時按下、poison 後放開」(已武裝的放開)。測試改為兩種情況都測:先 poison,之後的按下與放開都被拒絕;健康時按下、poison 後放開也被拒絕,`who`/`part` 不變、pick 次數 0(`choreography.rs::a_poisoned_runtime_ignores_clicks_on_body_parts`)。反向檢查:讓 `PrimaryUp` 繞過關卡,KILLED。

完整 gate:fmt、clippy 乾淨,**1445 / 0 / 7**(`target/engine-sep/review/test-r22.log`);依賴邊界三組 exit 0;外部外掛 fixture 10/10。

第二十三輪審查(`723e6a0`,`target/engine-sep/review/codex-23.md`):**沒有 P0、沒有 P1**,審查收斂。唯一的 P2 是第二十二輪紀錄的文字錯誤(把「先 poison 再按下」寫成「poison 前按下」),已更正。另一個 P2 是已記入 backlog 的 IBL 不穩定測試。第十五到二十三輪的程式變更:`WorldRuntime` 狀態私有化、借出在 unwind 時歸還、結構批次 unwind 時 poison 狀態並在引擎各關卡拒絕;「外掛接住引擎 panic 後繼續」依使用者決定列為不支援。第一次完整 gate 有一個 IBL 測試(`round6_strict_headless_disabled_recovered_and_prewarm_isolation`)失敗:它檢查一個行程全域計數器,平行執行的其他 IBL 測試可能動到它。單獨重跑 5 次都通過,第十四到十七輪也都通過,和這次修改無關(記入 backlog);重跑完整 gate 得到上面的結果。
