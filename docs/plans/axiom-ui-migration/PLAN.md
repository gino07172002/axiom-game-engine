# egui → Axiom UI 全面替換計畫

狀態:Phase 0–4 草稿(2026-12-18)。S1–S3 已執行,結論見「Spike 結論」;R5(`ViewportHole` 輸入分流)的 spike 排在 M4 前。等使用者看過計畫(GATE 5)才開始 M1。

## Phase 0 — 需求與成功樣貌

### 需求

使用者決定(2026-12-18):

- 把引擎目前用的 UI 系統從 egui 全面換成自製的 Axiom UI(`D:\Axiom_UI`)。
- **直接全面替換**:不保留 egui 共存模式,也不提供切回 egui 的開關。
- **只記錄,不改 Axiom_UI**:替換時遇到 Axiom UI 缺少的功能、做起來卡、或做不到的效果,記在 [GAPS.md](GAPS.md),不修改 `D:\Axiom_UI`。
  - 2026-12-25 使用者改了這一條:缺口照樣先記錄、跳過;累積到一定程度後,直接在 `D:\Axiom_UI` 補齊,遵守那邊的 `docs/AI_DESIGN_GUIDE.md`,自審到放行後才給 Codex 審,審到放行。

這推翻了 AGENTS.md 原本「Axiom UI 通過 parity gates 前不得移除 egui」的規則,AGENTS.md 要同步改寫(在 M1 一起改)。

### 最終驗收 demo

1. `cargo tree -p axiom-player-official` 與 `-p axiom` 不含任何 `egui*` crate,依賴邊界檢查在 CI 擋住它重新加入。
2. 以 `Play Axiom.cmd` 開 FPS 世界:標題畫面、HUD、暫停選單、設定頁都由 Axiom UI 繪製,滑鼠點擊與鍵盤操作正常。
3. 開 ADV(`content/adv`)走到一個結局:對話框、選項、頁面開關、語系切換、存讀檔都可用,`observe` 的 `ui_layout` 與替換前同一個場景的矩形一致(容差內)。
4. 開 RTS、Action、Rhythm、Showcase 內容:各外掛的 HUD 都可用。
5. 開編輯器:21 個 dock 分頁都能開、拖動、存回偏好(既有的偏好檔照樣讀得進來)。Scene/Game 視窗裡的 3D 畫面正確,Hierarchy 選取、Inspector 改欄位(走 transaction)、Asset Browser、Graph、Timeline、VFX、Shader、UI Editor、Console、Problems、Build 都能完成它們目前的主要操作。
6. 所有 smoke 腳本(m0、m1、m15、m2、combat、effects)通過,截圖逐張看過。
7. [GAPS.md](GAPS.md) 列出遷移中遇到的每一個 Axiom UI 缺口,附位置、影響與繞法。

### 約束

- AGENTS.md 的全部規則仍然有效,只有 egui 那一條按使用者決定修改:headless/editor parity、transaction、hot reload、scenario 重播、存檔相容、16 ms 主執行緒預算、不在熱路徑每幀配置、量測前不宣稱效能。
- `D:\Axiom_UI` 不和引擎的修改一起動(缺口成批補,見上面 2026-12-25 的規則)。以 git 依賴引用(GitHub `gino07172002/Axiom_UI`),版本固定在一個 commit(見決策 #1)。
- 共用版本已對齊:wgpu 24、winit 0.30、glam 0.29。
- 引擎的 `ui.document`(v1/v2)是內容格式,**不改格式**;換的是它的執行與繪製後端。
- 生成的內容與既有存檔不得因為換 UI 而失效。

### Non-goals

- 不改 `ui.document` 的格式,也不把它換成 AUL。
- 不修 Axiom UI 本身的 bug 或補功能(只記錄)。
- 不重新設計編輯器的資訊架構;每個面板先達到功能對等,不做額外改版。
- 不做跨平台(Linux/macOS)驗證,沿用目前只驗 Windows 的範圍。

### 未知與假設

- 假設 Axiom UI 的嵌入模式(`UiSession::render_to_texture`)能和引擎共用同一個 wgpu device 與 swapchain,而且每幀成本在預算內 → S1 驗證。
- 假設 `axiom-ui-axiom-adapter` 的 `ui.document` lowering 可以支撐互動(按鈕、滑桿、頁面),而不只是繪製 → S2 驗證。目前讀到的 `lower_to_display_list` 只回傳 `DisplayList` 與 `LayoutObservation`,沒有看到點擊判定。
- 編輯器的 egui 程式碼是 immediate mode(每幀用程式碼畫出 UI),Axiom UI 是 retained mode(AUL 宣告 + 狀態綁定 + command handler)。53k 行的編輯器**不能逐行翻譯**,每個面板都要重新設計成「AUL 文件 + 狀態 + command」→ S3 量測一個面板的實際成本,用來校正後面的估算。

## Phase 1 — 勘查與風險

### 現況(2026-12-18 量測)

- egui 出現在 75 個 `.rs` 檔、1811 處(`axiom-runtime` 與 5 個外掛 crate)。依賴:`egui 0.31`、`egui-wgpu`、`egui-winit`、`egui_dock 0.16.0`。
- 最重的檔案:`bound_ui.rs` 177、`editor/ui.rs` 151、`editor/viewport.rs` 138、`app.rs` 98、`editor/form.rs` 62、`editor/asset_browser.rs` 60、`editor/graph.rs` 56、`tests/effects.rs` 53、`plugins/showcase` 43、`tests/ui_panels.rs` 43。
- 編輯器 `crates/axiom-runtime/src/editor/` 共 51 個檔案、52,928 行。
- `app.rs` 每幀用 `egui_winit::State::take_egui_input` 收輸入,`ctx.run` 裡依模式畫編輯器(`editor.draw`)或遊戲 UI(`runtime.draw_ui`);Play-in-tab 時遊戲 UI 用第二個 `egui::Context`,輸入經縮放後送進 Game 分頁的區域。
- 外掛的 HUD 走 `axiom_runtime::legacy_hud::LegacyHud`(M5 時從 `RuntimeSystem` 拆出),fps、rts、action、rhythm、showcase 五個外掛實作它。
- Axiom UI:7 個 crate,約 39k 行;`axiom-ui` facade 提供 `App`/`UiSession`/`HeadlessApp`;adapter 有 `ui.document` v1/v2 的 serde 鏡像、lowering、`observe.ui_layout`、`RuntimeCommandBus`、dock Spec v1 轉換。
- **Axiom UI 工作目錄目前有 10 個未提交的修改**(`git status`,2026-12-18),有人正在平行修改它。

### 風險清單

| # | 風險 | 若不成立 | 驗證成本 | 處理 |
|---|---|---|---|---|
| R1 | 嵌入繪製無法共用引擎的 device/swapchain,或每幀成本超出預算 | 致命 | 低 | S1 |
| R2 | adapter 只能畫 `ui.document`,不能處理互動 | 繞得過(自己做點擊判定)但工作量大增 | 低 | S2 |
| R3 | 編輯器面板改寫成本遠超預期 | 致命(計畫時程失真) | 中 | S3 |
| R4 | 文字輸入、IME、剪貼簿、快捷鍵在嵌入模式下不完整 | 繞得過 | 中 | S3 一併測 |
| R5 | `ViewportHole` 與 3D 視窗的輸入分流(Scene/Game 分頁) | 致命(編輯器不能用) | 中 | M3 前 spike |
| R6 | Axiom UI 同時被他人修改,path 依賴跟著漂移 | 繞得過 | 低 | 決策 #1 |
| R7 | 測試大量斷言 egui 的內部狀態(`tests/ui_panels.rs` 等) | 繞得過,但每個都要重寫 | 中 | 跟著各 milestone 改 |
| R8 | 截圖對等:字型、antialias、DPI 與 egui 不同,smoke 的截圖比對失效 | 繞得過(更新基準截圖並逐張檢視) | 低 | 每個 milestone |

### Spike 清單(拋棄式,code 不進正式分支)

- **S1 嵌入繪製**:在 `target/ui-spike` 的獨立 crate 中,用引擎同版 wgpu/winit 開窗,先畫一個清屏的「3D」pass,再以 `UiSession::render_to_texture(..., None)` 疊一份 AUL HUD;量測 debug 與 release 每幀 CPU 時間,確認一個 frame 內 submit 次數。問題:能不能共用 device/queue/swapchain texture?每幀成本多少?
- **S2 `ui.document` 互動**:用 adapter 讀 `content/adv` 的 `ui.document`,lower 後畫出來;再試著讓一個按鈕點擊產生 `RuntimeCommand`。問題:adapter 有沒有點擊判定?沒有的話,`lower_to_author_document` + `UnifiedUiEngine` 能不能接手?
- **S3 一個編輯器面板**:把 Console 分頁(輸入框、捲動清單、按鈕)用 AUL + `UiSession` 重做,接上真實的 console 資料;記錄行數、時間、遇到的缺口。問題:一個中等面板要多久?文字輸入與捲動夠不夠用?

## Phase 2 — 方案設計

### 決策 #1:如何引用 Axiom UI

- 選項 A:path 依賴 `D:\Axiom_UI\crates\...`,直接跟著工作目錄。
- 選項 B:git 依賴 `D:\Axiom_UI` 的固定 commit(`git = "file:///D:/Axiom_UI", rev = "..."`)。
- 選項 C:複製一份進 repo。
- 比較:A 會吃進他人未提交的修改(R6),建置不可重現;C 違反「不改 Axiom UI」的精神,而且兩份會分岔;B 固定版本、可重現,升級時只改 rev。B 的代價是 CI 需要能取得該 repo(目前 Axiom UI 也在 GitHub `gino07172002/Axiom_UI`,可改用遠端 URL)。
- 決定:**B**,固定在一個已提交的 commit。
- 後果:Axiom UI 的修正不會自動進來,升級是一個明確的動作(記在 GAPS.md 的「已在上游修正」欄)。

### 決策 #2:引擎裡的 UI 抽象層

- 選項 A:各處直接使用 `axiom_ui` 的型別(和現在直接用 egui 一樣)。
- 選項 B:在 `axiom-runtime` 加一個薄的 `ui_host` 模組:持有 `UiSession`、轉送 winit 輸入、在 render 尾端合成,並定義外掛 HUD 的新 trait;面板與外掛只透過它取得 session 與狀態。
- 比較:A 改得快,但輸入分流、多個 session(編輯器 chrome、Game 分頁裡的遊戲 UI、外掛 HUD)、DPI 與合成順序會散落各處,正是現在 `app.rs` 的 egui 程式碼難改的原因。B 多一層,但這些規則只寫一次,也是之後換掉 UI 後端時唯一要改的地方。
- 決定:**B**。
- 後果:`ui_host` 是新的對外介面,外掛 HUD trait 一旦發佈要走 CHANGELOG 的破壞性變更流程。

### 決策 #3:外掛 HUD 的新介面(取代 `LegacyHud`)

- 選項 A:外掛回傳 AUL 字串 + 每幀狀態更新(retained)。
- 選項 B:外掛直接產生 `DisplayList`(每幀畫)。
- 選項 C:外掛只提供 `ui.document` 片段,與內容的 HUD 走同一條路。
- 比較:B 最接近 egui 的寫法但放棄了 Axiom UI 的版面、點擊判定與 AI 可檢視性;C 最一致,但 `ui.document` 表達不了外掛 HUD 需要的動態清單(例如 RTS 的選取單位列);A 保留 retained 的優點,狀態以型別化路徑更新。
- 決定:**A**(spike S2 後重審:若 adapter 對 `ui.document` 的支援足夠,外掛中能用 `ui.document` 表達的部分改用 C)。
- 後果:每個外掛 HUD 都要重寫成 AUL + 狀態;外掛 crate 依賴 `axiom-ui`(不依賴 egui)。

### 決策 #4:編輯器面板的遷移方式

- 選項 A:一次把整個編輯器換成 Axiom UI 的 DockController 與全部面板。
- 選項 B:先換 chrome(dock、選單、狀態列、`ViewportHole`),面板分批改寫,每批都是可執行的狀態。
- 比較:使用者選了「直接全面替換」,指的是最終狀態不保留 egui,而不是一次提交。A 沒有中間可驗收狀態,違反本流程的鐵律 1。B 在全部面板完成前,dock 裡會同時有 egui 面板與 Axiom UI 面板——這是過渡期的實作狀態,不是給使用者的共存選項,在最後一個 milestone 移除。
- 決定:**B**,過渡期 egui 只存在於尚未改寫的面板內,最後一個 milestone 刪除 egui 依賴。
- 後果:過渡期每幀有兩個 UI 繪製 pass(量測並記錄);過渡期間不發佈版本。

> 本決策的過渡期若使用者不接受,替代方案是 A,但必須接受長時間沒有可執行的編輯器。開工前回報給使用者。

### 決策 #5:測試

- egui 內部狀態的斷言改為對 Axiom UI 的 `layout_rect`、狀態路徑與 `HeadlessApp` 的操作結果做斷言;能用 `observe.ui_layout` 的地方優先(與 AI 看到的一致)。
- 截圖基準在每個 milestone 更新,更新前後的截圖都存進 `target/ui-migration/` 並逐張檢視。

## Phase 3 — Milestone

| M | 名稱 | 範圍 | 驗收(可演示的行為) | 依賴 |
|---|---|---|---|---|
| S | Spikes | S1–S3 | 本檔補上三個 spike 的結論與證據 | — |
| M1 | Walking skeleton | `ui_host` 模組;axiom-ui 以固定 rev 引入;render 尾端合成一個 AUL 疊層;winit 輸入轉送;AGENTS.md 改寫 | FPS 世界跑起來,左上角多一個 Axiom UI 繪製的 FPS 計數器,點它會切換顯示;egui 的 UI 照常運作;fmt/clippy/test 綠 | S |
| M2 | 內容 HUD | `bound_ui.rs` 的 `ui.document` 繪製與互動改走 Axiom UI(頁面、按鈕、滑桿、語系、圖片、效果、淡入) | ADV 走到結局、設定頁改值、存讀檔;`ui_layout` 與 M1 前同一場景對照;m1 smoke 通過 | M1 |
| M3 | 外掛 HUD | 新 HUD trait;fps、rts、action、rhythm、showcase 改寫;刪除 `LegacyHud`;nameplate | 每個外掛的內容都能玩,HUD 截圖逐張檢視;m2、combat smoke 通過 | M2 |
| M4 | 編輯器 chrome | DockController(讀既有偏好檔)、選單、狀態列、工具列、`ViewportHole` 的 Scene/Game 分頁與輸入分流 | 編輯器打開,分頁可拖動並存回;Scene 視窗可操作 gizmo;Play-in-tab 的遊戲 UI 可用 | M3 + R5 spike |
| M4b | 引擎端自訂元件 | 以 `WidgetPaintProvider` 實作虛擬化、逐列樣式、點擊回報列 ID 的清單/樹元件(S3 的缺口 G-9–G-12),以及畫布元件的共用基礎 | Console 分頁以新元件完成:4,000 列每幀 < 2 ms(量測並標 debug/release)、點列選取物件、等級顏色與圖示保留 | M4 |
| M5–M9 | 面板批次 | 依 S3 的實測成本分 5 批:①Hierarchy/Inspector/form ②Assets/Asset Browser/thumbnails ③Graphs/Timeline/Anim ④VFX/Shader/UI Editor ⑤Console/Problems/History/Proposals/Scenarios/Build/Settings/Agent/Help/Debug/Profiler | 每批:該批分頁的主要操作可完成,parity 測試仍通過,相關測試改寫完成 | M4 |
| M10 | 移除 egui | 刪除 egui 依賴與殘留;依賴邊界檢查加入 `egui*` 禁止;全部 smoke | 最終驗收 demo 全部項目 | M9 |

M5–M9 的批次大小在 S3 之後校正;任何一批超過一個工作 session 就再拆。

## Phase 4 — Pre-mortem

1. **整合炸在輸入分流**:編輯器 chrome、Game 分頁的遊戲 UI、3D 視窗三方搶滑鼠與鍵盤。對策:M1 就把輸入轉送寫進 `ui_host`,M4 前針對 `ViewportHole` 再做一次 spike;分流規則集中在 `ui_host`,有單元測試。
2. **依賴卡死在 Axiom UI 缺功能**:某個面板需要的元件(例如可編輯表格、樹狀拖放、程式碼編輯器)Axiom UI 沒有,又不能改它。對策:先查能否用 `WidgetPaintProvider`(Axiom UI 正式的擴充點)在引擎端實作;不行就記進 GAPS.md、該功能以最小可用形式完成並在驗收中標明降級,不默默拿掉功能。
3. **範圍爆在「順便改版」**:改寫面板時順手重設計。對策:non-goals 已排除;每個面板的驗收是「既有的主要操作都能做」,不是新設計。
4. **估算最樂觀的是 M5–M9**:53k 行的 immediate-mode 編輯器。對策:S3 實測一個面板後重估;批次可再拆;每批都是可回退點。
5. **Axiom UI 被他人改動**:path 依賴會跟著漂移。對策:決策 #1 固定 rev。

## Phase 5 — 執行協定

1. 每個 milestone 走 `rigorous-change`,驗收走 `rigorous-verify`。
2. Milestone 結束:①依驗收條件演示並記錄證據(截圖、log、測試數字)②回頭修訂本檔(以補記的方式,不改寫歷史)③寫 WORKLOG。
3. 每遇到 Axiom UI 的缺口,當下記進 [GAPS.md](GAPS.md),不要等到 milestone 結束。
4. 偏離計畫(介面要改、milestone 要重排)時先改本檔再繼續。
5. 每個 milestone 結束跑 Codex 審查(gpt-6.2-sol, high),依收斂規則處理。

## Spike 結論

### S1 嵌入繪製(2026-12-18,通過)

- 程式:`target/ui-spike/s1`(拋棄式);Axiom UI 以 `git = "file:///D:/Axiom_UI", rev = "e4077bd"` 引用。path 依賴無法建置(工作目錄的未提交修改編譯失敗,GAPS G-3),證實決策 #1。
- 同一個 device/queue:宿主先以 `LoadOp::Clear` 畫場景,再 `render_to_texture(..., None)` 疊上 AUL HUD,透明合成正確(`target/ui-spike/s1/s1.png`,已檢視)。
- 互動:`layout_rect("bump")` 取得按鈕位置,`pointer_event` down/up 兩次,`hit_author_id = bump`,command 執行兩次,狀態變成 `clicks 2`,截圖相符。
- 成本(MX150,debug,依賴 opt-level 2,frame 10–299):p50 0.541 ms、p95 0.730 ms、max 1.165 ms;3 個 draw call。第一幀 164.9 ms(初始化),需要預熱(GAPS G-4)。
- 結論:R1 解除。G-1 的額外 submit 成本可接受。

### S2 `ui.document` 互動(2026-12-18,部分通過)

- 程式:`target/ui-spike/s2`;內容:`content/adv`(v1)、`content/axiom-town`(v2,5 個 panel、theme、pages、templates)。
- 繪製路徑 `lower_to_display_list`:lowering 0.13 / 0.31 ms,8 / 22 個 draw call;畫面與原本的版面一致(theme、frame、anchor、中文、選項;`adv-A.png`、`axiom-town-A.png`,已檢視)。image 需要宿主上傳 texture(GAPS G-8)。
- 互動路徑 `lower_to_author_document` → AUL → `UiSession`:無法使用(版面全失、關閉的頁面也畫出、點擊命中錯的 widget、沒有 action;`axiom-town-B.png`,GAPS G-2)。
- 結論:R2 成立。M2 改為「Axiom UI 負責版面與繪製,宿主負責點擊判定與命令」:點擊用 `LayoutObservation` 的 widget 矩形判定,命令取自 `UiDocument`(與現在 `bound_ui.rs` 的命令執行共用);按鈕回饋與焦點由宿主疊加(GAPS G-7)。這也表示決策 #3 的選項 C(外掛 HUD 用 `ui.document`)會繼承同樣的限制,外掛 HUD 維持選項 A(AUL + `UiSession`,S1 已證實互動可用)。

### S3 編輯器面板:Console(2026-12-18,部分通過)

- 程式:`target/ui-spike/s3`;AUL 28 行重做 Console 的標頭(三個等級切換、來源下拉、文字篩選、Clear)與列清單,以 100 / 1,000 / 4,000 列實測。
- 可用:`Toggle` 綁定、`ComboBox`、`Input`(含中文)寫回狀態、`Button` 命令、`ScrollView` 滾輪。
- 不可用或成本過高:`for` 清單沒有虛擬化(1,000 列 5.28 ms、4,000 列 14.06 ms 每幀),新增一列要整份替換(16.2 / 31.8 ms),點到某一列時宿主不知道是哪一列(GAPS G-9、G-10、G-11)。虛擬化的 `TableView` 能回報選取列,但列不能有顏色、圖示與連結(G-12)。
- 成本:這個 spike 約 1 小時,只做到 Console 的一部分。編輯器多數面板(Console、Problems、History、Hierarchy、Assets、Scenarios)的核心都是「可點擊、有樣式、可能很長的清單」,都會碰到同樣的缺口。
- 結論:R3 成立且比預期嚴重。在不修改 Axiom UI 的前提下,引擎端必須用 Axiom UI 的正式擴充點 `WidgetPaintProvider` 自己實作一個虛擬化、可逐列設定樣式、點擊回報列 ID 的清單元件,大部分面板才能達到功能對等;Graph、Timeline、Curve 等畫布類面板同樣要自訂元件。M5–M9 前新增一個 milestone「引擎端自訂元件」(清單/樹、畫布),並以 Console 為驗收對象。整體估算:編輯器 21 個分頁加 chrome,依 S3 的速度與缺口,每個中型面板約需 2–4 小時,全部完成需要多個 session。

## 修訂補記

### M1 完成(2026-12-19)

- 使用者在 GATE 5 同意依本計畫開始,接受 M10 前編輯器混用 egui 與 Axiom UI。
- `crates/axiom-runtime/src/ui_host.rs`:`UiHost` 持有一個 `UiSession`(AUL 的 FPS 讀數)。輸入分流規則集中在 `UiHost::pointer`:按下只在列出的可互動元件上才拿走,拿走的按下對應的放開不論落點都拿走,移動只轉送不拿走;滑鼠被遊戲鎖定(mouse look)時按下一律給遊戲。7 個單元測試;把「按下」或「放開」改成一律拿走的兩個突變都會讓測試失敗。
- 繪製:`Renderer::render` 在 egui pass 之後先 submit,再呼叫 `render_to_texture` 疊到 swapchain 的 texture 上,截圖與讀回改錄在新的 encoder(G-1 的直接後果)。
- 只在開發用 Play 視窗出現:編輯器、發行版玩家程式、headless 擷取(`snapshot`、`--screenshot`)都不建立,所以既有 smoke 的截圖不變。
- 實機驗證(`target/ui-m1/`,隔離 QA 資料庫,FPS 內容):`before.png` 讀數在左上角;以 Win32 `PostMessage` 送點擊後 `after2.png` 變成「FPS 70 · 14.3 ms」,再點 `after3.png` 切回。同一個執行檔關掉疊層(暫時的環境變數開關,驗證後已移除)與開著疊層各送一次 Enter,兩邊都進入遊戲(`ab_nohost_enter.png`、`host_enter.png`),egui 的介面照常運作。送到「ENTER SIMULATION」按鈕的 `PostMessage` 點擊在兩種情況下都沒有反應,是送訊息的方式不被那個按鈕接受,不是這次的改動造成。
- 未量測:疊層在引擎裡的每幀成本(S1 的獨立量測是 p50 0.54 ms,debug)。不宣稱效能數字。
- 已知:遊戲進行中讀數壓在內容 HUD 左上角的標題上(`host_enter.png`),M2 換掉內容 HUD 時一併處理位置。
- ~~**待決**:依賴的網址是 `file:///D:/Axiom_UI`,只有這台機器建置得了。~~ 已解決(M2,使用者要求比照 egui 的引用方式):改成 Cargo 從 GitHub 公開 repo 抓取,`git = "https://github.com/gino07172002/Axiom_UI"`,rev 是同一個 commit 的完整 SHA `e4077bdb2e0a4e782e6c43945dd84a62398265b2`。不登入即可 `ls-remote`;`Cargo.lock` 已無 `file:///`;`ui_host`/`content_hud` 的 17 個測試(含 GPU 繪製)用 GitHub 來源通過。和 egui 的差別:egui 用 crates.io 版本號,Axiom UI 沒發布到 crates.io,所以用 git + 固定 rev;升級時只改 rev。
- Codex 審查第 1 輪(`target/ui-m1/review/codex-m1-1.md`,1 P0、2 P1、3 P2),已修:
  - P0:被拿走的按下若沒有等到放開(在視窗外放開、失去焦點、遊戲鎖定滑鼠時又按下),下一次給遊戲的按下的放開會被疊層吞掉(RTS 拖曳選取卡住)。改成每次按下都重新決定歸屬;`UiHost::cancel`(送 `pointercancel`,不執行命令)在失去焦點與滑鼠鎖定時的按下時呼叫。
  - P1:DPI/大小改變後,命中區要等下一次成功繪製才更新。`App::ui_host_window` 在 `Resized`、`ScaleFactorChanged` 時立即重新排版。
  - P1:路由只在 `ui_host` 內測。新增 app 層測試 `the_axiom_ui_overlay_owns_its_clicks_and_hands_back_the_rest`(經 `App::ui_host_pointer`/`ui_host_window`,含滑鼠鎖定與失去焦點);拿掉這兩個 cancel 的突變都會讓它失敗。`window_event` 裡「先問疊層、拿走就 return」的順序要有 `ActiveEventLoop` 才能測,沒有自動化測試,由實機截圖覆蓋。`Resized` 的接線同樣只有 `UiHost` 層的測試(`a_new_scale_moves_the_hit_area_at_once`)。
  - P2:游標離開視窗時 hover 不消失 → `UiHost::leave`。
  - P2 轉 backlog:GPU 計時的 `Ui` 區段不含疊層;疊層後沒有讀回或查詢時仍 submit 一個空 encoder(M4 整理 render 尾端時一併處理)。
  - P2 記為 G-17:Axiom UI 每次繪製都重建 GPU buffer。
- Codex 審查第 2 輪(`codex-m1-2.md`,0 P0、3 P1、1 P2),已修。根因是第 1 輪用同一個旗標同時表示「放開歸誰」與「手勢還有效」,取消手勢就連帶把放開還給遊戲:
  - P1:按住讀數時 Alt+Tab 再回來放開,放開漏給 egui/遊戲(它們沒看過那個按下)。
  - P1:按住讀數時遊戲鎖定滑鼠(按 Enter 進入遊戲),放開仍會完成點擊。
  - P1:游標離開視窗後、移回之前的放開,會用最後的視窗內座標完成點擊。
  - 修法:`UiHost` 分成 `owns_release`(只有按下會改)與 `gesture`(取消只改這個)。`cancel` 送 `pointercancel`、保留放開歸屬;`leave` 也取消手勢;滑鼠鎖定時的按下改呼叫 `yield_press`(取消並把放開交出),鎖定時的放開先取消手勢。模組文件寫明規則。
  - P2:讀數用的是上限 0.1 s 的模擬步長,5 FPS 會顯示成 10 FPS。改成每 0.25 s 視窗以未設上限的實際幀時間平均(`UiHost::frame`)。
  - 實機:讀數顯示「FPS 8 · 132.0 ms」時,內容自己的計數顯示 32 FPS(`target/ui-m1/r2_steady2.png`)。以 `observe` 的 `metrics.frame` 獨立核對(`obs1.json`、`obs2.json`):兩次相隔約 5 秒只多了 34 幀,347 幀中 286 幀超過 16 ms,慢幀幾乎全花在等 swapchain(`render_present_acquire_wait` 約 245 ms;視窗在其他視窗後面,Windows 節流 Fifo present)。實際約 6–8 FPS,新讀數正確;舊的 `fps_smooth` 是每幀速率的指數平均、又有 0.1 s 上限,會高估。背景視窗的節流是環境現象,不是這次改動造成。
  - 測試:`ui_host` 13 個、app 層 1 個(加上鎖定中放開、失去焦點後放開、離開視窗後放開、之後正常點擊)。4 個突變(`yield_press` 不交出放開、`leave` 不取消、取消後放開仍完成、鎖定中放開不取消)都被測試抓到。
- Codex 審查第 3 輪(`codex-m1-3.md`,0 P0、3 P1),已修:
  - P1:按住讀數時遊戲鎖定滑鼠、又在放開前解除(Enter 再 Tab 開主控台),放開仍會完成點擊。`capture()` 在開始鎖定的那一刻呼叫 `App::ui_host_capture_started`(取消手勢、保留放開歸屬)。
  - P1:surface 取不到(timeout、重新設定)的幀也被算成一幀。拆成 `UiHost::elapse`(每幀加時間)與 `presented`(只有真的 present 的幀才計數)。
  - P1:2x 測試只看歸屬,沒驗證送給 Axiom UI 的座標。改成在 2x 位置完成點擊並確認讀數切換。
  - 3 個突變(拿掉鎖定開始時的取消、拿掉座標縮放、跳過的幀也計數)都被測試抓到。`capture()` 與 `presented()` 的呼叫點只在有視窗時執行,沒有自動化測試(與 `window_event` 的順序相同)。
- Codex 審查第 4 輪(`codex-m1-4.md`,0 P0、1 P1、2 P2),全部已修:
  - P1:觸控與筆的點擊(winit `Touch`)直接給 egui,點讀數沒反應還可能點到底下的 egui。`App::ui_host_touch` 用和滑鼠同一套規則,以手指 ID 記錄歸屬:從可互動元件開始的觸控整段都給疊層,取消的觸控不執行命令,其他手指照常給 egui/遊戲。
  - P2:放開遺失後,下一次按在別處時讀數仍顯示按下。每次按下先取消舊手勢;測試以 `session.engine.pressed` 確認。
  - P2:讀數的時間窗在一次很慢的 present 之前就結束。改成量兩次成功 present 之間的時間(`UiHost::presented(now)`),等待與沒有 present 的嘗試都算在它們所屬的窗。
  - 2 個突變(按下不取消舊手勢、取消的觸控不送 cancel)都被測試抓到。
- Codex 審查第 5 輪(`codex-m1-5.md`,1 P0、3 P1、1 P2),全部來自第 4 輪加上的觸控支援:觸控與滑鼠共用一個放開歸屬(P0:RTS 拖曳中觸碰讀數,滑鼠放開被吞)、Windows 同一次點擊同時送觸控與滑鼠事件、觸控在失去 capture 後沒有結束事件導致之後都點不到、觸控不受滑鼠鎖定限制、觸控結束後 hover 不消失。
  - 處理:移除觸控支援,觸控與筆照 M1 之前的方式給 egui 與遊戲。正確支援需要依輸入來源與接觸點分開記錄歸屬(多指標),屬於 M4 前的輸入分流設計(Pre-mortem 第 1 點),不是 M1 骨架的範圍。第 4 輪的觸控 P1 改列 backlog。
  - **已知限制(M1)**:疊層只接受滑鼠;用觸控或筆點讀數不會切換,事件照常送到底下的 egui/遊戲。app 層測試固定這個行為。
- Codex 審查第 6 輪(`codex-m1-6.md`,1 P0、2 P1、1 P2):
  - P0 不修,列 backlog:Linux X11 兩支獨立滑鼠時,一支的放開可能被另一支的按下吞掉。Phase 0 non-goals 只驗證 Windows;Windows 上多支滑鼠共用一個系統游標與合併後的按鍵狀態,不會發生。M4 的輸入分流若要支援多指標,再依 `DeviceId` 分開記錄。
  - P1:游標離開視窗後、再移入之前的按下,用的是離開前的舊座標。離開時清掉宿主記錄的座標(`ui_host_cursor`),之後的按下一律給 egui/遊戲,直到下一次移動。
  - P1:疊層還沒畫出來之前(第一次取得 surface 失敗)就能拿走點擊。`UiHost` 改成第一次成功 `render` 之後才判定命中(`drawn`)。
  - P2:進入滑鼠鎖定時 hover 留著,鎖定中的移動也會更新 hover。鎖定開始時改呼叫 `leave`,鎖定中的移動不轉送。
  - 2 個突變(拿掉「畫過才命中」、離開時不清座標)都被測試抓到。
- Codex 審查第 7 輪(`codex-m1-7.md`,1 P0、3 P1):
  - P0 已修:`Renderer::render` 加參數會讓既有呼叫端編譯失敗。保留原簽名,新增 `Renderer::render_with_overlay`(app 改呼叫它);CHANGELOG 改為「新增」。
  - **使用者決定(2026-12-19)**:審查第 1–7 輪每修一次就出現更少見的滑鼠邊界情況(第 7 輪有一個是第 6 輪的修正造成的),這些都屬於 M4 前 `ViewportHole` 輸入分流 spike 要重新設計的範圍。以下 3 個 P1 列入 M4 輸入分流 backlog,不在 M1 修;最後一輪審查不再回報這一類。
    - 游標回到同一個像素時 Windows 只送 `CursorEntered` 不送 `CursorMoved`,第 6 輪清掉的座標要到下一次移動才恢復,這次點擊會給底下的 egui/遊戲。
    - 滑鼠鎖定中視窗大小改變(Win+Up),解除鎖定後第一次點擊用的是鎖定前的座標。
    - DPI 改變後的那一幀若取不到 surface,新的命中區比畫面上的讀數大(`drawn` 仍是舊幀)。
  - M4 輸入分流 backlog(合併第 5–7 輪):依輸入來源與接觸點(`DeviceId`、觸控 ID)分開記錄歸屬、觸控與筆、游標位置在進出視窗與鎖定前後的更新、命中區與已 present 的畫面同步。
- Codex 審查第 8 輪(`codex-m1-8.md`,0 P0、1 P1、1 P2),已修:
  - P1:同一個 `UiHost` 換到另一個 GPU device 繪製會 panic(Axiom UI 只依 format 快取 GPU 資源,G-18)。app 裡 host 與 renderer 在同一處一起建立,不會發生;但 `UiHost` 是公開型別,改成記住 device,換 device 時回傳可復原的錯誤。沒有自動化測試(要兩個 GPU device)。
  - P2:左上角的版面測試會接受畫在畫面外的讀數。改成檢查整個矩形都在視窗內。
- Codex 審查第 9 輪(`codex-m1-9.md`,1 P0、1 P1),已修:
  - P0:開發者主控台(egui 視窗)拖到左上角時,讀數蓋住的主控台按鈕點不到,點擊會切換讀數。改成游標下若有 egui 視窗或 Area(非 Background 層;與 `camera_pointer_to_game` 同一條規則),按下與其放開都給 egui。讀數仍畫在 egui 之上,所以重疊時畫面上看到讀數、點到的卻是 egui;M1 接受,M4 統一兩邊的上下順序。
  - 第一版用 egui 的 hovered 集合判斷,單元測試過了,但實機發現連只感應 hover 的面板背景都算進去,讀數變成點不到。改用圖層判斷,並加上「背景面板下讀數仍可點」的測試(把舊規則放回去時這個測試會失敗)。
  - P1:`UiHost::render` 的寬高與 format 由呼叫端傳入,傳錯時 wgpu 的 scissor 驗證會 panic。改為從目標 texture 讀取,不能繪製的目標(沒有 RENDER_ATTACHMENT、多層或多重取樣)回傳錯誤。新增 GPU 測試:先大後小的目標都能畫、取樣用 texture 被拒;沒有 GPU 時跳過。
  - 實機(FPS Play,隔離 DB):點讀數顯示幀時間、再點收起(`target/ui-m1/r9_click1.png`、`r9_click2.png`)。測試工具注意:視窗在前景時,張貼的移動與按下之間若有延遲,真實游標的移動會插進來;第二次點擊若貼在同一個像素,winit 不送 `CursorMoved`(上面第 7 輪 backlog 第一項),所以第二次改點相鄰像素。
  - C 槽清出空間後,第 8 輪的完整閘門通過(1461/0/7,B1–B3、fixture 10/10);卡住的 vram 測試是 C 槽滿造成的。
- Codex 審查第 10 輪(`codex-m1-10.md`,0 P0、3 P1;都在第 9 輪新加的程式與測試),已修:
  - P1:HDR(`Rgba16Float`)等目標通過檢查後,Axiom UI 的備用 texture 固定上傳 4 個位元組而 panic(新缺口 G-19)。新增 `UiHost::draws_on(format)`,只接受 8-bit RGBA/BGRA;app 只在視窗 surface 屬於這幾種時建立讀數(renderer 優先選 sRGB surface,都在其中),不會每幀出錯。
  - P1:沒有測試檢查「畫過才能點」。GPU 測試改為:排版後、繪製前點讀數不被拿走;繪製後點擊會切換讀數。
  - P1:GPU 測試只看 draw call 數,清掉整個畫面也會過。目標先填已知顏色,繪製後讀回像素:讀數位置的顏色改變、其他位置保持原色(大、小兩個目標都檢查)。
  - 三項都做過 mutation 檢查(拿掉 `drawn = true`、拿掉 format 檢查、傳入清除色),都會讓測試失敗。
- Codex 審查第 11 輪(`codex-m1-11.md`,0 P0、3 P1),已修:
  - P1:有多個 mip level 的目標通過檢查後,Axiom UI 建立的預設 view 涵蓋所有層級,wgpu 拒絕當 render attachment 而 panic。改為要求 `mip_level_count() == 1`。
  - P1:第一次繪製因目標被拒而回傳錯誤時,host 仍記下了 device,之後換 device 的正常繪製會被拒。改為目標通過檢查後才綁定 device。
  - P1:GPU 測試沒有涵蓋 Windows 偏好的 `Bgra8UnormSrgb` surface。測試加上四種 format 的 `draws_on` 與 `Bgra8UnormSrgb` 的繪製與像素讀回;並用同一個 adapter 的第二個 device 補上第 8 輪 device 檢查的測試(拿掉檢查時 wgpu 會 panic)。
  - 四項 mutation(拿掉 mip 檢查、先綁 device 再檢查、拿掉 `Bgra8UnormSrgb`、拿掉 device 檢查)都會讓測試失敗。
- Codex 審查第 12 輪(`codex-m1-12.md`,0 P0、3 P1):
  - P1(未改,附量測):`resumed` 同步建立 session,Axiom UI 在建立時載入系統字型。本機量測(debug):`UiHost::fps_hud()` 3.2–7.0 ms、第一次排版 0.1–0.4 ms,在 16 ms 預算內,而且同一段啟動流程本來就同步建立 renderer 與 shader。Windows 不在 `C:\Windows` 時會改成掃描整個字型目錄,這條路徑沒有量測;記為 G-20,M2 起有多個 session 時再處理共用或背景載入。
  - P1(未改):沒有自動化測試檢查 renderer 的提交順序(畫讀數之後才複製 grab/截圖)。`Renderer` 需要真的視窗與 surface,和已接受的視窗接線一樣只能實機驗證;每一輪的實機截圖(`r9_click1.png` 等)都是經由 loopback 截圖取得,畫面裡有讀數也有底下的場景,證明順序正確。
  - P1(已修):較小目標只檢查 draw call 數;沒有多層與 MSAA 目標的測試。小目標改為讀回像素(讀數有畫、其他位置保持原色),並加上 2 層與 4× MSAA 目標必須回傳錯誤的測試(GPU 不支援 4× 時跳過 MSAA 這一項;本機有執行)。拿掉層數或取樣數檢查的 mutation 都會讓 wgpu panic、測試失敗。
- Codex 審查第 13 輪(`codex-m1-13.md`,0 P0、1 P1、1 P2):
  - P1(已修):GPU 測試沒有檢查畫出來的文字;讀數改成固定文字時測試仍會過。測試先送入一段 60 Hz 的 present 讓讀數有數字,點擊前後各畫一次(第二次畫在新的目標上),要求讀數範圍內的像素不同;把 `@hud.fps` 換成固定文字的 mutation 會讓測試失敗。
  - P2(backlog → M2):`two-cameras` 等世界在開發 Play 時,左上角讀數蓋住引擎狀態列的 `AXIOM / WORLD IR v2` 標籤。與已記錄的「讀數和內容 HUD 標題重疊」同一類,M2 把 HUD 移到 Axiom UI 時一起安排位置。
- Codex 審查第 14 輪(`codex-m1-14.md`,0 P0、1 P1、2 P2):
  - P1(已修):GPU 測試都用 1× 繪製,把 render 的縮放寫死成 1× 也會過。加上 2× 繪製,檢查超出 1× 範圍、但在 2× 讀數內的像素有畫到;寫死 1× 的 mutation 會讓測試失敗。
  - P2(backlog → M4):`render_with_overlay` 在讀數回傳錯誤(host 綁在另一個 device)時,egui 已提交但兩個 texture 釋放清單沒處理就返回。app 的 host 與 renderer 同一處建立,不會發生;M4 整理 overlay 錯誤處理時讓整幀照常收尾。
  - P2(已記錄):Vulkan 在取得 swapchain 之後若過期,wgpu 不回報 present 失敗,讀數仍算這一幀。`UiHost::presented` 的說明改為「計算已送出 present 的幀」。
- Codex 審查第 15 輪(`codex-m1-15.md`,0 P0、2 P1,都是測試缺口),已修:
  - 右鍵測試的游標不在讀數上;改成在讀數上按下並放開右鍵,兩半都不被拿走、讀數不切換。拿掉左鍵限制的 mutation 會讓測試失敗。
  - `Bgra8UnormSrgb` 只檢查讀數底色;改成也送入 present、點擊前後各畫一次並比較讀數範圍的像素(與 RGBA 相同)。
  - 第 10–15 輪的 P1 全部是新加測試的覆蓋缺口或少見的目標格式,沒有再找到讀數行為本身的錯誤。
- **M1 結案(使用者決定,2026-12-20)**:審查到第 15 輪為止。第 10–15 輪沒有 P0,P1 都是新加測試的缺口或少見的目標格式(都已修並做 mutation 檢查);完整閘門(1462/0/7、B1–B3、fixture 10/10)與實機點擊切換都通過。沒有一輪回報「零 P0/P1」;使用者選擇在此結案,不再追求。backlog:M2(讀數位置與內容 HUD/狀態列重疊)、M4(指標邊界情況、overlay 錯誤時的 egui texture 收尾、上下順序統一)。
- 新缺口:G-14(嵌入也帶進桌面平台依賴)、G-15(沒有不派送事件的命中查詢)、G-16(點過的按鈕保留焦點框)、G-17(每次繪製重建 GPU buffer)、G-18(GPU 資源不能換 device);G-5 已繞過。

### M2 內容 HUD(2026-12-20 – 12-22,審查前)

- 做法:`content_hud.rs` 的 `ContentHud` 把 `ui.document` 轉成 adapter 的文件(依內容快取),每幀組 snapshot,有變才 `lower_to_display_list`,在 egui 之後、FPS 讀數之前畫上去;點擊、滑桿、modal 的鍵盤焦點由宿主依 observation 的矩形判定,執行與 egui 相同的命令。只在沒有編輯器時使用(開發 Play、player、無視窗擷取);編輯器的 Game 分頁與 UI Editor 畫布仍是 egui(M4、UI Editor 批次)。prepare 失敗時退回 egui。
- 驗收:
  - A1:ADV 用滑鼠點到結局(`target/ui-m2/after/b1_*.png`,observe `ending: "rescue"`)。
  - A2:axiom-town 暫停頁 → 設定頁 → 拖曳總音量(observe `audio.master` 0.80 → 0.25 → 0.65)。
  - A3:ADV 存檔、選項、讀檔回到原節點;語系切換。
  - A4:`tests/content_hud_layout.rs` 對照 egui 的 `ui_layout`(7 個場景 × 兩種視窗 × 兩種縮放,根 panel 中心最多差 3.99%);比對規則與不比的部分見測試檔與 GAPS G-39、G-40。
  - A5:`scripts/m1-smoke-test.ps1`(含 M0)通過,截圖由 Axiom UI 畫。
- 決定:
  - effects 降級顯示最終狀態(使用者,2026-12-20,G-21);number roll 也不做(改 variables 會連條件一起變,G-21)。
  - region 寬度與換行排列:先降級並記錄(使用者,2026-12-22,G-40;RTS、street 的 HUD 難用)。
  - 使用者規則(2026-12-22):Axiom UI 做不到的先記錄在 GAPS、跳過,不在宿主模擬,等 Axiom UI 修好再回來做。規則之前完成的 G-34(隱藏空 panel)、G-38(開發列下方排版)繞法保留,標成「待 Axiom UI 後移除」。
- 量測(release,1280×720,`examples/content_hud_bench.rs`):宿主的 prepare 畫面沒變時 0.004 ms;Axiom UI 的 render 每幀 CPU 1.25–1.76 ms、約 2000–3300 次配置(egui 的 pass + tessellate 0.07–0.15 ms、171–476 次,不含 egui 的 GPU 上傳與繪製,階段不同,不能直接當倍數比),在 16 ms 預算內,細節見 G-17。
- 新缺口:G-21–G-41(其中 G-40、G-41 待 Axiom UI)。
- backlog:FPS 讀數蓋住開發列與 HUD 左上的標題,四個角落都已有 HUD,移到 M3 外掛 HUD 重做時統一安排;英文長句重疊(G-41)、RTS region(G-40)等 Axiom UI 修好後回來做。
- Codex 審查第 1 輪(`target/ui-m2/review/codex-m2-1.md`,7 P0、6 P1):
  - 已修:renderer 拒絕清單時退回 egui,不再結束遊戲(擷取時重拍一張);作者用了 `axiom.hud.` 開頭的 ID 時退回 egui,不會誤觸存檔;手把方向鍵與 A 可操作 modal 頁;右鍵、中鍵、滾輪落在 HUD 上時不再傳給遊戲;頁面關閉或暫停時取消滑桿拖曳,改變視窗大小時軌道跟著更新;定時的淡入淡出照引擎算出的進度畫;等待執行的點擊在執行前重新確認 HUD 仍允許;圖片依內容沿用 handle,只上傳有畫到的;補 2× 縮放的實際點擊測試。
  - 依使用者規則記錄、跳過:底部面板不能捲動(P0,G-50)、頁面內 panel 的重疊診斷(P1,G-51)。
  - 併入既有的 M4 輸入分流 backlog:命中區在 present 之前就更新(P1,M1 第 5–7 輪已列)、內容 HUD 畫在 egui console 之上但按下時 console 優先(P1,M1 結案時列的「上下順序統一」)。
  - 圖片第一次畫到時,整張的 alpha 轉換與上傳仍在主執行緒,沒有分幀;大圖的成本未量測。
- Codex 審查第 2 輪(`target/ui-m2/review/codex-m2-2.md`,1 P0、8 P1):
  - 已修:
    - P0:擷取幀退回 egui 時直接結束該幀,egui 的字型貼圖更新跟著遺失。改成照常畫完該幀、只把擷取延到下一幀。審查說的當機在本機用兩份內容都重現不了;丟失更新是讀碼確認的,修好後的 headless 擷取正常。
    - 排隊中的點擊記下所屬的世界,換世界後丟棄;每幀只執行一個,其餘下一幀重新確認。
    - 按下時不能用的按鈕不開始點擊;按住期間目標停用或改做別的事就取消。
    - 點擊只給最上層的 panel 或 region(與 egui 的 Area 相同),不再穿過去點到底下的按鈕。
    - 開發列高度改以視窗像素傳遞,egui 縮放(Ctrl +)時 HUD 不再和開發列重疊。
    - loopback 截圖遇到 HUD 畫不出來的那一幀時延到下一幀。需要真的 surface,沒有自動化測試,也沒有實機重現。
    - 熱重載改過的字型檔會換成新字型(G-54)。
    - 手把測試改走 `pad_menu_input` 的路由(`pad_menu_levels`)。
  - 不修,併入 M4 輸入分流 backlog:觸控(P1)。M1 第 5 輪已查明 Windows 觸控同時送出滑鼠事件,所以 HUD 仍收得到點擊;只送 `Touch`、不模擬滑鼠的平台點不到 HUD。未以觸控裝置實測。
- Codex 審查第 3 輪(`target/ui-m2/review/codex-m2-3.md`,0 P0、7 P1):
  - 已修:點擊以畫面上那份 HUD 所屬的世界為準(世界已換、畫面還沒換時的點擊丟棄);點滑桿的標籤不再改數值,只有軌道與滑塊可拖;發行版可用 Tab/Shift+Tab 選按鈕與選項、Enter/Space 執行、Esc 或點擊取消焦點(egui 原本就能用鍵盤選 ADV 選項);HUD 按住時退回 egui,放開仍不會傳給遊戲;手把測試實際從暫停頁開到設定頁。
  - 不修:同一個根 panel 內,後畫的子 panel 蓋住按鈕時按鈕仍可點。egui 的巢狀 panel 也在同一個 layer(`bound_ui.rs` 的 `panel_body`),行為相同。
  - 不修:headless 擷取遇到退回 egui 時,重拍的是下一個模擬步。取不到 surface 時的重拍原本就是這樣,`--smoke-frames` 不保證模擬步數。
  - 已知差異:滑桿不能用鍵盤調整(egui 可以),記在 G-26。
- Codex 審查第 4 輪(`target/ui-m2/review/codex-m2-4.md`,0 P0、6 P1、1 P2):
  - 已修:
    - HUD 用掉的按鍵與手把鍵不再給 egui,一個鍵不會同時觸發兩邊的按鈕。發行版暫停時 HUD 若有可選的按鈕,Tab 就到不了 egui 的「PAUSED · ESC」按鈕;Esc 或 Enter 仍可繼續遊戲。
    - 視窗取得焦點時 winit 合成的按鍵不觸發 HUD(與 egui-winit 相同)。
    - 排隊中的操作也記下所屬的內容版本,熱重載後丟棄。
    - 在 modal 頁之後開的非 modal 頁,畫在 modal 頁下方,不再蓋住它的按鈕。
    - 兩個 choices widget 顯示同一組選項時,Tab 能逐一走過。
    - P2:滑塊在軌道兩端超出的那一半也能拖。
  - 不修:按下後拖開再拖回,或按住很久才放開,在同一顆按鈕上放開仍算點擊。這是一般視窗按鈕的行為;egui 會因移動超過 6 點或超過 0.8 秒而不算點擊。列為已知差異。
- Codex 審查第 5 輪(`target/ui-m2/review/codex-m2-5.md`,0 P0、6 P1、1 P2):
  - 已修:
    - egui 或遊戲拿走一次點擊時,HUD 的鍵盤焦點一起取消。
    - 選項的焦點 ID 改成不會撞名(ID 可以含斜線)。
    - 排隊中的操作記下來源按鈕,執行前確認同一顆按鈕仍可用;連按兩次關閉不會連下面的頁一起關。
    - 長按 Enter/Space 只執行一次(egui 會隨按鍵重複執行);方向鍵與 Tab 仍可長按。
    - P2:滑塊的命中區改為跟著滑塊目前的位置,軌道旁的空白不再改數值(第 4 輪修正引入)。
  - 依使用者規則記錄、跳過:非 modal 頁的面板一律畫在底層 HUD 之上,不看 `z`(G-55)。
  - 不修:負位移的面板會蓋到開發列並拿走點擊。egui 相同:面板在 `Middle` 層、只限制在整個畫面內,開發列在 `Background` 層。
- Codex 審查第 6 輪(`target/ui-m2/review/codex-m2-6.md`,0 P0、5 P1、1 P2):
  - 已修:
    - 拖滑桿時滑鼠離開視窗再回來,拖曳繼續(只有視窗失去焦點或指標被遊戲鎖定才取消)。
    - 同一幀裡 egui 也有動作時(例如重開),HUD 的動作延到下一幀重新確認。這段接線在每幀流程裡,沒有自動化測試。
    - 「點 egui 按鈕後焦點取消」的測試改走 `ui_host_pointer`,點的是實際畫出的 egui 繼續按鈕。
  - 依使用者規則記錄、跳過:條件比較把整數轉成 `f64`,超過 2^53 會失準(G-56)。
  - 不修:
    - 開著兩個非 modal 頁時,連按兩次常駐的 `Close { page: None }` 按鈕會關掉兩頁。這就是該命令的意思(關最上層的頁),egui 相同。
    - P2:面板沒有內距時,滑塊在端點超出面板的那一小塊點不到。
- Codex 審查第 7 輪(`target/ui-m2/review/codex-m2-7.md`,0 P0、3 P1、2 P2):
  - 已修:
    - 拖著滑桿不動時,設定被別處改掉(例如 loopback 指令),放開會以舊值比較而不送出 `Slide`。現在每幀比對目前的設定值。
    - 測試缺口:「點 egui 按鈕後焦點取消」改成 egui 按鈕正好蓋在 HUD 的存檔按鈕上;「滑鼠離開視窗後繼續拖」改為檢查送出的數值。
  - P2 轉 backlog:
    - Num Lock 關閉時,數字鍵盤的方向鍵不能在 modal 頁移動焦點(HUD 看實體鍵,egui 看邏輯鍵)→ M4 輸入分流。
    - 全螢幕淡出蓋不到開發列(與 G-38 的安全區一起處理);焦點框畫在淡出之上 → M4。
- 升級 Axiom UI 到 `282369f`(tag `v0.10.0-m10c`,2026-12-23,使用者改好缺口之後):
  - `content_hud.rs` 改用 adapter 的功能:存讀檔列、預設提示、焦點與滑過外觀、暫停變灰、特效、進度條閃爍、底部面板捲動、安全區、真字型量測、`hit_targets`。規則之前留下的 G-34、G-38 繞法和宿主自畫的部分都拿掉。
  - 依賴改 `default-features = false`,不含 `rfd`、`arboard`(G-14)。
  - 量測(release,1280×720,閒置 3 次):`render` 每幀 CPU 1.25 / 1.76 ms → 0.13 / 0.08 ms(adv / axiom-town),配置 1999 / 3301 → 47 / 51 次;重新排版的 `prepare` 變慢,0.05 / 0.16 ms → 0.80 / 1.34 ms(G-61)。
  - 新缺口:G-58(粗體字折行,RTS 數字看不懂,必要)、G-59、G-60、G-61。
  - `writer_app` 測試輔助函式清掉舊的 `editor-prefs.json`:資料夾以行程編號命名,Windows 重用編號時會讀到舊版面設定,閘門因此失敗過一次(和 UI 無關)。
  - 沒有驗證:實機視窗的鍵盤、手把、右鍵、滾輪;淡出蓋住開發列的截圖;觸控。
- Codex 審查第 8 輪(`target/ui-m2/review/codex-m2-8.md`,2 P0、2 P1、1 P2):
  - 已修:
    - P0:視窗的 surface 不支援複製時,元件淡出會是 wgpu 驗證錯誤。改用 `encode_to_view`、不從目標複製。
    - P1:同時淡入與滑入的元件被切掉。同一個修正解決,有像素比對測試(G-63)。
    - P1:觸控板的滾動量沒有除以縮放比例,Ctrl/Shift + 滾輪也會捲動底部面板。現在與 egui 相同。
    - 查第一個 P0 時發現:最小化的視窗大小是 0,也會排版。現在保留原本的版面。
  - 依使用者規則記錄、跳過:P0,視窗很矮時 Axiom UI 的捲軸計算會 panic(G-62;ADV 低於 88 邏輯像素)。M2 結案前要等 Axiom UI 修好。
  - P2 轉 backlog:看不到的進度條(例如頁面已關)達到閃爍門檻時,HUD 仍每幀重新排版(約 1 ms,release)。
- Codex 審查第 9 輪(`target/ui-m2/review/codex-m2-9.md`,0 P0、5 P1):
  - 已修,都有測試:
    - 視窗取得焦點前就按住的 Ctrl/Shift 沒有算進去。改用系統回報的修飾鍵狀態。
    - compact 工具列(RESTART 等)在 modal 頁的遮罩下仍可點,會重開遊戲。現在點擊歸 modal 頁。
    - `Renderer::render_with_overlay` 改成 crate 內部函式,之後增減圖層不影響外部;它沒有進過任何發佈的 tag。
  - 不成立:「捲出底部面板的元件會吃掉面板上方的點擊」。adapter 不回報底部面板內的元件矩形,宿主的點擊範圍只有面板本身;補了測試。
  - 不成立:「最小化後重畫會用別的尺寸排版」。renderer 在大小為 0 時保留最小化前的尺寸,重排結果相同。
- 升級到 Axiom UI `dbfb6be`(tag `v0.10.0-m10d`,2026-12-23,使用者通知):
  - 驗收結果在 GAPS 各條目:G-26、G-58–G-62、G-64–G-66 解決;G-56 只讀碼;G-63 上游的修正引擎用不到。新缺口 G-67:存讀檔鈕量 13 px、畫 14 px,ADV 的「SAVE / 存檔」仍折行。
  - 宿主改動:底部面板在根 panel 之下(點擊判定同步);不再濾掉 modal 頁之後開的頁面;存讀檔列顯示暫停文字;Tab 走得到捲出範圍的選項並捲到它;左右鍵調整滑桿(按鍵移動焦點時也會停在滑桿,modal 頁一開始仍停在第一個按鈕)。
  - action HUD 的血條標籤拿掉明寫的寬度(G-64 的繞法)。
- Codex 審查第 10 輪(`target/ui-m3/codex-r10.md`,範圍 `1118805..ed6271b`,含 M3 第 1 片;1 P0、7 P1、1 P2):
  - 已修,都有測試:
    - 同一個世界重載後,等待中的外掛 HUD 點擊仍會執行。現在執行前重新排版,HUD 不見、隱藏或換了文件就丟掉。
    - 取消的按壓給出的命令會跟著下一次點擊執行。
    - 正式版玩家程式裡,Tab、Enter、Space 用不到外掛 HUD 的按鈕(egui 可以)。
    - 按住外掛按鈕時開了 modal 頁,放開仍會觸發。
    - 拖曳中的滑桿被捲出底部面板,數值會跳到最大。
    - 同一幀內按多次左右鍵只算一次。
  - 依使用者規則記錄:P0,很矮的 `ScrollView` 會 panic(G-68;目前沒有 HUD 使用)。P2,靜止時仍複製繪製清單(G-69)。
  - 不改:被根 panel 蓋住的底部面板選項,Tab 仍走得到。egui 也是如此,出貨內容沒有這種組合。
- Codex 審查第 11 輪(`target/ui-m3/codex-r11.md`,範圍 `1118805..9ea8630`;1 P0、6 P1),全部成立,已修,都有測試:
  - P0:畫過外掛 HUD 之後一個 HUD 都不剩時,Shift+Tab 會 panic(除錯版整數溢位)。
  - 同一個世界重載後只有按鈕隱藏、HUD 還在時,等待中的命令仍會執行。現在命令記住是哪個控制項給的,執行前確認它還在畫面上。
  - 換世界後,外掛 HUD 的鍵盤焦點留著。
  - 兩個外掛 HUD 之間,Shift+Tab 會繞回同一個 HUD。現在每次都看焦點是不是該方向的最後一個,不再記住第一個到過的按鈕。
  - 滑桿按鍵之間重新排版(例如改視窗大小)會少算步數。現在等待中的數值另外記著,命令跑完才回到設定值。自審補上:放開拖曳後同一幀再按方向鍵也算進去。
  - Tab 到捲出畫面的滑桿,左右鍵被吃掉但沒作用(`slider_step` 需要畫出來的軌道)。現在用內容裡的範圍與步進計算,規則與 adapter 相同。
  - 開發列(compact)的按鈕按住時開了 modal 頁,放開仍會觸發。頁面開著時整列停用。
- Codex 審查第 12 輪(`target/ui-m3/codex-r12.md`,範圍 `1118805..f69ca14`;0 P0、6 P1、1 P2):
  - 已修:
    - 同一幀內在兩個滑桿之間來回按鍵會少算步數。等待中的數值改為直接從待執行佇列讀,每個滑桿各算各的(鍵盤與手把)。
    - 等待中的外掛 HUD 命令,在換了世界之後仍會先問新世界的系統。現在先比對世界(沒有自動測試:只是判斷順序)。
    - 按下時給出的命令(`on press`)被記成放開處的控制項。現在一律屬於按下的那個。
    - 等待中的命令,控制項後來停用了仍會執行。現在執行前也確認它還能用。
    - HUD 或控制項隱藏後再出現,鍵盤焦點還在。隱藏時清掉。
  - 留到 M4:正式版玩家程式暫停時,Tab 只在 Axiom UI 的按鈕之間循環,到不了 egui 的「PAUSED · ESC」按鈕(egui HUD 時可以)。Esc 一定能繼續遊戲,所以功能沒有少;在兩套 UI 之間交接焦點不值得做,那個按鈕改用 Axiom UI 後就沒有這個問題。
  - 待辦(P2):暫停時每次 `prepare` 都配置一次狀態文字。
- Codex 審查第 13 輪(`target/ui-m3/codex-r13.md`,範圍 `1118805..de81a67`;0 P0、7 P1):
  - 已修,都有測試:
    - 滑鼠按住一顆外掛按鈕時用鍵盤執行另一顆,放開後滑鼠的點擊會不見。按壓與鍵盤現在各自記控制項。
    - 中心被蓋住的按鈕,停用後等待中的命令仍會執行。現在在當初按下的位置重新確認。
    - 同一個世界重載後,重載前的點擊仍會執行(系統可能已開新的一輪)。命令現在也記住版本。
    - 按住時有另一個 HUD 或內容 HUD 的面板出現在上面,放開仍會觸發。
    - modal 頁裡選項排在按鈕前面時,初始焦點在選項上。現在先選按鈕,和 egui 一樣。
  - 部分成立:`on press: emit` 在 Axiom UI 一律被拒(G-70,記錄後跳過)。引擎這邊修了出錯時按壓的歸屬;`app.rs` 裡那段歸屬判斷沒有自動測試。
  - 待辦:兩個滑桿綁同一個設定、同一幀內各按一次,只算一步。沒有出貨內容這樣做。
- Codex 審查第 14 輪(`target/ui-m3/codex-r14.md`,範圍 `1118805..f3b61a0`;0 P0、5 P1,其中 1 個現有內容會遇到):
  - 已修,有測試:按住 action HUD 的按鈕時重載同一個世界,放開仍會觸發。版本一變就取消按壓。
  - 待辦(現有內容都不會遇到,寫新的外掛 HUD 時再處理):
    - 中心被蓋住的按鈕,用鍵盤執行後、命令跑之前被停用,命令仍會執行。
    - 有 `-> 命令` 的容器,點到它裡面的子元件時記到的是子元件;容器之後停用,命令仍會執行。要 Axiom UI 在命令裡附上送出的元件。
    - 開發模式下,外掛按鈕與 FPS 讀數重疊時,在讀數上放開仍會觸發。
    - 處理式出錯時按壓的歸屬,缺少經過 `App::ui_host_pointer` 的測試。

- **M2 結案(使用者決定,2026-12-24)**:審查到第 14 輪為止。最後一輪沒有 P0,現有內容會遇到的 P1 都已修正;第 14 輪的修正沒有再送審。舊的 egui 執行檔 `target/ui-m2/before/` 已刪(只留截圖 `target/ui-m2/after/start-egui.png`)。沒有驗證的部分:鍵盤、手把、右鍵、滾輪、觸控在真的視窗裡操作。

### M3 外掛 HUD

使用者同意在 M2 結案前先開工(2026-12-23)。

- **介面**(`axiom_runtime::plugin_hud`):系統實作 `Hud` 並由 `RuntimeSystem::hud` 回傳。`document` 給 AUL、`update` 每幀寫入綁定的值並決定顯示與否、`action` 把文件的 `-> 命令` 對應到引擎的 `Action`。
  - 對決策 #3 的修正:介面不出現 Axiom UI 的型別,外掛 crate **不需要**依賴 `axiom-ui`。
  - `PluginHuds` 持有各系統的 session(共用一份字型)、版面、滑鼠分流與繪製;畫在內容 HUD 之下。點擊用 `UiSession::hit_test` 判斷,全部 HUD 錄進同一個 command encoder。
  - 畫不出來時整批退回 egui,與內容 HUD 相同。
- **範圍修正**:`LegacyHud` 到 M4 才刪除。編輯器的 Game 分頁仍由 egui 畫,M3 先刪的話那裡會沒有外掛 HUD。M3 期間每個外掛同時保留兩種 HUD。
- **第 1 片:action**(完成)。對照圖 `target/ui-m3/action-egui.png`、`action-axiom.png`。
  - 量測(release,1280×720,3 次):`prepare` 畫面沒變時 0.002 ms、0 次配置;每幀重新排版 0.83–0.84 ms、4235 次配置;`render` 每幀 CPU 0.08–0.11 ms、67 次配置;第一次 `prepare`(載入字型、建 session)7.1–8.5 ms。
- **跟著世界物件走的標記**(nameplate、RTS 血條與小地圖、FPS 準星與敵人血條、showcase 的展台標籤):數量每幀在變,AUL 加狀態不適合。
  - 決定(2026-12-24):`Hud` 多一個每幀呼叫的 `paint(state, view, painter)`;`axiom_runtime::marks::Painter` 提供矩形、外框、圓、線、文字、主題外框圖,座標是邏輯像素,不露出後端型別。`document` 改成可以不給(只畫標記的 HUD)。
  - 所有系統的標記畫在同一份 display list,在所有 HUD 文件之下,不接收輸入。需要點擊的部分(小地圖、展台標籤)到 RTS、showcase 那片再決定。
  - 畫不出來的標記(空的、NaN)直接略過:一個壞指令會讓 Axiom UI 拒絕整份清單,全部 HUD 就會退回 egui。
  - 內容 HUD 與外掛 HUD 共用一份 `FontSystem`:名牌可以用內容的字型,字型檔也只載入一次。
  - 沒選的做法:另開一個 `RuntimeSystem` 介面(FPS、RTS 同時需要文件與標記,會多一套開關規則);每個標記一個 AUL 節點(數量變動就要重建文件)。
- **第 2 片:標記介面 + nameplate**(完成,2026-12-24)。對照圖 `target/ui-m3/s2-town-egui.png`、`s2-axiom-town.png`:位置、字型、外框、陰影、淡出一致。
  - 量測(debug,1280×720,`content_hud_bench` 的 `town_marks`,一次):畫 axiom-town 的名牌每幀 0.03 ms、53 次配置;連同送 GPU 0.12 ms、101 次配置。配置來自文字指令自帶的 `String`(字型名與內容)。
- **升級到 Axiom UI `c2595a0`**(tag `v0.10.0-m10e`,2026-12-24,使用者通知):G-67、G-68、G-69、G-70 驗收通過(見 GAPS)。外掛 HUD 現在可以用 `ScrollView` 和 `on press: emit`。
- **第 3 片:FPS**(完成,2026-12-24)。`Hud::menu`:HUD 自己負責開始、暫停、結束時,宿主不畫開發列與暫停按鈕。`HudView::console`:主控台開著時 FPS 的選單讓位。對照圖 `s4-fps.png`/`s3oldmenu-fps.png`、`s4--start-fps.png`/`s3oldplay-fps.png`。
  - 與 egui 版不同:左上角少了 FPS 數字(宿主的讀數已有);選單少了品牌下的分隔線與右上角「RUST / WGPU / NO BEVY」;主控台改用通用的那一個,沒有「12 SENTINELS」「SLOW AI」「POWER RIFLE」三個預設按鈕。
- **第 4 片:rhythm**(完成,2026-12-24)。拍點標記用綁定的 `x` 移動,取整像素,沒跨像素就不重新排版。對照圖 `s4dance.png`/`s4olddance.png`。
- **第 5 片:展場與 RTS**(完成,2026-12-24)。
  - **滑鼠區域**:`Hud::areas` 列出的元件把滑鼠直接交給 `Hud::area`(拖曳、點擊、雙擊、滾輪;左中右鍵)。兩個用途:展場的 3D 視窗、RTS 小地圖。事件在兩幀之間累加,一幀最多一個拖曳與一個滾輪事件。
  - **滑桿**:寫成 `Slider #name <-> name -> name`,值跟著命令(`HudCommand::value`)。因此 `Hud::action` 改收 `(&RuntimeState, &HudCommand)`。
  - **`Hud::frame`**:每幀問一次「這個 HUD 自己要做什麼」,取代 egui 版 `draw_ui` 每幀回傳動作的能力。目前只有展場用(3D 畫面讓出面板的位置、自動環繞)。
  - 展場換展台就重建文件:滑桿從新展台的值開始(見 G-75),目錄捲到目前展台。
  - 對照圖:`s5-show.png`、`s5b-st.png`(egui 版 `s5-show-old.png`、`s5-st-old.png`);`s5-rts.png`、`s5b-rts.png`(egui 版同名加 `-old`)。
  - 量測(debug,1280×720,`content_hud_bench`,300 幀,一次):RTS 畫標記每幀 0.057 ms、2 次配置,連同送 GPU 0.147 ms;展場 0.139 ms、222 次配置,連同送 GPU 0.42 ms;展場換展台(重建文件)平均 8.27 ms、p95 9.03 ms。
  - 記錄並跳過(使用者指示):G-72 到 G-76。滑鼠在 3D 區上的游標圖示(拖曳、手指)也沒有做,留到 M4 與編輯器的游標一起處理。
- **Codex 第 15 輪**(`f3b61a0..05f3a59`,0 P0、10 P1):修 9 條,1 條轉 backlog。
  - 已修:右鍵、中鍵按下後手勢被取消,放開仍屬於 HUD;換展台或重建文件時,進行中的拖曳與排隊的事件作廢;縮放改變時取消按壓;在區域外放開不算點擊;FPS 選單按 Enter 不再同時讓宿主繼續遊戲;內容修訂後展場的文字會更新(`HudValues::revised`),目錄捲動位置不變;3D 視窗在換站的同一幀就讓出位置;滾輪先問 HUD,HUD 收了 egui 就收不到;同一幀內交錯的拖曳與滾輪各合併成一個。
  - backlog(P1):展場滑桿不能用鍵盤方向鍵調整。左右鍵同時是換站鍵,egui 版也要先用 Tab 移到滑桿才行。
  - 未自動測試:Enter 那一條(`window_event` 需要真的事件迴圈)。
- **M4 第 1 步:Game 分頁的 HUD 改由 Axiom UI 畫**(完成,2026-12-24)。R5 spike 的結論:不需要 `ViewportHole`。
  - HUD 有自己的位置(`app::HudPlace`:原點、大小、縮放)。滑鼠先換算成區內座標再交給 HUD;繪製用 `UiViewport` 的 `origin_px` 加 `scissor_px`(`size_px` 必須是整個目標的大小)。
  - 畫在遊戲的 egui 之後、編輯器的 egui 之前,所以編輯器的選單與視窗蓋得住 HUD。
  - 點 HUD 也算點遊戲區:放開時鍵盤交給遊戲。分頁隱藏或停止 Play 時,HUD 不畫也不收輸入。
  - 對照圖:`t-rts-new.png`/`t-rts-old.png`、`t-atlas.png`、`t-town.png`。
- **M4 第 2 步:刪除 `LegacyHud`**(完成,2026-12-24)。五個外掛與 nameplate 的 egui HUD、外掛對 egui 的依賴都已移除(約 1,300 行);`tests/ui_boundary.rs` 檢查外掛不再依賴 UI 後端。
  - 外掛 HUD 畫不出來時改畫通用的開始／暫停列(之前退回 egui 版 HUD)。
  - `tests/effects.rs` 三個操作 egui HUD 的測試移除,它們的保證改由 `plugin_hud.rs` 的測試負責:拖曳總覽地圖只平移、不進展台;拖著滑桿時來了新修訂就取消拖曳,不送出編輯(egui 版是送出後被 `expected_rev` 擋下)。
- 新缺口:G-64(自動寬度的 `Text` 折行,必要)、G-65、G-66。
- **M4 第 3 步:選單列、工具列、狀態列改由 Axiom UI 畫**(完成,2026-12-24)。`editor/bars.rs` 的 `Bars`:一個 session,畫在每幀最後、編輯器的 egui 之上。
  - egui 的畫面範圍縮成三條之間的空間(`Bars::middle`),所以 egui 的視窗與彈出層不會跑到它們底下;三條自己的選單可以開在面板之上。
  - 滑鼠分流(`bars::Route`):在列上時 egui 也看得到事件(按下會結束欄位編輯、關閉彈出層,和以前一樣);在開著的選單上時,底下什麼都收不到。Esc、失去焦點、按在面板上、Play Maximized 都會關閉選單。
  - 按鈕與選單給出 `BarRun`,在編輯器下一幀的最後執行,欄位的編輯先送出。
  - 長選單分成子選單(G-78):Object 的「Create」「Physics and Navigation」「Tween」「Behavior and Graphs」,View 的「Direction」「Camera Bookmarks」,World 的「World Structure」「UI …」,Window 的「Authoring Panels」「UI Editor」「Console, Trace and Profiler」「Layouts」。
  - 沒選的做法:三條各一個 session(多兩次繪製與命中判定);讓 egui 保留整個視窗、只把上下留白(egui 的彈出層會畫到列的底下)。
  - 量測(debug,1920×1080,200 次,`measure_bars_frame_cost`,中位數／p95):沒有變化時 `prepare` 0.032／0.038 ms;即時數字(最多每 0.1 秒更新一次)1.86／2.28 ms;連同送 GPU 0.13／0.21 ms 與 3.00／3.57 ms。
  - 與 egui 版不同:沒有標誌(G-80)、下拉按鈕沒有箭頭(G-81)、停用的選單項目不顯示原因(G-77)、狀態列沒有分隔線。對照圖 `barsnew2.png`/`barsold.png`。
- **Codex 第 16 輪**(`05f3a59..37f52c4`,0 P0、6 P1、1 P2):6 條 P1 全修。
  - 按住 HUD 時失去焦點,放開不再把鍵盤交給遊戲;Game 分頁拿到鍵盤後,Tab 與 Enter 可以操作 HUD 的按鈕(內容 HUD 也是);按住時上面出現編輯器的彈出視窗,放開不再算點擊(滑桿仍保留拖到的值);Game 分頁位置改變時取消進行中的拖曳與排隊的事件;內容 HUD 同一幀打開 modal 時,排隊的小地圖命令作廢;點展台進入時,3D 視窗在同一幀讓出面板的位置。
  - P2(停止 Play 時多一次 submit):不再適用。編輯器每幀都要畫三條列,本來就需要這次 submit。
- **M4 的 dock:記錄並跳過**(2026-12-24)。Axiom UI 的 `Dock` 沒有浮動視窗(G-82),分頁不能有標題與圖示、放不下的到不了(G-83);換過去會少掉現有功能。`egui_dock` 留到這兩項補上。後面的面板批次不受影響:每個面板畫在自己分頁的內容區,與 Game 分頁的 HUD 相同。
- **M4b:面板的框架與 Console**(完成,2026-12-24)。
  - `editor/panel.rs`:一個面板是一個 session,畫進自己的貼圖,由 egui 分頁當圖片顯示。egui 的浮動視窗與彈出視窗因此照原本的順序蓋在上面或下面,內容沒變的面板不重畫。所有面板共用一個繪製器與字型;看不到的面板不留貼圖。輸入在 dock 還是 egui 的期間經由 egui 進來(焦點、遮擋、剪貼簿、輸入法)。
  - `editor/rows.rs`:虛擬清單,只寫畫面上的列;捲動時沿用已排好的列。逐列的圖示、顏色、標籤、提示與點選(同一列按下並放開才算)。
  - 面板的選單由視窗層的 `Bars::open_panel_menu` 開,不受面板大小限制(G-84)。
  - 畫布元件的共用基礎就是 `Spec::widgets`(自訂 `WidgetPaintProvider` 加共用狀態);還沒有畫布用到它,由 M7 驗證。
  - 量測(debug、依賴 opt-level 2,1920×1080 整面清單,200 幀中位數/p95):4,000 列不動 0.003/0.004 ms;每幀捲動的排版 0.087/0.318 ms,加上繪製 2.435/2.877 ms。驗收的 2 ms 在「不動」與「排版」達成,**整面 1080p 每幀捲動含繪製沒有達成**(G-87)。改寫前的 release 數字(沒有沿用列):排版 2.247/2.714 ms、含繪製 4.370/8.159 ms(當時機器同時在編譯)。改寫後的 release 沒有量。
  - 與 egui 版不同:來源按鈕的箭頭在左邊(G-81)、組字中的文字不顯示(G-85)。
  - 變異測試 9 個:6 個被抓到;1 個是多餘的程式碼(刪除)、1 個等價、1 個是缺口(在別列放開也算點選),已修並加測試。
- **Codex 第 17 輪**(`37f52c4..b3bea7a`,0 P0、9 P1、1 P2):全部修正。
  - 面板的文字欄有焦點時,快捷鍵與剪貼簿不再同時給編輯器(`panel::typing`;原本在篩選欄按 Delete 會刪掉選取的物件)。
  - 同一幀內「點欄位再輸入」不掉字;按住時有視窗蓋上來,放開不算點擊;面板隱藏或視窗失去焦點時,放掉拖曳與按鍵。
  - 清單的點選認列的 ID(`Row::id`)而不是位置,以最後畫出來的捲動位置判定,左右鍵各自記錄。
  - 面板的選單(`PanelMenu`)開著時跟著編輯器更新,面板不見就關閉。
  - 工具列可以用 Tab、Enter、Space 操作:沒有東西有焦點時 Tab 先進工具列,走完再到 egui 的面板。選單沒有鍵盤操作(G-88)。從 egui 面板按 Shift+Tab 回不到工具列,要先按 Esc 放掉焦點。
- **M9 的四個面板:Event Trace、Profiler、Build Game、Assets**(完成,2026-12-24,子代理做、主線審查後合併,`45d380b`)。
  - 縮圖是面板繪製器的貼圖(`panel::Images`),淘汰時釋放。圖塊格(`rows/grid.rs`)與欄位分隔線是引擎自己的元件(G-101、G-102),Axiom UI 補上後換掉。
  - 仍是 egui:Build 視窗的外框(G-82)、從 Assets 拖放到 Scene 與 Inspector(等那兩個面板換過去)。
  - 與 egui 版不同:停用的「New…」項目不說明原因(G-77)、大小滑桿顯示數字(G-74)、沒有放大鏡圖示(G-80)、圖塊與清單列不能用 Tab 到達。
  - GPU 測試共用一個 `wgpu::Instance`:之前偶發的 `c0000005` 很可能是各測試自己建立又釋放造成的(重跑十多次沒有再發生;沒有堆疊可以證明)。
- **Codex 第 18 輪**(`b3bea7a..45d380b`,1 P0、7 P1、1 P2):P0 與 P1 全修。
  - P0:revision 移除素材的同一幀放開滑鼠,拿舊清單的索引查新清單而 panic。改用素材 ID 查目前的清單。
  - 同一幀內點文字欄再按鍵或貼上,不再觸發編輯器的快捷鍵;Apply 等按鈕只對畫出來時的素材有效;沒有被面板接走的選單點選作廢;按下的位置與當時的遮擋決定按壓歸誰(快速拖出面板);面板一次只接受一個按鍵的按壓(G-89);使用者把 Tab 設成快捷鍵時優先於工具列;換 GPU 裝置的那一幀不畫面板。
  - backlog(P2):Assets 閒置時每幀仍走訪一次資料夾樹,並為暫時的 `AssetBrowser` 配置幾個 `Arc`。
- **M6–M8 的畫布類面板:Graphs、Animation、補間時間軸、VFX、Shader、UI Editor**(部分完成,2026-12-24,子代理做、主線審查後合併,`1fe4e12`)。
  - 共用的畫布元件 `editor/canvas.rs`:平移、縮放、捕捉中的拖曳、命中判定。Graphs、Animation、補間時間軸整個換完;VFX 的清單、曲線、漸層,Shader 卡片的標題列,UI Editor 的工具列也換完。
  - 記錄並跳過、仍是 egui:VFX 的數字、顏色與滑桿欄位(G-75)、Shader 的程式碼區(G-122)、UI Editor 的畫布與表單(G-123)。
  - 與 egui 版不同:斜線與圓有鋸齒(G-120)、少了幾個小圖示(G-80)、VFX 的數字與顏色欄位移到增減按鈕的下一列、過長的 shader 名稱折行而不是截斷。
- **升級到 Axiom UI `v0.11.0-m11b`:擋住**(2026-12-24)。`set_state` 改了影響版面的綁定值後不重新排版(G-90),12 個測試失敗;引擎留在 `c2595a0`,等 Axiom UI 修好再升級與驗收。 已由 `v0.11.0-m11c` 解決,見下。
- **Codex 第 19 輪**(`45d380b..1fe4e12`,1 P0、8 P1):全部修正,每條都有測試。
  - P0:補間時間軸的 Remove clip 可能刪掉另一個片段。原因是按鈕作用在「放開時的對象」。改成面板層級的保證:`Panel::about`／`Panel::drew` 說明按鈕作用的對象與畫面上顯示的對象,兩者不同(或與按下時不同)時,那個命令作廢。補間、VFX、Shader、Animation、Graphs、Assets、Hierarchy 都用它。
  - 補間:片段內容改變時取消進行中的 key 拖曳;選單只對打開它時的片段有效;同一批事件中,切換片段之前的按鈕仍屬於原片段。
  - VFX 清單認發射器的 ID,不認位置。面板在這一幀被隱藏時,排隊的選單點選作廢。放開時正下方有視窗,就算指標同一幀又移開也不算點擊。同一幀內「先按快捷鍵、再點文字欄」時快捷鍵照常執行。按住超過 0.8 秒不算點擊(與 egui 相同),也不算雙擊的一半。
  - 變異測試 21 個:16 個被抓到;1 個是多餘的一行(刪除);1 個補測試;3 個接受(目前沒有按鍵會送出需要對象的命令;拖到自己那一列不畫標記;同一幀換 revision 時只影響收合箭頭)。
- **M5 第 1 步:Hierarchy**(完成,2026-12-24)。`editor/hierarchy_panel.rs`。
  - 列的眼睛、鎖、收合箭頭、多選、拖放(前、後、之內、拖到計數列變成根)、就地改名、場景的建立/啟用/刪除、場景篩選與搜尋都換過來。放不下的工具列按鈕在「…」選單裡。沒有變化時不重建也不重畫。
  - 與 egui 版不同:選單項目沒有圖示;停用的項目不說明原因(G-77);選單與列不能用鍵盤操作(G-88);場景的建立與刪除確認在面板裡,不是跳出視窗。
  - 仍經由 egui:拖曳的內容(Scene 與 Inspector 還要接收)。
  - 圖:`target/ui-m3/hnew-hierarchy.png`。沒有在真正的視窗裡用滑鼠試過,也沒有量效能。
- **Codex 第 20 輪**(`2eb1f20..ac9890f`,3 P0、7 P1、1 P2):修 2 條 P0 與全部 P1。
  - 不改(P0 之一):選單上按住一項、移到另一項放開,執行放開的那一項。這是作業系統選單的一般行為,也是 Axiom UI 選單的設計;刪除可以復原。
  - 選單或工具列排隊的 `edit.*`／`object.*` 命令,選取在執行前變了就作廢(`Editor::queue_runs`)。補間:同一批事件中先按 Record key 再點另一個片段的分頁,key 記進原片段;還沒開始拖的 key 在片段被改掉時也放掉。
  - 按鈕要按下時、畫面上、現在三者的對象都相同才算;與選取無關的按鈕(場景篩選等)不受影響(`Panel::take_late`)。
  - 清單的每次點選有自己的位置,按下與放開要在列的同一部分(`rows::Click`)。拖放以左鍵放開的那個事件的位置為準。同一批事件中離開文字欄之後的快捷鍵屬於編輯器。同一批內的兩次點擊也會扣掉按太久的那一次。
  - P2:只在要捲動時才找選取的列;工具列提示字串每幀重做留在 backlog。
  - 變異測試 12 個,全部被抓到(其中 1 個補了測試後)。
- **M9 的六個清單分頁:Changes、Proposals、History、Scenarios、Problems、AI/Protocol**(完成,2026-12-24)。`editor/dock_lists.rs`,共用 `Rows`;`rows::Cell::Button` 是列尾的按鈕。內容沒變就不重建也不重畫。
  - 與 egui 版不同:每筆一行,放不下的截斷,完整內容在提示裡(egui 版會折行);History 的 Restore、Scenarios 的 Run 在列尾;多一欄時間。
  - 圖:`target/ui-m3/l-history.png`、`l-proposals.png`、`l-problems.png`、`l-scenarios.png`、`l-agent.png`。
  - 剩下還是 egui 的分頁:Inspector、World、Input Map、VFX/Shader/UI Editor 的欄位部分、Scene 與 Game 的工具列;加上對話框(options、commands 的視窗、merge、Build 的外框)與 dock 本身。
- **Codex 第 21 輪**(`ac9890f..76845b1`,8 P1、1 P2):P1 全修,每條都有測試。
  - 補間:切換片段一律在下一幀開頭生效(`TweenUi::switch`),查事件之前;事件旁的 `×` 認綁定本身,不認位置。原本切換後事件標籤可能是前一個片段的。
  - 清單:按下時就記住是不是在按鈕上、列有多寬(`rows::Click`);列尾的按鈕先留位置,長文字截短;Restore、Run、Declare 在這一幀的清單更新後才查,被擋住或列已不在就不執行。拖放的位置跟著那一次拖曳(`rows::Drag`)。
  - 鍵盤:面板按住一個鍵時,同一面板的另一個按壓不改變鍵盤歸屬;在面板外按下後,同一批事件裡接著打的字不再進面板的欄位。
  - 作用於選取的命令改成明列(`commands::SELECTION_COMMANDS`;Paste 不在內,Copy Context 在內),每個排隊的命令記自己的選取。畫布:按太久的判斷跟著那一次點擊。
  - P2:每個清單分頁每幀只移出自己的狀態;Scenarios 閒置時仍會雜湊已有的結果,留在 backlog。
  - 變異測試 13 個:11 個被抓到,1 個補測試後抓到,1 個等價(畫布的索引)。
- **M9 的 Localization**(完成,2026-12-25)。`editor/localization.rs`。篩選、只看缺漏、新增與移除 key/locale、就地改字(Enter、Tab、點別處提交;Esc 放棄)都換過來;內容沒變就不重建也不重畫。
  - 與 egui 版不同:欄位放不下的 locale 用 `<`/`>` 翻頁,不是左右捲動;移除 key 的按鈕只在指標所在的列出現;正在編輯的格子被捲走或篩掉時會提交;停用按鈕的提示是原因。
  - 圖:`target/ui-m3/l-localization.png`、`l-localization-paged.png`(離屏)。
  - Input Map 還是 egui:它的 deadzone 是可拖曳的數字欄(G-75),等 Axiom UI 升級。
- **Codex 第 22 輪**(`76845b1..a469e3a`,2 P0、6 P1、1 P2):全修,每條都有測試。
  - P0:同一幀內提交格子又新增 key(或增刪 locale)時,後一筆會用舊文件蓋掉前一筆。每一幀的編輯改成依序套用在同一份文件上,合成一次寫入;其中一筆被拒絕時其他筆照寫。
  - P0:點開格子後馬上按 Delete,會刪掉場景裡選取的物件。面板給出鍵盤焦點的當下就標記「正在打字」;會開啟文字欄的列(`Rows::fields`)也算點在文字欄上。
  - 已有焦點的面板文字欄,同一批事件裡在欄外按下之後的按鍵是快捷鍵(`Panels::typed_after_a_press`)。
  - 列的點擊在工具列的動作之前解讀,而且按下與放開時的欄位配置要相同(`Rows::shape`)。取得焦點時清掉欄位的復原紀錄(G-92)。滾輪在編輯中的格子上也會捲動清單(G-93),捲出去的格子會被裁切。分頁很窄時 key 欄縮小,至少看得到一個 locale。
  - 補間:畫面還是前一個片段時點分頁也算數。P2:Changes 與 AI/Protocol 不再累積點擊。
  - 變異測試 11 個:10 個被抓到,1 個(窄分頁的 key 欄)收緊測試後抓到。
- **Scene 與 Game 分頁的工具列**(完成,2026-12-25)。`editor/view_bars.rs`。egui 的 `pill`、`pill_group`、`look_toolbar` 刪除。
  - 與 egui 版不同:選單項目沒有提示(G-77);存取視角的命令在兩個子選單裡;顯示模式選單少了「沒有線框模式」的說明。
  - 仍是 egui:吸附間距的彈出視窗(三個可拖曳的數字,G-75)、畫面上的 FPS 與 Frame/Fullscreen 按鈕。
  - 圖:`target/ui-m3/l-scene-bar.png`、`l-game-bar.png`、`l-localization-narrow.png`(離屏)。
  - World(8 條滑桿)與 Input Map(deadzone)因 G-75 跳過,和 Inspector 一起等 Axiom UI 升級。
- **Codex 第 23 輪**(`a469e3a..08a3412`,0 P0、9 P1、1 P2):修 7 條 P1 與 P2,2 條 P1 不改。
  - Game 工具列:先套用選單選的攝影機,再處理按鈕;世界改變時攝影機選單關閉。
  - 分頁縮到清單沒有高度時,面板不再停用到重開(G-94)。掃描 15 個分頁的各種大小,Assets 原本也有同樣的問題。
  - 點開 Localization 的格子後,同一幀貼上或打的字會進到格子裡(`Panel::early`)。同一幀多筆編輯只複製 `ui.document`,不複製整個世界。
  - 補間:同一幀的 revision 移除的片段不會被選到。補 AI/Protocol 清單的測試。閒置時不再每幀配置面板清單。
  - 不改:從 Scene 選單選了 Save view 之後分頁才關閉,書籤仍會存(使用者選的時候分頁還在,同一個命令在選單列也有,只是檢視狀態)。同一幀內在列與工具列各點一次時,列的先處理(要在一幀內完成兩次點擊;結果可以復原)。
- **對話框:命令面板、Save Layout As、快捷鍵清單、merge**(完成,2026-12-25)。`editor/dialogs.rs`、`editor/merge.rs`。視窗外框仍是 egui(G-82)。
  - 與 egui 版不同:快捷鍵與 merge 視窗不能改大小;merge 的值放不下時截短,提示是欄位的完整路徑;按鈕靠左。命令面板點到停用的命令後鍵盤仍留在輸入欄。
  - merge 的按鈕只對按下時的那份清單有效(Cancel 除外)。
  - 仍是 egui:Preferences(三個可拖曳的數字,G-75)、建立物件的 options 對話框(下一步)。
  - 圖:`target/ui-m3/l-palette.png`、`l-shortcuts.png`、`l-save-layout.png`、`l-merge.png`(離屏)。
- **Codex 第 24 輪**(`08a3412..325a00d`,0 P0、8 P1):修 6 條,1 條不改,1 條記成缺口。
  - 沒有畫面的面板(G-94)不再接受點擊與鍵盤。
  - Localization:點開一格後貼上、同一幀又點另一格,貼上的字不會跑到後一格;點開後貼上並按 Enter 會提交。
  - merge:每份清單有自己的編號,取消後重開也不會重複;按下與放開之間視窗變寬時不改選擇。
  - 命令面板:按下時不能用的命令,放開時變成可用也不執行;點到停用的命令後同一幀貼上的字進查詢欄。
  - 不改:攝影機選單選好之後世界才換掉。選的是固定 ID,新世界有同一個 ID 就是使用者選的那一台;沒有就照常報錯。
  - 缺口:`Input` 不能用滑鼠拖曳選字(G-95)。
- **建立物件的選項對話框**(完成,2026-12-25)。`editor/options.rs`。17 個命令共用一份 10 列的文件。視窗外框仍是 egui(G-82)。
  - 與 egui 版不同:沒有宣告的事件時選單寫 `(none)`;第一欄是下拉選單時,鍵盤不停在它上面(按 Tab 可到);下拉選單開著或焦點在控制項上時,Enter 是給它的,不會建立。
  - 圖:`target/ui-m3/l-options-tween.png`、`l-options-camera.png`、`l-options-audio.png`、`l-options-none.png`(離屏)。
  - 自審找到 `325a00d` 的一個錯:面板縮到沒有畫面、再回到原本的大小時,不會再出現(G-94 的繞法不完整)。已修,有測試。
  - 變異測試 18 個:12 個第一次就被抓到,4 個補測試後抓到,2 個是多餘的一行(刪除)。
- **Scene 畫面的右鍵選單**(完成,2026-12-25)。`viewport.rs` 的 `scene_menu`:改用面板的選單(`PanelMenu`),和 Hierarchy 的列選單同一套。選取改變或 Scene 分頁不在時關閉。與 egui 版不同:停用的項目沒有原因提示(G-77)。
- **不受缺口阻擋的部分都換完了**(2026-12-25 盤點)。剩下的 egui 與各自等的缺口:
  - G-75(數字欄可拖曳、滑桿):Inspector 與它的表單(`form.rs`,Graphs 與 Animator 的右欄、Resource、Material 也用它)、World、Input Map、Preferences、吸附間距、VFX/Shader/UI Editor 的欄位;升級本身等 G-90。
  - G-84(提示框畫不出面板):Scene 右下角的 Frame/Fullscreen 按鈕(面板只有 66 px 寬,貼著視窗底邊)。
  - G-82、G-83:dock 與所有對話框的視窗外框、Graphs 的 live 視窗。
  - 3D 畫面上的線、把手、標籤與 FPS 用 egui 的 painter 畫,和 dock 一起在 M4 收尾時換。
- **Codex 第 25 輪**(`325a00d..fe55458`,0 P0、7 P1、1 P2):修 6 條 P1,1 條不改,P2 進 backlog。
  - 選項對話框:從選單選了一項之後 Enter 又能建立(原本要再點一次);egui 的選單開著時 Enter 不會建立;選了一項、下一幀之前就按 Create,用的是剛選的值;選單開著時內容跟著世界更新,已經不在的不能選。
  - 面板畫不出來時放掉按住的鍵;回來之後放開不算點擊。
  - merge 與命令面板:清單或可用狀態變了、還沒重畫就放開,不算點擊。命令面板只看被點的那一個命令,別的命令變了不影響。
  - 不改:同一幀內點 Localization 的 A 格、貼上、再點 B 格,貼上的字會丟掉。它不會跑到別格;egui 版的欄位也是下一幀才開,同樣收不到。
  - backlog(P2):編輯中改變編輯器縮放會重建面板,文字欄失去焦點,要再點一次。所有面板都一樣。
  - 變異測試 8 個(這 6 條修正 7 個、Scene 右鍵選單 1 個),全部被抓到;沒有變異的對照組通過。
- **Codex 第 26 輪**(`fe55458..54269e6`,0 P0、6 P1、1 P2):6 條 P1 都修,P2 進 backlog。
  - 面板的選單:面板已經不在畫面上時,之前在它的選單裡選的命令不執行(原本只擋 `Pick`)。選單項目在按住時、或在按下前一刻變了,那次點擊不算。
  - 選項對話框:選單開著時按的 Enter,就算緊接著選了一項,也不會建立。同一幀內分不出先後,所以選完同一幀按的 Enter 也不算,要再按一次。
  - 面板:尺寸變了就先排版再處理輸入;排不出來的那一幀不收滑鼠。
  - 測試:「選完馬上按 Create」走真正的選單點擊;命令面板裡別的命令變了,按住的那個照樣執行。
  - 變異測試 8 個,全部被抓到。第一輪有 2 個沒抓到,因為兩行互相重複,刪掉其中一行。
  - backlog(P2):Clip、Event、Machine、Shader 的選單開著時,每幀重建一次選項。
- **Codex 第 27 輪**(`54269e6..4c1f78b`,1 P0、4 P1、1 P2):全部修掉。P0 和一條 P1 是第 26 輪的修法造成的。
  - P0:第 26 輪讓面板在處理輸入前先用新尺寸排版,Localization 的按下和放開就用了新的欄位位置,按在 key 上的可能變成刪除。改成:面板尺寸變了,按住的操作就取消,不提前排版。開始拖曳的那一幀面板剛好縮到沒空間,也不會再送出拖曳內容。
  - 選單:項目變了以後,重畫之前的點擊都不算(原本只有第一次不算);能不能用變了也算變了。
  - Enter:上一幀選單還開著,Enter 就是選單的,不管選單後來怎麼關(選了一項、Esc、點別處)。
  - P2:比較選單項目不再每次重新配置 `Vec`。
  - 變異測試 7 個,全部被抓到;另外把第 26 輪的寫法放回去,P0 的測試會失敗。
- **Codex 第 28 輪**(`4c1f78b..277fbb8`,0 P0、3 P1):修 2 條,1 條不改。
  - 選單項目剛變、還沒重畫時,只有點在選單上的不算;點工具列照常(第 27 輪的修法連工具列也擋掉了)。
  - Assets:按住磚塊移到清單外一點點,這時面板尺寸變了,再移回來不會開始拖曳。
  - 不改:面板縮到沒空間的同一幀內按下並放開 Filter,選單會開。使用者點的是當時看得到的按鈕,面板不在了選單下一幀就關。先用新尺寸排版再收輸入,正是第 26 輪造成 P0 的做法。
  - 變異測試 3 個,全部被抓到。
- **Codex 第 29 輪**(`277fbb8..f952700`,0 P0、1 P1):不成立。它說選單項目剛變、還沒重畫時點選單列,面板的選單會留在畫面上;新加的測試(選單列與下拉選單、項目變與沒變)在 `2fc6ae9` 上都會關掉。這一段(選項對話框到 Scene 右鍵選單)的審查到此結束。
- **升級到 Axiom UI `v0.11.0-m11c`**(`2fc6ae9`,2026-12-25):G-90 解決,引擎程式不用改,`axiom-runtime` 760 個測試通過,每幀成本沒有量得到的差別(見 GAPS G-90)。
- **送 Codex 之前先自審**(2026-12-25 起,使用者要求):重讀完整 diff,直到連續一輪沒有新發現。這一批自審三輪,自己找到並修掉 5 個問題;變異測試 14 個:12 個被抓到,1 個補測試,1 個是多餘的一行(刪除)。
- **升級到 Axiom UI `e2b175e`**(2026-12-26):第一批缺口進引擎。改了兩個預期會變的測試、拿掉 G-94 的繞法、加一個測試;`axiom-runtime` 778 個測試通過。Codex 額度用完,這一段改由自審到連續一輪沒有新發現(使用者 2026-12-25 的決定)。
- **拿掉第一批繞法**(2026-12-26):G-71、G-73、G-74、G-76 到 G-78、G-81、G-85、G-86、G-88、G-91 到 G-93、G-100。編輯器的選單可以用鍵盤和滾輪,停用的項目會說明原因,組字中的字看得到。還沒用上的:G-75、G-80、G-101、G-102。
- **升級到 Axiom UI `89a4aff`**(2026-12-26):第二批缺口(G-126、G-129、G-130、G-132 到 G-136)進引擎。`Bars::open_menu` 改問 `UiSession::open_overlays`;有數字欄的面板從此可以搬。
- **Input Map 與 World 改用 Axiom UI**(2026-12-30):最先搬的兩個有數字欄的分頁(原本因 G-75 跳過)。
  - 滑桿和數字欄綁同一個值。拖曳中的值由分頁自己留著,放開才寫入一次;寫入到達之前畫面留著新的值,別人改了就跟著變。
  - 面板層修了兩個 bug:在數字欄按 Escape 會把打到一半的值寫進去(egui 先收走鍵盤,面板以為是點到別處);`Panel::rect` 沒算進 `ScrollView` 的捲動,捲動後選單會開在錯的位置。
  - World 的各列跟著視窗寬度。舊版固定 240 點寬的欄位在剛打開的視窗裡會把 Apply 擠出去。
  - 和舊版不同:Input Map 等按鍵的提示移到表格上方一列;新增的動作綁好鍵之後,名稱欄會清空。
  - 還是 egui、下一步:Inspector 與 `form.rs`,再來是 Preferences、吸附間距、VFX/Shader/UI Editor 的欄位。

## Inspector 與表單(2026-12-30,計畫)

**範圍**:`form.rs`(約 1,800 行)與用它的地方:Inspector、Resource、Prefab、Material、Graphs/Animator 右欄、UI Editor 的欄位。不含:新的欄位種類、寫入格式或 ACL 的改變、Tween 時間軸的畫法(已是 Axiom UI)。

**全部做完那天的 demo**:選一個物件,拖位置的 X,放開後 History 多一筆;打字改數值,Tab 到下一格;按 Escape 還原;改顏色、列舉、物件參照(也能從 Hierarchy 拖進來);陣列加一項、往上移;同時選兩個物件看到「—」;在 prefab 實例上右鍵還原一個欄位;開 `ui.document`(558 個值)捲到底不卡。

**決策:表單怎麼畫**

| | A 依形狀產生文件 | B `for` 清單加項目綁定 | C 虛擬列加一個編輯欄位 |
|---|---|---|---|
| 做法 | 每個欄位是一個控制項 | Axiom UI 補「項目自帶綁定路徑」 | `Rows` 只畫看得到的列;正在編輯的那格放一個真的欄位(Localization、Hierarchy 改名已經這樣做) |
| 換選物件 | 重建文件:40 個欄位 15.5 ms(release,p50) | 展開整份清單:40 / 120 / 300 個欄位 8.1 / 27.8 / 67.4 ms | 重寫看得到的列 |
| 改一個值 | 40 個欄位 2.1 ms | 8.8 / 26.8 / 68.7 ms | 重寫看得到的列 |
| 代價 | 捲動、焦點在重建時丟失 | 要改 Axiom UI;`for` 沒有虛擬化(G-9) | 拖曳數字、Tab、勾選要自己做 |

內容包裡的實際大小:1,857 個元件的欄位數 p50 = 3、p95 = 22、p99 = 42,最大 2,156;131 個資源 p95 = 216、最大 558。選 **C**:A 在一般大小就用掉整個 16 ms 預算,而且大小沒有上限;C 的成本只跟看得到的列有關。要重審的情況:Axiom UI 有了虛擬化而且可綁定的清單。

**結構**:表單的邏輯(`Spec`、`kind_for`、`changes`、`mixed_leaves`、`new_item`)留著不動。新的部分是兩層:把值攤平成列的純函式(不碰 UI,可單獨測),和把點擊、拖曳、打字變成「指標 → 新值」的共用層。各面板只負責自己的標頭和寫入。

| 段 | 範圍 | 驗收 |
|---|---|---|
| I1 | 攤平、全部欄位種類(Prefab 的元件什麼都有,少一種就是少功能);Prefab 面板用它 | 打開 prefab,拖一個數字、打一個字、選一個列舉,Apply 後寫入的和 ACL 相同。**完成(2026-12-30)**:`form_lines.rs`(哪些行)、`form_view.rs`(操作與畫面) |
| I2 | 陣列的增刪移、篩選、即時寫入;Resource 面板 | `ui.document` 捲到底每幀在預算內;陣列加、移、刪和 ACL 相同;Escape 還原。**完成(2026-12-31)**:600 個欄位捲動一幀 p50 1.7 ms、拖曳 3.4 ms(debug) |
| I3 | Material、Graphs/Animator 右欄、UI Editor 的欄位 | 各自現有的測試在新面板上通過 |
| I4 | Inspector 的 Transform 與元件卡:多選「—」、prefab 覆寫標記、從 Hierarchy 拖入 | 上面 demo 的 Inspector 部分。**完成(2026-12-31)**,和 I5 的 Inspector 部分一起(見下) |
| I5 | Inspector 其餘:標籤、父物件與場景、音訊、路徑、相機預覽、時間軸的位置;刪掉 `form.rs` 的 egui 部分 | `form.rs` 不再引用 egui 元件。**完成(2026-12-31)** |

**補記(2026-12-31):I3 拆成三段**。原計畫把 Material、圖的右欄、UI Editor 當成同一種工作;讀碼後發現不是。

| 段 | 範圍 | 為什麼分開 |
|---|---|---|
| I3a | Material 整個面板,含下面的 Shader source 卡 | 顏色的彈出框比一條「bar」高,會被切掉,所以不能只換上半部。程式碼欄要的 `TextArea` 功能(G-122、G-126)已經有了,一起換掉。shader 的參數有自己的範圍(顏色到 16),要先組成一份暫時的 `Spec`。**完成(2026-12-31)**:面板很窄時名稱欄縮短,顏色的四格放得下 |
| I3b | 表單加「依 `kind` 換欄位」的行(換種類時從樣板開始;條件可以巢狀),然後是 State/Transition、Rules、Animator 的右欄 | `graph.rs` 的 `variant`、`kind_fields` 不是一般的表單:換種類會整個取代那個值,新表單的行模型還沒有這個。**完成(2026-12-31)**:Animator 的參數與圖層合成一張表單,放在選取的狀態/轉移上面 |
| I3c | UI Editor 的 widget 欄位 | 只是接上現有的表單;寫入規則(離開欄位才寫)和 Resource 面板一樣(這是原本的估計,修正見下)。**完成(2026-12-31)**:整條右欄,含面板樣式與九宮格 |

讀完三段的程式後的修正(2026-12-31):三段各自是一批,分開測、分開推。

- **I3c 不只是接上表單**:widget 欄位在一條還是 egui 的右欄裡,上面有區域、樣式、指令選單,下面有特效表單。只換中間一塊,取色器和選單會被切掉(和 Material 一樣的原因),所以要整條右欄一起換。
- **I3b 的做法**:`Spec` 加一種「有標籤的值」,指向一份固定的種類清單(名稱、樣板、欄位的 `Spec`)。條件可以包條件,所以清單用靜態參照,不展開。查某個位置的 `Spec` 時要一起看值(先看 `kind` 再往下)。表單多一種行:名稱加種類選單,底下是那個種類的欄位;選了別的種類就換成樣板。動作清單用 I2 的陣列行,「+ Add item」改成先選種類。沒有寫出來的欄位(`emit`、`clip`、`when`)照 Material 的做法:表單顯示預設值,改回預設就不寫。
- **I3b 的順序**:State/Transition 與 Rules 先做,Animator 的參數表、圖層表與混合點最後做(有 Play 時的即時值,不是表單)。

**補記(2026-12-31):I4 和 I5 的 Inspector 部分合成一批**。元件卡、標籤、路徑、時間軸都在同一條捲動清單裡;只換一半的話,清單會斷成兩段,選單與取色器也會被切掉。所以整個 Inspector 一次換:一個值(`object`、`tags`、`transform`、`component`、`parent`、`scenes`、`audio`、`load`)、一份 `Spec`、一個清單。`editor/inspector.rs` 管草稿、寫入和選單,`editor/inspector_rows.rs` 決定有哪些列。`form.rs` 的 egui 部分已刪掉。

和舊版不同的地方:

- JSON 模式的覆寫標記是文字上方的列,不在文字旁(G-139)。
- 標籤一個一列,不是一排小塊;軸的字母不再有顏色。
- 一列只有一則提示。
- 打字後直接點別的按鈕,會先寫入再執行那個按鈕。
- 相機預覽仍畫在面板底下,面板在那一塊是透明的;時間軸疊在清單留出的空列上,滾輪在它上面仍捲動清單。

**最可能怎麼失敗**
1. 拖曳到一半列被重寫,拖曳斷掉或寫到別的欄位 → 拖曳記住的是指標和起始值,不是列號;換了物件或值被別人改就取消。測試在拖曳途中換資料。
2. 每個面板各自接一遍,行為慢慢不同 → 共用層在 I1 就有兩個呼叫端(Prefab 與測試用的 plain 表單),後面的面板不准繞過。
3. 新舊表單並存太久 → 每段結束就刪掉那個面板的舊路徑;I5 刪共用的舊程式。
4. 輸入法、選取、貼上在自製欄位上缺東西 → 打字一律用 Axiom UI 的 `Input`,自製的只有拖曳。

**補記(2026-12-31):Preferences、吸附間距與 VFX 的欄位改用 Axiom UI**(原本因 G-75 跳過)。

- Preferences 與工具列下的吸附間距是同一組三個數字欄(`editor/steps.rs`),兩邊同時開著也不會互相蓋掉。視窗外框仍是 egui(G-82)。
- VFX:曲線與漸層在左,寬度夠時並排,不夠時上下排、可捲動;選中的關鍵點與色標在右邊,用和 Inspector 同一個表單(`form_sheet.rs`)。
- 與舊版不同:顏色的四條滑桿改成四個可拖曳的數字加取色器;頭尾兩個關鍵點不顯示 life(本來就不能移)。
- 打字到一半就點別的發射器時,值寫進原本那個發射器,不會丟掉;只寫被編輯的欄位,其他的保留全部小數。
- 剩下還是 egui:dock 本身與分頁選單、對話框外框、Graphs 的 live 狀態機視窗(只有外框)、Scene 畫面上的文字與線。

**補記(2026-12-31):Graphs 的 Overview、Scene 的 Frame/Fullscreen、UI Editor 的空白說明改用 Axiom UI**。

- Overview 是一條虛擬清單(`editor/overview.rs`),標題點一下摺疊;內容只在世界或摺疊改變時重做。
- 與舊版不同:Frame 與 Fullscreen 從畫面右下角移到 Scene 的工具列。原因:面板的提示文字只會畫在面板下方,貼著視窗底部時看不到。
- 剩下的 egui 只有:dock(含分頁右上的「…」選單)、對話框與即時狀態機視窗的外框、3D 視圖上的標記與文字(FPS、gizmo、相機名稱)、拖曳時跟著指標的名字。Axiom UI 已有 G-82、G-83 要的功能,下一步換 dock。

## Dock(2026-12-31,計畫)

**目標**:用 Axiom UI 的 `Dock` 取代 `egui_dock`。demo:開編輯器,存過的版面照樣讀進來;拖動分割線;把 Console 拖到 Scene 右邊;把 World 拖出成視窗、移動、縮放、再拖回主區;關閉重開版面不變;Scene 與 Game 的 3D 畫面照常。

**不變的**:偏好檔的格式(`layout.rs` 開頭的 Spec v1)、`window.*` 與 `layout.*` 命令、`editor_view {dock}`、`observe` 的欄位。

**不做**:作業系統的獨立視窗、對話框外框、3D 視圖上的標記。

### 決策
1. **版面的主人是引擎**。`layout.rs` 改用自己的樹(現有的 `Spec` 加上焦點),`Dock` 元件只收到由它轉出的 JSON,改動後再轉回來。另一案是直接存 `DockWorkspace`:偏好檔會換格式,也少了丟掉未知分頁的檢查,不採用。
2. **一張圖,分幾次貼**。整個 dock 的外框是一個面板(一張貼圖)。先貼整張,再畫主區的分頁內容;每個浮動視窗依疊放順序,把同一張圖裡自己的那一塊再貼一次,接著畫它的內容。另一案是每個視窗一個面板:要拆開元件,不採用。
3. **3D 畫面**:Scene 與 Game 的內容區在貼圖裡是透明的,照現在的方式從下層透出來。

### 步驟
| 步驟 | 內容 | 驗收 |
|---|---|---|
| D1 | 資料:`layout.rs` 換成自己的樹,`egui_dock` 只剩轉接 | 現有版面測試全過;舊偏好檔讀入再存,內容相同 |
| D2 | 主區換成 `Dock` 元件 | 分頁切換、拖動、分割線可用;Scene 畫面正確(截圖) |
| D3 | 浮動視窗 | 移動、縮放、拖出、拖回;兩個視窗重疊時點擊落在上面那個 |
| D4 | 「…」選單、分頁圖示與數字、拿掉 `egui_dock` 依賴 | 21 個分頁都能開;閒置時不重畫 |

### 最可能出錯的地方
1. 輸入:外框面板蓋住整個畫面,會搶走內容的點擊。對策:只有分頁列、分割線、視窗外框與縮放角落歸它。
2. 閒置成本:整個視窗大小的貼圖每格重畫。對策:沿用「不變就不畫」,D2 就加測試。
3. 元件缺功能。讀碼時看到的,D2、D3 開工時先用測試確認,證實了才記進 GAPS 並在 `D:\Axiom_UI` 補:浮動視窗裡的分割線畫得出來但拖不動;分頁不能拖進浮動視窗;分割比例限制在 0.1 到 0.9(現在是 0.05 到 0.95)。

### 補記(2026-12-31,實作時改的)

- **決策 1 不變,決策 2 改了**:不用現成的 `Dock` 元件,改由引擎自己的小元件 `DockFrame`(`editor/dock_area.rs`)畫外框,和清單的 `Rows` 同一種作法。原因是讀完元件後發現它還缺很多這個 dock 要的東西(G-140),而且全部分頁關掉時它會換成內建的預設版面。
- **每個表面一個面板**:主區一個、每個浮動視窗一個、放下位置的標示一個。既然元件是自己的,就不必把一張圖分幾次貼;疊放順序與「點到誰」照用面板原有的判斷。
- **D1 到 D4 合成一批**:D1 的 `egui_dock` 轉接做完馬上要丟,不值得。
- **行為不同的地方**:
  - 拖分頁時,目標格的四邊(各 25%)是分割,中間是併入,分頁列是插在兩個分頁之間。舊版是五個圖示。
  - 把分頁拖到它自己那一格的中間,就變成浮動視窗。Scene、Game、UI Editor 不能浮動(同舊版)。
  - 放不下的分頁在「…」選單裡,不再用捲動。
  - 「…」按鈕沒有提示文字(面板的提示會被內容蓋住)。
  - 分頁的右鍵選單和「…」是同一個;`egui_dock` 的視窗最小化,以及用鍵盤選分頁、移動分割線,沒有做。分頁仍可用 Window 選單與快捷鍵開啟。
  - `observe` 的 `tabs` 依畫面由左到右、由上到下列出;欄位不變。
- **剩下的 egui**:浮動視窗的疊放層(`egui::Area`)、對話框與即時狀態機視窗的外框、3D 視圖上的標記與文字、拖曳時跟著指標的名字。

**補記(2027-01-01):對話框與視窗的外框改用 Axiom UI**(`editor/window.rs`):指令面板、Save Layout As、Keyboard Shortcuts、Preferences、Build Game、合併視窗、建立選項,以及 Play 裡的即時狀態機。外框(標題、關閉、摺疊、邊框)是一個面板,內容面板不變。

- **行為不同的地方**:只能拖標題移動(以前拖內容的空白處也行);Preferences 與 Keyboard Shortcuts 不能再摺疊,第一次開啟在上方中間;視窗不會移出畫面;沒有陰影(面板只能畫在自己的範圍內),改用較亮的邊框。
- 視窗的疊放層仍是 `egui::Area`。

### 補記(2027-01-01):Scene 與 Game 視圖上的標記

- gizmo、碰撞框、導航格、框選、座標軸、提示文字、圓角外框、Game 的黑邊改由 `canvas.rs` 的 `Sketch` 收集,給一個透明、不收輸入的面板畫。每幀重收一次,和上一張相同就不重畫;畫面外的線不收。FPS 常常在變,放在自己的小面板。
- **成本(實測,MX150,1408×896,線條每幀都動,含送出 GPU 工作的 CPU 時間,中位數)**:量測是 `measure_lines_that_move`。

| 線數 | egui(release) | 面板(release) | egui(debug) | 面板(debug) |
|---|---|---|---|---|
| 100 | 0.13 ms | 0.37 ms | 0.23 ms | 0.64 ms |
| 1000 | 0.42 ms | 1.39 ms | 0.62 ms | 2.16 ms |
| 5000 | 2.09 ms | 5.75 ms | 3.18 ms | 9.11 ms |

- 轉視角時比 egui 慢約 3 倍,仍在 16 ms 內;畫面不動時不重畫。GPU 時間與視圖大小的貼圖記憶體沒有量。慢的部分記為 G-141。
- 還是 egui 的:Play 全螢幕的除錯疊層與停止按鈕、UI Editor 的畫布、Inspector 相機預覽四周的底色、拖曳時跟著指標的名字。

### 補記(2027-01-01):執行中遊戲上的宿主介面

- 開發列、精簡按鈕、發行版的暫停提示、輸入情境列、空世界與事件停止的說明、編輯器 Play Maximized 的 Stop/Pause/Step/Behavior overlay 改由 `play_bars.rs` 畫。它是 `PluginHuds` 的另一個使用者(`prepare_one`),沒有自己的輸入規則。
- 上下順序:畫在 egui 之上、遊戲的 HUD 之下。點擊先問它;對話頁開著時它讓給對話頁,編輯器那一組除外。Game 分頁裡編輯器的視窗與選單在它上面。
- 和以前不同:編輯器那一組接在開發列或精簡按鈕下面,不再疊在上面;開發列讓出左上角給 FPS 讀數;執行中 `tick` 每 30 步更新一次(暫停時是準的),因為每次換字都要重新排版;「事件停止」是固定的方框,不能拖動。這些按鈕只收滑鼠,鍵盤選不到(Esc、Enter、Tab、F8 照舊)。
- **成本(實測,release,只算 CPU 的更新與排版,不含繪製,600 幀)**:`measure_the_bars`。開發列中位數 0.003 ms、p95 0.008 ms、最差 1.59 ms(換 `tick` 文字、重新排版的那一幀);egui 的版本(含 tessellate)0.028、0.048、0.126 ms。
- egui 仍畫開發者主控台(要文字輸入),位置限制在列的下方。Axiom UI 畫不出來時,全部退回 egui 的版本;那一份和 `bound_ui.rs` 一起在 M10 刪除。
- 還是 egui 的:開發者主控台、Play 的除錯疊層、UI Editor 的畫布、Inspector 相機預覽四周的底色、拖曳時跟著指標的名字。

### 補記(2027-01-01):Play 的除錯疊層與 UI Editor 的畫布

- **除錯疊層**(觸發區、路線、焦點、狀態名稱)由 `play_bars.rs` 的 `Hud::paint` 畫。現在在遊戲的 HUD 下面;文字改用一般字型,不再等寬。Game 分頁顯示編輯器自己的攝影機時不畫(同以前)。
- **UI Editor 的畫布**(`editor/ui_canvas.rs`):和遊戲用同一個 `ContentHud` 排版,以參考解析度排一次,再縮放畫進分頁,所以看到的就是遊戲的樣子。widget 與面板的位置讀它的觀察結果。內容的圖片交給面板的 renderer,只上傳畫得到的;字型和遊戲共用一份。
- 畫布分兩個面板:文件一個,選取框、拖曳格線與提示一個。滑鼠移動只重畫後者;文件不變就不重新排版。名牌列用 `nameplate::draw`,和遊戲同一個函式。
- 和以前不同:畫布上會看到存檔、讀檔與語系按鈕(文件有 `session_controls` 時),不能按;排不出來的文件會顯示原因,右欄照常可用;選單會蓋住選取框(以前選取框在最上層)。
- 量測:沒有做前後的時間比較,不宣稱比較快。
- 還是 egui 的:開發者主控台、Inspector 相機預覽四周的底色、拖曳時跟著指標的名字、吸附視窗的下拉、`egui::Area` 的疊放層,以及 `bound_ui.rs` 的退路。

### 補記(2027-01-01):開發者主控台、拖曳時的名字、吸附間距視窗

- **主控台**(`editor/play_console.rs`)是面板視窗,和編輯器的視窗同一種,有沒有編輯器都用同一份(`panel.rs` 的 `Host`)。文字輸入與輸入法沿用面板那一層,不另外從 winit 接一套:那一層目前的輸入來自 egui,M10 只要換掉那一處。
- 和以前不同:標題有關閉鈕;執行結果最新的在上面;在 Game 分頁裡玩時,主控台是編輯器的視窗,不再縮小畫在遊戲裡,打字也不會被遊戲收走。
- **拖曳時跟著指標的名字**與**吸附間距的視窗**改用面板。`theme::dropdown` 刪除。
- 還是 egui 的:Inspector 相機預覽四周的底色(四個色塊)、`egui::Area` 的疊放層、面板的輸入與合成、`bound_ui.rs` 與 `ui.rs` 的退路。這些是 M10 的內容,細部計畫在 [PLAN-M10.md](PLAN-M10.md)。

### 補記(2027-01-01):M10 完成

- egui 已從所有 crate 移除,依賴邊界檢查禁止它再進來。做法、差異與驗證見 [PLAN-M10.md](PLAN-M10.md)。
- 還沒驗證的只有系統輸入法:需要有人在編輯器裡實際打一次中文。
