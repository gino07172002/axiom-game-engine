# M10:移除 egui

狀態:Phase 0–5(2027-01-01)。這是 [PLAN.md](PLAN.md) 最後一個 milestone 的細部計畫。

## Phase 0 — 需求與成功樣貌

**需求**:引擎不再依賴任何 `egui*` crate。畫面、輸入與操作和移除前一樣;沒有任何地方會退回 egui。

**最終 demo**

1. `cargo tree -p axiom-player-official -e normal` 與 `-p axiom` 沒有 `egui`、`egui-wgpu`、`egui-winit`、`epaint`、`emath`、`ecolor`;CI 的依賴邊界檢查會擋住它們回來。
2. 開編輯器:選物件、拖 gizmo、框選、改欄位(含中文輸入法)、拖分頁、浮動視窗疊放、選單、Ctrl+C / Ctrl+V 都能用。
3. 在 Game 分頁裡玩、全螢幕 Play、發行版玩家程式:HUD、暫停、主控台可用。
4. m0、m1、m15、m2、combat、effects 的 smoke 全部通過,截圖看過。

**約束**:AGENTS.md 全部;主執行緒 16 ms;熱路徑不逐幀配置;`RuntimeSystem`、`Plugin`、extension API 不出現 UI 後端型別;沒有 A/B 量測不宣稱變快。

**Non-goals**:不重寫編輯器面板;不改操作手感;不做新的 UI 功能;不做 Linux/macOS 驗證。

## Phase 1 — 勘查(2027-01-01,commit `dc43d53`)

egui 現在只剩五種用途:

| 用途 | 在哪裡 | 之後 |
|---|---|---|
| 遊戲介面的退路 | `bound_ui.rs` 的繪製(約 1,500 行)、`ui.rs`、`input.rs` 的 `draw`、`world.rs` 的 `draw_ui`、`app.rs` 的 `game_ctx` 與第二個 `egui_wgpu::Renderer` | 刪除 |
| 編輯器的輸入、焦點、疊放層、拖放資料 | `panel.rs`、`window.rs`、`dock_area.rs`、`viewport.rs`、`game.rs`、`commands.rs` 等 | 自己的外殼(決策 #1) |
| 把面板貼圖畫上視窗 | `render.rs`、`panel.rs` | 自己的四邊形 painter |
| winit 事件、游標、輸入法、剪貼簿 | `egui_winit::State` | 自己的橋接 |
| 幾何與顏色型別(`Rect`、`Pos2`、`Vec2`、`Color32`…) | 幾乎所有編輯器檔案 | 自己的同名型別 |

沒有任何面板還在用 egui 的 widget 或文字:`Ui` 只剩「一塊矩形、一個裁切範圍、一個層」的作用。

**勘查時發現的錯誤**:`verify` 的缺字檢查(`ui::verify_font_glyphs`)用的是 egui 的內建字型加 `msjh.ttc`,但 HUD 早就由 Axiom UI 用系統字型畫。所以檢查結果可能和實際畫面不同。M10a 改成查 HUD 真正使用的字型。

**風險**

| # | 風險 | 若不成立 | 處理 |
|---|---|---|---|
| R1 | 自己的輸入狀態和 egui 有細微差別(雙擊、拖曳門檻、焦點、層的命中) | 編輯器操作壞掉,而且不容易發現 | 差異測試:同一串事件同時送進兩邊逐幀比對。egui 留在 dev-dependencies 直到 M10c 結束 |
| R2 | 貼圖合成的顏色不同(預乘 alpha、sRGB) | 畫面變色 | 同一個畫面用兩邊各畫一次,逐像素比對 |
| R3 | 中文輸入法或剪貼簿壞掉 | 不能打中文 | `egui-winit` 的對應行為已讀過(Windows:每次 commit 前後都有 Enabled/Disabled);事件轉換寫成純函式來測;輸入法要請人實際打一次 |
| R4 | 退路拿掉後,HUD 畫不出來就沒有介面 | 遊戲沒有 HUD | 決策 #2 |
| R5 | 視窗的 surface 不是 8-bit RGBA/BGRA | 沒有任何介面 | 選格式時優先選 8-bit;真的沒有就在開窗時明確報錯 |

## Phase 2 — 決策

### 決策 #1:編輯器的外殼

- A:自己寫一個小模組 `ui_shell`,型別與方法名稱沿用現在用到的那一小部分(`Context`、`Ui`、`Area`、`Response`、`InputState`、`Rect`…)。
- B:把每個面板改成直接向 `ui_host` 註冊區域,完全不要 immediate mode 的 `Ui`。
- C:只保留 `emath` 與 `ecolor`,其餘自己寫。
- 比較:B 最乾淨,但要動所有面板與它們的測試,移除 egui 和改架構混在一起,出錯時無法歸因。C 省下約 300 行幾何程式碼,但這兩個 crate 和 egui 同一個 repo、同一個版本號,等於沒有移除乾淨。A 的呼叫端幾乎只改 `use`,而且行為可以和 egui 直接比對。
- 決定:**A**。
- 後果:外殼仍是 immediate mode 的樣子。以後想改成 B 再另外做。外殼只實作現在用到的部分,不加 widget、不畫文字。

### 決策 #2:Axiom UI 畫不出 HUD 時

- A:停掉那一層,把原因寫到主控台、Problems 與 stderr;內容改變或重新載入時再試一次。遊戲繼續跑。
- B:結束遊戲並報錯。
- 決定:**A**。Esc、Tab 等按鍵不經過 HUD,所以仍然能暫停和開主控台。截圖模式下改成失敗(不能交出一張沒有 HUD 的圖而不說)。
- 後果:以前「egui 接手,內容還能玩」的保證不見了。這是使用者決定「直接全面替換」的直接結果,寫進 CHANGELOG。

### 決策 #3:公開 API

`WorldRuntime::draw_ui(&egui::Context, ..)`、`ui::{configure, base_fonts, draw_generic}`、`UiState` 的 egui 欄位都是公開的。egui 型別不可能留著,所以直接移除,CHANGELOG 列為破壞性變更並寫替代方式。要在測試裡「按一下 HUD 的按鈕」的程式改用一個無視窗的 HUD 入口:給世界、大小與倍率,可以取得版面、可以點、可以讀回要執行的動作。兩個不相關的用途:內容測試,以及 `examples/` 的量測。

## Phase 3 — Milestone

| M | 範圍 | 驗收 | 風險 |
|---|---|---|---|
| M10a | 遊戲介面不再有 egui:刪除退路、`game_ctx`、第二個 egui renderer、`draw_ui`;用到它們的測試與範例改用 Axiom UI 的 HUD;缺字檢查改用真正的字型;決策 #2 | 全部測試通過;原本斷言的行為(選項點擊、模態頁擋住 HUD、九宮格、版面觀測、淡入淡出)都還有測試;m1 smoke | 測試改寫時把斷言改弱 |
| M10b | `ui_shell`:幾何、輸入狀態、層、焦點、painter;和 egui 的差異測試與像素比對。編輯器還在用 egui | 差異測試對隨機事件串逐幀一致;突變測試抓得到改壞的規則 | R1、R2 |
| M10c | 編輯器、renderer、`app.rs` 改用 `ui_shell`;winit 橋接(滑鼠、鍵盤、觸控、輸入法、游標、剪貼簿、檔案拖入) | 編輯器測試全過;編輯器截圖和 M10b 逐像素相同,或差異有解釋 | R1、R3 |
| M10d | 移除依賴與差異測試;依賴邊界檢查禁止 `egui*`、`epaint`、`emath`、`ecolor`;AGENTS.md 與文件;全部 smoke | 上面的最終 demo;輸入法請使用者試一次 | — |

每個 milestone 結束時編輯器與遊戲都能跑,各自推送。M10b 只加程式碼,所以能單獨退回。

## Phase 4 — Pre-mortem

1. **「看起來一樣,但拖曳偶爾失靈」**:層的命中用上一幀的位置,是 egui 的規則,很多面板默默依賴它。對策:差異測試包含開關視窗、疊放順序改變、同一幀內按下又放開、按住時視窗關閉。
2. **測試變綠是因為斷言沒了**:M10a 要改寫約 10 個測試檔。對策:先列出每個被刪的測試斷言了什麼、由哪個測試接手,放進提交說明;沒有接手的就補。
3. **順手改善操作手感**:對策:Non-goals;差異測試不一致一律視為錯誤,除非寫進計畫。
4. **輸入法只有自動測試**:合成事件測不出系統輸入法的行為。對策:M10d 的驗收明寫要有人實際打字;沒試過就標「未驗證」。

## Phase 5 — 執行協定

沿用 PLAN.md。另外:編譯集中在一批改完並自審之後才跑;Codex 審查目前暫停,範圍記錄下來,每批都標明「未經 Codex 審查」。

## 補記

### 2027-01-01:M10a

- 遊戲介面的 egui 版本全部刪除,約 3,700 行。`tests/ui_boundary.rs` 檢查這些模組不再提到 egui。
- **決策 #2 的重試時機**:只在換世界時重試。同一個世界裡改內容不會重試,因為原因多半是 GPU 或字型;要重試就重開 Play。
- **決策 #3 的入口就是 `ContentHud`**,沒有另外做一個型別:公開了 `mark_drawn`、`controls`、`focus`、`commands`。整合測試共用的寫法在 `tests/hud/mod.rs`。
- **版面比對**:移除前把 egui 排出的版面錄成 `tests/data/egui-hud-layout.json`(7 個場景、5 種視窗),`content_hud_layout.rs` 照舊逐項比對。
- 被刪除的測試由誰接手:

| 刪除的測試 | 原本斷言 | 接手 |
|---|---|---|
| `bound_ui` 的 5 個九宮格測試 | egui 網格的頂點與 UV | 網格是 Axiom UI 的,它自己有測試;引擎這邊檢查畫的是九宮格、畫在按鈕或面板的範圍(`ui_panels`) |
| `game_raw_input_routes_pointer_and_keyboard_separately` | Game 分頁給遊戲的 egui 哪些事件 | 函式不在了;規則由 `the_game_tab_has_the_huds_in_its_area` 檢查 |
| `game_tab_hud_keeps_the_maximized_layout_scaled_into_the_game_area` | Game 分頁的版面等於全螢幕的縮小版 | `the_game_tab_keeps_the_maximized_layout_of_the_content_hud`、`the_scale_of_the_game_tabs_hud_has_bounds` |
| `a_modal_page_covers_the_compact_session_buttons` | 對話頁蓋住 Restart | `a_modal_page_covers_the_bars_but_not_the_controls_of_the_editor` |
| `without_chrome_nothing_of_the_tools_is_drawn`、`the_development_bar_is_measured_in_window_pixels_under_egui_zoom` | `--no-chrome` 沒有列;列高以視窗像素計 | `the_developer_bar_runs_pauses_restarts_and_ends_the_game`(加了 200 % 的視窗) |
| `the_fps_hud_has_a_menu_a_round_and_a_result` 裡關於宿主列的部分 | HUD 有自己的選單時沒有宿主列 | `a_menu_of_the_game_takes_the_place_of_the_bar` |
| `the_dialog_line_switches_to_the_content_font_once_installed` | 第二幀起用內容的字型 | `the_dialog_line_is_drawn_in_the_content_font`(第一幀就是) |

- 刪除範例 `ui_font_bench` 與 `ui_layout_bench`(量的是 egui);`capacity_bench` 與 `content_hud_bench` 改成只量 Axiom UI,`capacity_bench` 的 `frame` 數字和以前不能比。
- 沒有自動測試的:「截圖缺了介面就失敗」在 `App::frame` 裡,需要真的視窗。

### 2027-01-01:M10b

- `crates/axiom-runtime/src/ui_shell/`,約 3,000 行,不含測試。目前只在單元測試裡編譯,編輯器還在用 egui;M10c 接上之後,用不到的項目由編譯器找出來刪掉。
- **差異測試**(`ui_shell/tests.rs`):60 個隨機畫面,每個 250 幀(前 6 幀只讓 egui 量出大小)。每個畫面有 4 個疊放層和 35 個元件,會移動、消失、重新出現、被提到最上層。比對每個元件的點擊、拖曳、滑過、焦點、拖放,以及層的順序、畫的順序、滾輪、游標。另外比對幾何、顏色、按鍵名稱、快捷鍵的修飾鍵、留位置的規則。
- **像素比對**:色塊與圖片和 egui 的繪製比,sRGB 與一般目標、100 % 到 150 %,每個通道最多差 2。
- **刻意不做的**:多點觸控的縮放、觸控螢幕長按當右鍵(編輯器沒有宣稱支援觸控)、多視窗、文字與現成控制項。新出現的層第一幀就畫出來、可以操作;egui 第一幀隱藏,因為它要先量大小。

### 2027-01-01:M10c 與 M10d(合成一批)

- **範圍**:編輯器、`render.rs`、`app.rs` 全部改用 `ui_shell`,視窗事件由自己的 `ui_shell/window.rs`(`Bridge`)轉換;`egui`、`egui-wgpu`、`egui-winit` 從所有 crate 移除(連 dev-dependencies)。新的直接依賴只有剪貼簿用的 `arboard`(原本就經由 `egui-winit` 在用)。CI 的依賴邊界檢查禁止 `egui*`、`epaint*`、`emath`、`ecolor`,而且現在會看第三方 crate。
- **為什麼合成一批**:分開的話兩批各要跑一次完整測試,而 M10d 只是刪除。
- **差異測試的結果留下來了**:移除 egui 前,同一次執行裡 60 個隨機畫面(每個 250 幀)的結果和 egui 逐幀相同,並各算出一個雜湊值;兩邊的 60 個值完全一樣。`ui_shell/tests.rs` 現在拿同樣的畫面比對這些值。平滑滾動與縮放用到 `exp`,不同平台的最後一位可能不同,所以不放進雜湊,另外測總量與方向。留位置的規則、按鍵名稱、快捷鍵、顏色、畫圖改成明確的預期值。
- **Ctrl 加 +、-、0** 的縮放保留(egui 內建的功能,原本就能用),範圍 0.2 到 5。
- **新出現的層第一幀就能操作**(M10b 已記)。
- **畫面比對**:84 張編輯器畫面,79 張和 M10b 逐像素相同。4 張在舊版每次跑也會不同(進行中的建置、效能數字、縮圖、平行執行時的 `ui_side_list`)。剩下 1.5 倍縮放那張有約 1 像素的文字位移:egui 換縮放的第一幀會把視窗大小除以倍率,所以舊版的第一幀排在較小的視窗裡;新版用同樣的第一幀重畫,就和舊圖逐像素相同。
- 沒有接手的斷言(對象已不存在):`inspector_overflow` 與 `ui_editor_tests::texts` 裡查 egui 文字的部分(已經沒有 egui 文字,永遠成立)、對話框測試裡「egui 的彈出選單開著」的部分、`measure_lines_that_move` 裡量 egui 的那一半。
- **破壞性**:移除 `Renderer::render` 與公開欄位 `Renderer::egui`。
- **還沒驗證**:系統輸入法。轉換是純函式,有測試,但要有人在編輯器裡實際打一次中文。
