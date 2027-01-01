<p align="center">
  <img src="../assets/branding/axiom-logo-white.png" alt="Axiom" width="360">
</p>

# Axiom 使用指南(詳細版)

Rust 原生、AI-first、不使用 Bevy 的遊戲引擎。M1.5 提供穩定 ID 的局部操作、精確差異、增量觀察、安全重試與成本 benchmark；M2 加入 RTS 框選、群組命令、平面導航、採集與生產。相同執行檔可載入 FPS、ADV、RTS、空世界與雙相機內容包，交易式 authoring 與固定步進 runtime 持續分離。

骨架動畫已接上同一執行檔。雙擊 `Play Animation.cmd` 可看骨架蒙皮、動畫混合、IK 與 retargeting。匯入支援 glTF／GLB、PMX 以及 Unity Humanoid 匯出的 `.axrig`。Rigify 透過 Blender 烘焙後的變形骨架匯入。操作、座標設定和驗證方式見[骨架動畫指南](skeletal-animation.zh-TW.md)。

雙擊 `Play Shader Lab.cmd` 可查看 Lit、Toon、自訂 WGSL 掃描線、遮罩與透明材質。方塊與匯入網格共用 `render.material`，WGSL 與材質參數可透過現有交易熱更新。詳見[Shader 系統指南](shaders.zh-TW.md)。

雙擊 `Play Effects Atlas.cmd` 開啟 36 展台的材質與 VFX 展示館，對照 Flax 官方 Materials／Particles Features Tour。包含 GPU compute 粒子、骨骼拖尾、場景熱扭曲、投影貼花與體積霧；每項實作與差異見[Effects Atlas 清單](effects-atlas.zh-TW.md)。

雙擊 `Edit Axiom.cmd` 可開啟原生場景編輯器。場景樹、3D 視口、Inspector 和 AI 協定面板共用同一個 World IR 與修訂紀錄。詳見[場景編輯器指南](scene-editor.zh-TW.md)。

雙擊 `Play Love No War.cmd` 可玩夜場雙人舞原型。邀舞後，用畫面上的節拍和 J／K／L 完成八拍。舞步、判定窗口及兩位舞者的動畫由內容包定義。詳見[雙人舞內容包](love-no-war.zh-TW.md)。

雙擊 `Play Action.cmd` 可玩 M3 第三人稱動作原型 Ember Court。WASD 移動、滑鼠或 Q／E 環繞、F 鎖定、左鍵三段連擊、Space 翻滾。技能的取消窗、體力、傷害、無敵和音效事件使用固定步進資料。詳見 [M3 Action 指南](m3-action.zh-TW.md)。

雙擊 `Play Alliance.cmd` 可玩 M4 聯合作戰關卡 Beacon Alliance。RTS 小隊採礦與生產、Action 英雄戰鬥及 ADV 任務位於同一個世界，G 切換操控。內容包使用精確相依版本、資產摘要與跨包事件／資源契約。詳見 [M4 組合指南](m4-composition.zh-TW.md)。

雙擊 `Play Alliance Combat.cmd` 使用獨立資料庫體驗共用碰撞與傷害：英雄和小隊可集火同一守衛，英雄可鎖定 RTS 敵人，Action 敵人也會攻擊附近士兵。詳見 [共用戰鬥指南](shared-combat.zh-TW.md)。

## 啟動

Windows 工作區可直接雙擊 `Play Axiom.cmd`，或：

```powershell
cd D:\rust_learn
.\target\debug\axiom.exe play
```

沒有 `--pack` 時,新資料庫從中性空世界開始。`--pack DIR` 會把既有資料庫的世界換成該內容包(新增一個 revision;既有的世界這一版讀不懂時也一樣,設定與存檔不動);`--seed-pack DIR` 只在資料庫是新的時候當作初始世界,既有資料庫完全不動(`Play Axiom.cmd`、`Edit Axiom.cmd` 用它在第一次執行時放進 FPS 範例)。兩者不能同時使用。

從原始碼建置先執行 `. .\scripts\env.ps1`，再執行 `cargo build --workspace`。全新 Windows checkout 使用 `scripts/setup.ps1` 安裝工作區內的 Rust／GNU 工具鏈。編譯快取、工具及 temp 都留在 D 槽；建置限制為 2 個並行工作，開發版不產生除錯符號。

```powershell
.\target\debug\axiom.exe editor
.\target\debug\axiom.exe --db data/rts-edit.sqlite --pack content/rts editor
```

### 玩家執行檔

`axiom package` 把內容包做成可交給別人的資料夾(計畫見 [打包發佈計畫](plan-packaging.zh-TW.md))。輸出裡的 `<作品名>.exe` 是內建玩家程式 `axiom-player.exe`(套件 `crates/axiom-player-official`,含全部官方外掛),所以打包前要先用相同 profile 建置它。不用任何玩法外掛的遊戲(敘事、行為、FSM、物理、UI 等)也可以改用中性玩家程式 `axiom-player-neutral.exe`(套件 `crates/axiom-player-neutral`,以 `--player` 指定),遇到 `game.json` 列出它沒有的外掛時,會在載入任何內容前拒絕並寫入 crash log:

```powershell
cargo build -p axiom -p axiom-player-official
.\target\debug\axiom.exe package --pack content\adv --out D:\dist\adv
```

資料夾內容:`<作品名>.exe`、`game.json`(format 1:`id`、`title`、`pack`、`exe`,有外掛時另有 `plugins`)、`.axiom-build`(打包器的建置標記,記錄 `game.json` 的 SHA-256 與這次寫出的所有檔案的雜湊摘要)、`content\`。玩家雙擊執行檔即可:沒有主控台視窗、沒有開發工具列與控制台(Tab 無效)、不開 loopback 連接埠,視窗標題是作品名,執行檔內嵌 Axiom 圖示。每次啟動都重新匯入 `content\`,資料庫、`saves\` 與 `crash.log` 位於 `%APPDATA%\Axiom\<id>\`,遊戲資料夾本身不會被寫入。Esc 暫停(畫面上方顯示 `PAUSED · ESC`),內容 UI(`ui.document`、存讀檔按鈕)照常顯示。

啟動失敗時沒有主控台可看:錯誤寫入 `%APPDATA%\Axiom\<id>\crash.log`(給了 `--db` 時寫在資料庫旁,此時不需要 `APPDATA`;資料庫本身叫 `crash.log` 時改名為 `player-crash.log`,而且日誌只覆寫先前的 crash log,遇到其他既有檔案就改寫同名加 `-<n>` 的新檔(例如 `crash-1.log`);備用檔名也絕不使用 `--db` 指定的檔名,即使該資料庫還沒建立;還不知道 id 時寫 `%TEMP%\axiom-player-crash.log`)並跳出訊息框,程序以非零碼結束。自動化測試用的參數:`--smoke-frames N --screenshot PATH --db PATH --port P`;設環境變數 `AXIOM_PLAYER_NO_DIALOG=1` 可略過訊息框。

### 帶原生外掛的遊戲

遊戲的 Rust 程式碼放在遊戲自己的 crate,不改引擎:用 `Plugin` 註冊能力、元件與系統,並建置兩個執行檔:

```rust
// src/bin/game.rs:完整 CLI(play、editor、scenario、package…)
fn main() { axiom::main_with(axiom_runtime::standard_registry().with(my_game::GamePlugin)); }
// src/bin/game-player.rs:出貨用玩家程式
#![windows_subsystem = "windows"]
fn main() { axiom_player::main_with(axiom_runtime::standard_registry().with(my_game::GamePlugin)); }
```

- `standard_registry()` 只有通用引擎(渲染、物理、動畫、UI、敘事…)。遊戲用到官方玩法(FPS、RTS、Action、Combat、Rhythm、Showcase)時,改從 `axiom_official::official_registry()` 開始,或在 `standard_registry()` 上只加自己需要的官方外掛(例如 `axiom_plugin_rhythm::RhythmPlugin`)。範例:`crates/axiom-player-rts`(standard + stats + combat + rts,閉包不含其他玩法)。
- 外掛 SDK 的規則(extension 與 tick hook、runtime 實體生命週期、帶版本的存檔狀態、HUD 介面 `axiom_runtime::plugin_hud::Hud`、生命值由 `axiom-plugin-stats` 擁有)見 [架構:引擎與玩法邊界](architecture.md);每個 tag 的破壞性變更與遷移方式見 `CHANGELOG.md`。只用公開 SDK 的外部外掛範例:`fixtures/external-plugin`。
- 外部 crate 以 cargo 依賴引用 `axiom`(crate 目錄 `crates/axiom-cli`)、`axiom-player`、`axiom-runtime`、`axiom-core`;profile 不會從依賴繼承,請複製本 workspace 的 `[profile.*]` 設定。範例:`crates/axiom-cli/examples/custom_plugin`。
- 外掛 id(`Plugin::id`)是 1–64 個 ASCII 字母、數字、`-`、`_`、`.`;同一個 id 不能裝兩次。`RuntimeRegistry::plugins` 依安裝順序記錄。
- 打包:`game.exe package --pack … --out …` 會把內容實際用到的外掛(含它們依賴的外掛)及其版本寫進 `game.json` 的 `plugins` 與 `plugin_versions`。沒給 `--player` 時,沒有外掛的建置用旁邊的 `axiom-player.exe`;有外掛的建置用旁邊的 `<執行檔名>-player.exe`(例如 `game.exe` → `game-player.exe`),找不到就失敗。也可以用 `--player PATH` 指定。編輯器 `File > Build Game…` 用同樣的規則。
- 玩家程式啟動時確認 `game.json` 的每個外掛都編進自己裡面,且版本 major 相同、不低於打包時的版本(舊 `game.json` 沒有 `plugin_versions` 時只比對 id);缺少時寫 crash log 並結束(例如用內建 `axiom-player` 執行外掛遊戲)。

#### 原生外掛的 runtime 服務

使用 `axiom discover plugin_services` 查詢 `RuntimeState` 的公開服務。

- 動畫可用 `play_animation(entity, clip, PlayOptions)`、`animation_clips(entity)` 和 `animation_finished(entity)`。`play_animation` 沿用 `animation.play` 的規則與預設值。同一步內，同一實體只會套用最後的播放請求。由 `animation.animator` 驅動的實體會忽略這類請求。
- `cancel_animation_play(entity)` 取消實體尚未套用的播放請求，保留目前的播放。`pending_animation_plays()` 依套用順序讀取待處理的播放請求。原生系統可在熱重載的 `transfer` 中搭配使用。
- 自訂原生控制器可定義自己的 session 資源，並共用 Action 的 actor 與 ability schema。在世界驗證中呼叫 `axiom_action::validate_session_world`，在執行期工廠中使用 `Simulation::with_session`。控制器系統由呼叫端另外驗證。
- `audio_cues()` 列出 `audio.events` 已準備好的 cue。`emit_audio(cue)` 會以目前的模擬 tick 發出音效，未知的 cue 會回傳錯誤。
- `emit_audio_at(cue, tick)` 保留來源事件的 tick。可傳入目前的 tick 或更早的 tick。
- `queue_call(capability, action, args)` 要求世界已啟用該能力且動作已註冊。一次固定步或頂層指令最多接受 64 筆，滿了就回傳 `call queue full`。佇列在固定步的 `finish_step` 後或頂層指令結束時執行，沿用規則 `call` 的引數驗證。每輪先執行已排入的外掛呼叫，再執行規則呼叫。處理中新增的呼叫等到下一輪，合計最多四輪。
- `RuntimeSystem::before_frame(&mut self, state, seconds)` 每個畫面呼叫一次:在這個畫面的模擬步之後、`extract` 之前,遊戲暫停時也呼叫,`seconds` 是距上一個畫面的秒數。模擬固定每秒 120 步,畫面慢時一個畫面會連跑好幾步;只跟畫面有關的工作(挑要亮的燈、算鏡頭看到什麼)放在這裡就只做一次。結果只給 `extract` 用:重播時畫面的次數不同,`step` 與 `save_state` 不可以讀它。
- 外掛 HUD 可以顯示圖片,用內容的 `ui.document.images` 登記的 ID:文件裡寫 `Image texture=@icon w=48 h=48 fit="contain"`,在 `Hud::update` 呼叫 `values.image("icon", "potion")`;每幀移動的標記在 `Hud::paint` 用 `painter.image([x, y, w, h], "potion", [255; 4])`,最後一項是相乘的顏色。內容沒有這個 ID(或給空字串)時不畫。
- `queue_setting(key, value)` 在同一個時間點更改一項玩家設定,例如 `queue_setting("quality.ssao", json!("low"))`。鍵、型別與範圍和 `setting` 指令相同,不合的值當場回傳錯誤。不佔 `queue_call` 的筆數;同一項排入多次時,以最後一次的值為準,之後的 `setting` 指令又蓋過它。讀檔、內容重載、編輯器停止試玩時,還沒套用的值仍會套用。遊戲視窗與編輯器會把設定存進玩家的設定檔(`display.render_scale`、`display.mode`、`display.max_fps` 在編輯器裡只存檔,畫面不變);headless 執行(`verify`、`scenario`、`play --smoke-frames`)只在該次執行有效,不會改玩家的檔案。外掛在世界建立時(`world_ready`、第一個模擬步之前)排入的值只當作預設:玩家已有設定檔,或是讀檔、內容重載、重新開始、開始試玩而重建世界時,都以玩家現有的設定為準。第一個模擬步起排入的值一定會套用,每次開場都這樣做的外掛會蓋掉玩家自己存的選擇。設定的值不屬於模擬狀態:不進 checkpoint,也不影響 `state_hash`。模擬不可以依賴設定的值,否則重播結果會因人而異;要在畫面上顯示目前的值,用綁定設定的滑桿(`docs/ui-styling.zh-TW.md`)。
- `observe.metrics.queued_calls` 的 `run`、`failed` 和 `dropped` 分別累計成功、執行失敗和第四輪後丟棄的外掛呼叫。`fault` 記錄最近一次失敗或丟棄的原因。仍有外掛呼叫待執行時，checkpoint 會回傳錯誤。
- `set_active_scenes(Some(ids))` 設定場景啟用清單，同一排他群組以最後一個 ID 為準。`set_active_scenes(None)` 清除明確覆寫。可見性立即更新，Action 碰撞與放置在下一個固定步更新。`set_entity_enabled(entity, false)` 停用實體，傳入 `true` 清除個別停用。場景或實體 ID 未知時會回傳錯誤。
- `set_control_suppressed(entity, flags, suppressed)` 設定或清除指定的 `axiom_runtime::world::ControlFlags`，可用 `|` 合併多個旗標。`MOVE`（1）抑制 Action 移動，`TARGETABLE`（2）使 Action 跳過該鎖定或追蹤目標，`LOOK_AT`（4）抑制 Action 與 FSM 轉向以及骨架 look-at，`GROUND_IK`（8）停用地面 IK 腳部調整。`control_suppressed(entity)` 讀取目前旗標，未知實體回傳空值。`observe.metrics.control_suppressed` 依實體 ID 列出非零位元遮罩。熱重載依實體 ID 保留旗標，checkpoint 保存這些旗標，舊檔缺少欄位時恢復為無抑制。
- `MOVE` 受抑制時，FSM agent 保持目前狀態與 transform。FSM 搜尋目標時會略過 `TARGETABLE` 受抑制的實體。
- `entities_tagged(tag)` 透過既有索引逐一回傳有該實體標籤的 ID，包含停用的實體。`tagged_parts` 查詢有標籤的網格部件。`random_u64` 和 `random_f32` 提供固定步使用的確定性亂數。

### 打包報告、外部素材與編輯器

- `package` 的 JSON 報告列出每個檔案(相對路徑、大小、SHA-256,含 `game.json`)、`pack_digest`(出貨 pack 檔案的雜湊;`--expected-pack-digest HEX` 或編輯器的 `expected_pack_digest` 要求與審核過的值相同,不同就不發佈)、`skipped`(前 32 項,總數在 `skipped_total`;預設排除 `build/`、`.git/`、`*.acl`、`*.blend`、`*.blend1`、`*.py`、`*.ps1`,可用 `--exclude dir/|*.ext|相對路徑` 追加)、`unreferenced`(有複製但看不出被引用的檔,只是警告)與 `warnings`。相同輸入兩次打包,檔案清單與雜湊相同。
- pack 引用了 pack 以外的檔案(例如動畫素材 `external: true`)時,打包在寫入任何東西之前失敗並列出這些檔案;請把素材搬進 pack、用相對路徑。輸出先寫到本次建置自己建立的 `<輸出>.partial-<pid>-<n>`,驗證通過才改名;失敗或取消時只刪這個目錄,不留半成品(程序被強制結束時可能殘留,需手動刪除)。同一個輸出一次只允許一個建置。已存在的輸出要加 `--force`,而且只會取代證實是先前打包出來的資料夾:不能是連結或 junction(輸出路徑最後一層本身就是 junction 也一樣拒絕,不會解析到目標),要有合法的 `game.json`、與它雜湊相符的 `.axiom-build` 標記、`exe` 與 `content\`,根目錄沒有其他檔案,而且包括 `content\` 在內每個檔案都和打包時一樣(新增或修改過任何檔案,例如 `content\my notes.txt`,都算使用者資料);否則一律拒絕、不動任何檔案(較舊版本打包、沒有新版標記的資料夾請手動刪除)。取代前會重新讀取並雜湊舊成品的所有檔案;輸出路徑在 Windows 上只差大小寫、實際開到來源 pack 所在資料夾時視為重疊而拒絕。取代時舊版先移到 `<輸出>.old-*`,新版就位後才刪除,失敗時移回。建置期間才出現的同名目錄,沒有 `--force` 就不會被覆蓋。玩家程式啟動時也會確認 `pack` 的實際位置在遊戲資料夾內,且沒有 `external` 動畫素材。
- 編輯器以 `--pack` 開啟時,`File > Build Game…` 在背景做同一件事(進度、取消、完成後 Open folder);打包的是磁碟上的 pack,只存在編輯器資料庫的修改不會包含。
- 輸出不要放在 repo 裡提交(`/dist/` 已忽略);含第三方素材的作品不要公開上傳。
- 驗證:`scripts\package-smoke-test.ps1 [-Release]` 打包 plaza、adv、fps、action,複製到別處後用隔離的 APPDATA 執行玩家程式並截圖,另含外部素材與 `--force` 的拒絕案例。

## 五個內容包

```powershell
# 原有 FPS；v1 資料庫會自動追加 v2 遷移版本
.\target\debug\axiom.exe play

# 沒有玩家、生命、槍械、相機或物理的世界
.\target\debug\axiom.exe --db data/empty.sqlite --pack content/empty play

# 同一世界的透視與正交視圖，包含通用運動系統
.\target\debug\axiom.exe --db data/views.sqlite --pack content/two-cameras play --start

# ADV：最後的訊號；也可雙擊 Play ADV.cmd
.\target\debug\axiom.exe --db data/adv.sqlite --pack content/adv play --start

# RTS：邊境之戰（對抗電腦）；也可雙擊 Play RTS.cmd
.\target\debug\axiom.exe --db data/frontier.sqlite --pack content/rts play --start
```

`--pack` 是內容包目錄，包含 `manifest.json` 與 World IR v2 的 `world.json`。在 play 中明確指定會以一筆交易載入該內容包；再次指定會重新載入包內的初始定義。後續保留資料庫修改時，使用相同 `--db` 並省略 `--pack`。

未指定包時，新的資料庫優先讀取 `content/fps`；從其他工作目錄啟動、找不到包檔時使用內嵌的相同 FPS 範例。既有資料庫保留自己的世界。非 Windows 平台需自行安裝 Rust／C 工具，將 rust-toolchain channel 改成 stable；尚未跨平台實測。

FPS 操作：WASD 移動、滑鼠視角、左鍵射擊、R 裝填、Space 跳躍、Shift 衝刺、Tab 控制台、Esc 暫停。消滅哨兵完成原型；掩體阻擋射擊，頭部命中有額外傷害。一般世界使用上方 RUN／PAUSE／RESTART／CONSOLE，無須 FPS 控制器。

ADV 操作：點擊選項推進；在工坊按 E 或點選調查箱子以取得鑰匙，再返回開門。拒絕協助、放棄搜尋、成功求救分別通往三個結局。介面上可切換 `zh-TW`／`en`、快速存讀檔；Esc 暫停，RESTART 回到開場。中文使用 Windows 已安裝的微軟正黑體，不隨專案散布系統字型。

RTS 操作（`content/rts`，邊境之戰）：左鍵拖曳框選藍方單位，Shift 加選；右鍵地面移動、水晶採集、敵人或建築攻擊。WASD 平移鏡頭、Q／E 縮放；左下小地圖左鍵跳轉鏡頭、右鍵移動選取單位。下方指令列可選取工人／部隊、採集、「進攻敵方主堡」（攻擊移動：沿途迎擊防守者再回頭打主堡）與生產工人 50、衛兵 75（近戰、高血量）、弓手 90（射程 6 m）。地圖分北、中、南三條路線，各方有主堡、兩座防禦塔與兩處礦區，中路兩側另有可爭奪的大礦。敵方由資料驅動的電腦指揮（`rts.session.opponent`）：採礦、生產、主堡附近遇敵會回防，約 2:30 起發動逐波增強的攻勢。摧毀敵方主堡獲勝，主堡被毀則失敗。單位與建築上方顯示血條與生產進度，攻擊有投射物與斬擊特效，倒下的單位會淡出、被毀建築留下廢墟。HUD 文字、版面（`regions`、`styles`、`chrome:"compact"`）與按鈕均來自 `content/rts/world.json`，由 `export_rts_pack frontier` 產生。`content/rts-bench` 是固定的 64 單位回歸／壓測場景（無電腦指揮）。此階段尚無 RTS 私有模擬狀態的存讀檔。

## 共用玩法、敘事與存檔

`behavior.program` 定義 bool／i64／f64／text 變數、具型別事件、條件及動作；`narrative.graph` 組合進入動作、條件選項、節點跳轉與結局。條件支援 always／eq／ge／all／not；動作支援 set／add／emit／delay／go_to／scene／end。參照先編譯成索引，執行時不解析 JSON 路徑。每份玩法程式最多宣告 256 種事件與 512 條規則。每批命令或固定步進最多 512 指令、128 個待處理事件，敘事進入深度最多 16；超額失敗會保留前一份玩法狀態。

`ui.document` 定義多語系 catalog、文字／變數／本地化變數／對話綁定、條件按鈕、選項、圖片及進度條。UI、ActionMap、scenario 和 loopback 命令使用相同玩法介面。包內圖片為相對路徑，載入包時檢查範圍並解析；PNG 在 runtime 準備階段解碼，缺少資產會導致啟用失敗並保留舊世界。

```powershell
.\target\debug\axiom.exe schema gameplay
.\target\debug\axiom.exe --db data/adv.sqlite narrative-check --budget 4096
.\target\debug\axiom.exe --db data/adv.sqlite scenario examples/adv-rescue.scenario.json
.\target\debug\axiom.exe --connect 127.0.0.1:4242 command examples/adv-help.command.json
.\target\debug\axiom.exe --connect 127.0.0.1:4242 save quick
.\target\debug\axiom.exe --connect 127.0.0.1:4242 load quick
.\target\debug\axiom.exe --db data/adv.sqlite play --start --load-slot quick
```

`narrative-check` 在明確預算內探索選項、UI 按鈕與延遲事件，回傳各結局的路徑；不包含未知的外部事件來源；需要原生能力（`call`）的按鈕不展開，列在 `skipped_native_buttons`（widget 與能力名）並回 `complete:false`，其他分支已證明的結局照常回報。預算不足時同樣 `complete:false`，不宣稱完成證明。`observe.gameplay` 提供變數、可見選項、節點、結局、場景、UI 綁定值及最近 128 筆 trace。

存檔位於資料庫同層的 `saves/`，使用世界 ID 命名空間及受限 slot 名稱；最多 8 MiB。包含獨立 `save_version`、來源 authoring revision、內容定義、模擬時鐘、穩定 entity／node IDs、型別欄位、旗標、待處理事件及語系。讀檔不執行節點進入動作、不新增 SQLite revision；寫入先 flush 暫存檔並保留上一份 `.bak`，若主檔遺失可讀取備份。毀損或不相容存檔不會取代目前狀態。

Checkpoint 採嚴格內容相容檢查；v0.4 亦接受已知的 v0.3.0／v0.3.1 checkpoint v1。編輯後可 undo 到相同定義，再讀舊進度，revision 編號可以不同。尚未提供任意內容版本之間的存檔遷移。原生系統必須明確支援 checkpoint；通用欄位、motion、shared gameplay、音訊、互動與 FSM 支援存檔。Checkpoint 另保存當下的場景與實體啟用狀態。若仍有未分派的外掛呼叫或有執行期新增的實體，存檔會明確拒絕。FPS 的 Rapier／戰鬥與 RTS 私有狀態也會明確拒絕存檔。

## AI 修改流程

最精簡的入口是 ACL(Axiom Command Language)。一行一個敘述，輸出是精簡文字，底層仍編譯成同一套交易式協定(CAS `--expected-rev`、diff、undo 都沿用)。ACL 請求不接受 `--request-id`:持久化 receipt 只支援 `apply` 與 `undo`(見下方)。ACL 提交的回覆遺失時，先用 `history`/`diff` 確認該 revision 是否已提交，再決定是否重送。以下範例寫入獨立的 `data/lab.sqlite`(從 `content/behavior-lab` 建立),不碰預設世界:

```powershell
.\target\debug\axiom.exe discover acl                      # 文法
.\target\debug\axiom.exe --db data/lab.sqlite --pack content/behavior-lab acl -e "spawn enemy.basic count=10 id=enemy/{i} from=6 at=0,0,0 step=2,0,0 tag=enemy"   # 種子已有 enemy/0..5,從 6 開始
.\target\debug\axiom.exe --db data/lab.sqlite acl -e "set enemy/* core.health/value 40 where core.transform/position/0>=10"
.\target\debug\axiom.exe --db data/lab.sqlite acl -e "select entities[tag=enemy] where core.health/value<50 fields core.health/value limit 5"
.\target\debug\axiom.exe --db data/lab.sqlite acl -e "inspect enemy/3"
.\target\debug\axiom.exe --db data/lab.sqlite acl --preview --expected-rev R script.acl   # 多行編輯 = 一個 revision;R = 剛讀到的 revision
.\target\debug\axiom.exe --db data/lab.sqlite acl --expected-rev R script.acl             # revision_conflict → 重新讀取、重新預覽
.\target\debug\axiom.exe --connect 127.0.0.1:4242 acl -e "history 5"
```

`select` 回傳 `enemy/5 core.health/value=40` 這類行，結尾 `matched=N rev=R [next=CURSOR]`。編輯回傳 `ok rev=R changes=N` 及最多 12 筆前後值。JSON 協定也可用 `{"op":"acl","text":"..."}`,`select` 另支援 `id_glob`、`where`、`format:"lines"`,編輯另有 `set_where`。

### 通用行為與診斷

`fsm.machines` 資源定義狀態機(動作:stop／move_toward／move_away;條件:near／far／health_below／in_state_ticks／always),實體掛 `fsm.agent` 即生效，世界需啟用 `fsm` 能力與 `fsm.step` 系統。範例見 `content/behavior-lab`。「敵人為什麼不追？」用一個呼叫回答，回傳目前狀態、上次轉移，以及每條外出條件的實測值與判定:

```powershell
.\target\debug\axiom.exe --db data/lab.sqlite --pack content/behavior-lab call fsm.inspect '{"id":"enemy/0"}'
#  … "state":"idle","transitions":[{"to":"chase","when":"near(player)<=15","measured":30.02,"pass":false}]
.\target\debug\axiom.exe --db data/lab.sqlite call fsm.summary --ticks 2400      # 無頭模擬 2400 tick 後
.\target\debug\axiom.exe --connect 127.0.0.1:4242 call fps.inspect '{"id":"enemy/0"}'   # 即時 FPS 哨兵
```

Checkpoint 保存每個 FSM 代理目前的狀態、經過時間、冷卻、漫遊目標與上次轉移。

其他 agent 也可使用 `discover` 按需探索、`select` 取得局部欄位及 `set_field` 依 ID 修改；完整 `query world` 保留給匯出與除錯。

```powershell
.\target\debug\axiom.exe discover local
.\target\debug\axiom.exe --db data/adv.sqlite select examples/m15-select-choice.json
.\target\debug\axiom.exe --db data/adv.sqlite preview examples/m15-edit-choice.json
.\target\debug\axiom.exe --connect 127.0.0.1:4242 observe-delta --field /rts/summary --field /rts/selected
.\target\debug\axiom.exe schema rts
.\target\debug\axiom.exe schema actions
```

範例檔的 `expected_rev` 必須依查詢結果調整。`select` 支援 entities、resources、prefabs、scenes、nodes、choices、rules、widgets、variables，預設 16 筆／8192 bytes；投影與分頁游標有明確上限。`set_field`／`put_object`／`remove_object` 使用穩定 target ID，choice 另指定 node，無須先取得整個敘事圖或陣列位置。Prefab 局部覆寫保留其他欄位的繼承。

Preview／apply 回傳包含資源的 ID 差異與欄位路徑；`diff REV_A REV_B` 可分頁取完整差異。`discover TOPIC --if-hash HASH` 避免重讀相同 schema。`observe-delta --cursor CURSOR` 回傳指定投影的變更；游標失效、重啟或恢復 checkpoint 時明確 reset，trace 缺口亦會標示。

`--request-id ID` 可冪等重試 apply／undo，receipt 與 revision 原子提交 SQLite。即時 command／save／load 另需 `--runtime-session`（從 observe 取得），成功結果只在該 host session 去重，舊 session 不會在新程序重新執行。詳見 [M1.5 合約與 benchmark](m15-implementation.md)。

```powershell
.\target\debug\axiom.exe schema
.\target\debug\axiom.exe schema components
.\target\debug\axiom.exe schema systems
.\target\debug\axiom.exe schema fps
.\target\debug\axiom.exe query
.\target\debug\axiom.exe preview examples/more-enemies.json
.\target\debug\axiom.exe apply examples/more-enemies.json
.\target\debug\axiom.exe verify --ticks 1200
.\target\debug\axiom.exe history
.\target\debug\axiom.exe undo 1
```

Schema 依已安裝能力註冊表產生；可查 world、components、resources、systems、edits，以及單一組件名稱。Query scopes 支援 summary、world、entities、components、resources、systems、behavior。預設回覆摘要，實體查詢可用 `--limit` 限制回傳。

Preview 執行相同的編輯、型別檢查、世界編譯與約束驗證，回傳差異而不增加 revision。Apply 的整批修改通過後才 commit；錯誤回覆包含 diagnostics。`expected_rev` 提供 CAS，讓多個 agent 能偵測衝突。相同內容不新增版本。

通用 v2 編輯：

```json
{"op":"apply","expected_rev":1,"edits":[
  {"kind":"put_entity","entity":{"id":"prop","components":{
    "core.transform":{"position":[1,0,0]},
    "core.health":{"value":10,"max":10}
  }}}
]}
```

Entity 可沒有空間或生命組件。原生組件包含 Transform、Health、Motion、RenderMesh、Camera、Collider；世界也能宣告具型別的自訂 component／resource schema。Prefab 組件可局部覆寫，parent 關係會檢查循環，Scene 可以停用成員。

完整可操作的非 FPS 範例：

```powershell
.\target\debug\axiom.exe --db data/sandbox.sqlite --pack content/empty query
.\target\debug\axiom.exe --db data/sandbox.sqlite preview examples/v2-add-box.json
.\target\debug\axiom.exe --db data/sandbox.sqlite apply examples/v2-add-box.json
.\target\debug\axiom.exe --db data/sandbox.sqlite play --start
```

原有 `enemies.count`、`weapon.damage` 等路徑與障礙物／行為指令，由 FPS 套件的相容 adapter 處理。原本的 `examples/more-enemies.json`、`power-rifle.json`、`passive-ai.json` 可繼續使用。通用引擎不定義這些玩法欄位。

### 一次拍很多張(`snapshot`)

`axiom --db FILE snapshot --camera-script shots.json --out DIR` 開一次 GPU,照腳本逐張拍:

```json
{"wait":"settled", "default_fov":60, "shots":[
  {"name":"hall", "eye":[21,1.5,-8.9], "target":[4,1.4,-8.7]},
  {"name":"night", "eye":[21,1.5,-8.9], "target":[4,1.4,-8.7], "commands":[{"op":"emit","event":"night"}], "wait_frames":120}
]}
```

- `wait: "frames"`(預設):每張固定等 `wait_frames` 幀(省略時用 `default_wait_frames`,預設 4)。
- `wait: "settled"`:沒有東西在建立、載入或烘(管線、探針、天空、光照貼圖),而且燈光、環境、攝影機、材質連續 3 幀沒有變化、燈光圖的權重也不在淡化中就拍(淡化要世界在跑才會前進:加 `--start`);最多等 `wait_frames` 幀(省略時 300)。會動的物體與動畫(包括粒子發出的光)不等。結果的 `settled` 說明是真的穩定了,還是等到上限。
- 單張可以用自己的 `wait` 蓋過整份腳本的。
- `--width W --height H`:圖就是這個大小(實體像素)。系統給不了那麼大的視窗時會失敗並說明,不會默默換成別的大小。
- `--no-chrome`(`play` 也有):不畫上方的開發工具列與暫停提示,和出貨的遊戲看到的一樣。

## 即時更新、觀察與版本

遊戲每 250 ms 檢查資料庫。在模擬安全點準備新的 compiled world、系統與呈現資料，遷移既有狀態後才切換；啟用失敗保留上一個世界。

```powershell
.\target\debug\axiom.exe --connect 127.0.0.1:4242 apply examples/power-rifle.json
.\target\debug\axiom.exe --connect 127.0.0.1:4242 observe
```

Observe 分開回報 `rev`（已啟用）、`requested_rev` 與 `activation`。FPS HUD 也使用同一個啟用版本。authoring commit 不代表 runtime 已啟用；`activation_failed` 帶有診斷。

**角色朝向(`observe facing`)**：只要世界有帶動畫的角色(`animation.player`)，observe 就回報 `facing.characters.ID = {front:[x,z], speed, dot}`：模型前方(實體 +Z 經世界旋轉，與 glTF、`fsm`、`nav.agent`、`path.follow` 相同的慣例)、水平速度(m/s)，以及兩者夾角的 cos(速度低於 0.5 m/s 時為 null)。角色以這個速度持續「往背後移動」(dot < -0.7，約 135° 以上)超過 0.5 秒時，`facing.mismatches` 會鎖存一筆 `facing_mismatch` 警告(實體、起始 tick、最差 dot、說明)，通常代表 `action.actor.model_yaw` 填錯，或資產的前方軸與慣例相反。橫移(90°)與短暫擊退不會觸發。這一節完全由 transform 推得，不進 `state_hash`。scenario 可以斷言 `{"kind":"equals","pointer":"/facing/mismatches","value":[]}`；`crates/axiom-runtime/tests/facing_invariant.rs` 對每個內容包都做這項檢查。

原生 Transform 在定義不變時保留執行位置；自訂欄位在 schema／定義不變時保留值，entity references 依穩定邏輯 ID 重新連結。FPS 模組依邏輯 ID 保留傷害、裝填、角色與擊殺狀態；變更地形或出生點會安全重置角色位置。世界 undo 恢復定義，重新開始會重建遊玩狀態。

Adapter 僅綁定 loopback TCP，JSONL 協定不依賴 MCP 或特定 LLM。預設連接埠 4242，`play --port 0` 可停用；多個遊戲使用不同 `--db` 與 `--port`。`play --no-fps` 不顯示左上角的 FPS 讀數(拍影片或展示用)。Stdio 批次使用 `axiom serve`，每行一個 request／response。每行最多讀入 1 MiB(協定上限);超長的行在讀取時就丟棄並回一筆錯誤,之後的行照常處理。CLI 的檔案輸入(`rpc`/`apply`/`preview`/`select`/`dispatch FILE` 1 MiB、`acl FILE` 64 KiB、`scenario`/benchmark suite 1 MiB、`import` 64 MiB)也是有界讀取,超過上限時在配置整份檔案前就回錯。

## 舊資料與存取

`import` 接受 v1 FPS 或 v2 世界，`export` 輸出 v2。`import FILE --expected-rev N` 只在 N 仍是最新 revision 時取代世界(否則 `revision_conflict`,例如匯出後有人在編輯器提交了);不帶時照舊無條件取代。`export` 在回應是錯誤或沒有合法世界時不寫檔、不覆寫既有檔案,並以失敗結束。開啟舊資料庫時，舊 revision 保持原文，另追加 `migrate:1->2`。對舊 revision 執行 undo，會轉換後追加 v2 恢復版本；不回退 SQLite 實體 schema。

原始 v1 範例保留在 `assets/worlds/proving-ground.json`，用於遷移與回歸。可編輯的 v2 FPS 內容位於 `content/fps/world.json`；模型方塊、材質、競技場標記都存於內容資料。`content/fps/models.json` 是基準配方的模型來源；已載入世界的外觀以 world.json／資料庫中的 `fps.visuals` 為準。

## 驗證

```powershell
. .\scripts\env.ps1
cargo fmt --all
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace
cargo build --workspace --examples
.\scripts\m0-smoke-test.ps1
.\scripts\m1-smoke-test.ps1
.\scripts\m15-smoke-test.ps1
cargo build --release -p axiom -j1
.\scripts\m2-smoke-test.ps1
.\target\debug\axiom.exe --db data/scenario.sqlite scenario examples/fps-regression.scenario.json
```

Scenario 透過通用 ActionMap 及 typed commands 注入輸入，支援中途斷言、存讀檔、選項可見性與觀察值比對；不建立視窗。`commands` 的操作(`op`)有 `command`、`save`、`load`、`assert`、`look`(`{"op":"look","deltas":[[dx,dy],…]}`,滑鼠視角原始 delta,依序套用)與 `pointer`(`{"op":"pointer","kind":"primary_down|primary_up|move|secondary_down","screen":[x,y],"aspect":a,"additive":false}`,遊戲區域正規化座標,射線由當下相機推導);tick 為 `ticks` 的操作在最後一步之後、最終斷言之前執行(見 `docs/adr-scenario-mouse-input.zh-TW.md`)。Scenario 的 `save`/`load` checkpoint 預設只留在記憶體,不碰遊戲的 `saves/`;要驗證磁碟存檔時加 `scenario FILE --save-dir DIR`(用獨立的 QA 目錄)。`verify --ticks N` 的驗證與模擬用同一份 revision 快照;`--measure` 期間 revision 變了會回錯要求重跑。M1 smoke 預設包含 M0／FPS 回歸，再驗證三個 ADV 結局、中英文 UI、圖片、跨程序 checkpoint、preview／資料編輯／undo、即時命令及狀態遷移，並比對執行檔 SHA256。報告位於 `artifacts/m1-validation.json`，截圖位於 `artifacts/m1-*.png`。

M2 smoke 預設包含 M1.5 → M1 → M0，不必逐一重跑上述腳本。RTS 功能場景（`content/rts-bench`）執行 7200 ticks：64 初始單位、32 友方全數群組抵達、採集交付、生產兩單位至 66。另驗證原生 64／128／256 單位畫面、即時命令與生產冪等重試。`artifacts/m2-validation.json` 保存完整證據，`artifacts/m2-*.png` 為截圖。

`scripts/m2-stress-test.ps1` 使用 release 執行檔，每個數量各 3 個新程序，先暖機 240 ticks、量測 2400 ticks；雙方全體接受週期群組命令，停用戰鬥維持人口，檢查資源／路徑／無重疊不變量。報告分開列出 step 分位數、命令、驗證與全程序記憶體，位於 `artifacts/m2-stress.json`。這是 headless CPU 模擬壓測；原生 GPU 畫面驗證另行記錄。

```powershell
.\target\debug\axiom.exe benchmark benchmarks/m15.json --output artifacts/m15-benchmark.json
.\target\release\axiom.exe rts-stress --units 256 --ticks 2400 --output artifacts/rts-256.json
```

AI benchmark 記錄 legacy／local 計畫的 request／response bytes、工具次數、失敗及驗收成功率；可接外部 JSONL agent adapter。未提供真實模型 usage 時 tokens 為 null，bytes 不代表 tokens，尚未宣稱真實 token 節省。

GPU smoke 使用隱藏原生視窗，主動推進指定畫面幀數。`frame_ms_cpu` 包含提交、可能的呈現等待，以及擷取當幀的 GPU readback／PNG 寫入；它不代表純 CPU 或 GPU 執行時間。尚未宣稱 token、FPS 或 RAM 優勢。

## 結構與目前範圍

| 模組 | 職責 |
|---|---|
| axiom-core | World IR v2、型別／能力／系統註冊、世界編譯、交易、preview、版本與套件載入 |
| axiom-fps | FPS schema、v1 adapter、相容指令與內容配方 |
| axiom-rts | RTS schema、平面格網 A*、有界命令／路徑服務、經濟與生產、內容配方 |
| axiom-runtime/world.rs | 固定步進、註冊系統、typed storage、generation IDs、狀態遷移、啟用狀態 |
| axiom-runtime/presentation.rs／render.rs | 不可變呈現快照、獨立 GPU renderer、多相機 |
| axiom-runtime/fps | FPS 原生控制／碰撞／戰鬥、模型呈現與 HUD |
| axiom-runtime/rts.rs | RTS 能力註冊、平面射線輸入、typed storage 同步、動態實體及呈現抽取 |
| axiom-core/gameplay.rs | 共用玩法／敘事／UI IR、型別與引用編譯、schema |
| axiom-runtime/gameplay.rs／narrative.rs | 有界事件與敘事執行、trace、可達性探索 |
| axiom-runtime/bound_ui.rs／checkpoint.rs | 綁定 UI、圖片準備及獨立存讀檔 |
| content/* | 由相同執行檔載入的世界資料與能力宣告 |

目前提供 FPS、ADV、RTS 與 Action 的資料／玩法閉環。M3 Action 使用 `axiom-action` 的 Ability IR 和純模擬，原生相機、輸入、骨架與音效整合由 runtime 註冊。新增物件、變數、事件、敘事分支、UI、單位參數、生產配方與技能時序可走資料；新增原生演算法仍需 Rust 建置。共用 `RuntimeCommand::Call` 依註冊能力派送，UI／scenario／loopback 共用相同命令，核心不依遊戲類型分支。FPS 與 Action HUD 由註冊模組提供原生 UI。

RTS 使用四方向格網 A*、有界排隊／快取、格子預留與阻塞重排；預設每 4 ticks 處理導航決策，移動維持 120 Hz。這是小型策略原型，非完整 navmesh 或大型戰略 AI。格網熱編輯需重新開始；`max_units` 限制包含死亡單位的 resident slots，尚未回收屍體。完整能力與限制見 [M2 實作說明](m2-implementation.md)。

Collider 在核心是具型別資料；現有 FPS 模組執行角色碰撞與射線，並保留原型的固定膠囊尺寸、軸對齊掩體與單一主要 FPS 視圖限制。Action 使用有界地面的平面圓形角色與矩形阻擋。骨架資產可匯入 glTF／GLB；音效目前提供資料定義的合成 PCM cues。原生場景編輯器已可用。通用剛體、任意音訊檔匯入、任意腳本、多人網路與跨平台 bit-exact 重播仍屬後續工作。

更多設計：[architecture.md](architecture.md)、[M2 實作說明](m2-implementation.md)、[M1.5 實作說明](m15-implementation.md)、[M1 實作說明](m1-implementation.md)、[M0 實作說明](m0-implementation.md)、[後續路線圖](ai-first-general-engine-roadmap.zh-TW.md)。
