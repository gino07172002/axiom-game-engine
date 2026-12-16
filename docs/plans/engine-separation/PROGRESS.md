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
