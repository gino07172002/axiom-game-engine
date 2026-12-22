# Axiom UI 缺口紀錄

把引擎的 UI 從 egui 換成 Axiom UI(`D:\Axiom_UI`)的過程中,遇到 Axiom UI 缺少的功能、做起來卡、或做不到的效果,都記在這裡。依使用者決定,引擎這邊的遷移**不修改 Axiom UI**,只記錄;使用者依下面的待實作清單修改 Axiom UI(2026-12-22)。計畫見 [PLAN.md](PLAN.md)。

每一筆都要有實際的發生位置。只讀程式碼推測、還沒實際碰到的,標成「待證實」,證實或否定後更新狀態。

## 待實作清單(給 Axiom UI)

需要、但 Axiom UI 目前做不到或不完整的功能,依「擋住哪個階段」排序。每項的「完成條件」是引擎這邊回來驗收的方式;細節與發生位置見下面紀錄的同號條目。

- **對照版本**:引擎固定在 `e4077bd`。2026-12-22 另外讀了 Axiom UI 的 `60d7866`(M9):`axiom-ui-axiom-adapter` 與 `wgpu_renderer.rs` 相對 `e4077bd` 沒有任何改動,所以 A、B 兩組全部仍然成立。`60d7866` 的部分只讀程式碼,沒有執行。
- **做完之後**:提交到 Axiom UI 並給 commit,引擎升級固定的 rev,逐項驗收、拿掉宿主的繞法、更新狀態。

### A. 遊戲內容 HUD(`ui.document`,M2 已降級或繞過)

都在 `axiom-ui-axiom-adapter`(`lowering.rs`、`uidoc.rs`)。

| 優先 | 功能 | 完成條件 | 缺口 |
|---|---|---|---|
| A1 必要 | region 的寬度與換行排列:各 region 有自己的最大寬度;top/bottom/left/right 由左到右排、放不下就換行 | RTS 1280×720 的頂部列約 497×43、底部列約 503×69(egui 的大小),不蓋到彼此,提示文字完整 | G-40 |
| A2 必要 | 文字高度依實際折行計算,用和繪製相同的字型量測;未放置 widget 的底部面板可用全寬 | ADV 英文存檔的對話折成兩行時,下一個 widget 往下讓;observation 的矩形包住全部文字 | G-41、G-39 |
| A3 必要 | 互動狀態與外觀:snapshot 可給 hovered、pressed、focused、disabled、selected 的 widget(選項要能指到單一選項),依主題畫 | 按鈕滑過、按下、鍵盤焦點看得出來;暫停時按鈕變灰;目前語系的按鈕有標示 | G-7、G-29、G-33、G-36 |
| A4 必要 | 命中查詢:給座標,回傳可互動的 widget、選項索引,以及滑桿該位置的數值 | 宿主不必照抄選項分割公式與滑桿軌道公式 | G-2、G-28、G-35 |
| A11 必要 | 底部面板(未放置的 widget)超過視窗高度時可以捲動,滾輪與觀察到的矩形跟著捲動位置 | 800×480 視窗、16 個選項時,每個選項都捲得到、點得到 | G-50 |
| A5 重要 | 每個 widget 的透明度、位移、縮放,以及顯示數字覆寫;進度條低值閃爍 | fade、slide、scale、pulse、shake、number roll、flash 都能播放;number roll 只改該 widget 顯示的數字,不影響條件 | G-21、G-24 |
| A6 重要 | 沒有可見子項的 panel 不畫;可給安全區(inset),而且縮放仍依整個視窗計算 | axiom-town 沒有空方塊;開發列下方的 HUD 不縮小。宿主拿掉 `park` 與 `below` | G-34、G-38 |
| A7 重要 | 支援 `session_controls`、`flow`、預設互動提示;按鈕可帶宿主動作名稱 | 宿主不必把這些當成假 widget 塞進文件 | G-23、G-32、G-34 |
| A8 重要 | 字型 ID 對照:`load_font_bytes` 的 family 參數要生效;同一個 family 再載入時可替換,或能移除字型 | 內容自帶字型可用 `ui.document` 的字型 ID 指定;熱重載改過的字型檔後立刻看到新字形,不必重建字型系統與 renderer | G-22、G-54 |
| A14 重要 | 統一 `DrawGlyphRun` 的 `y`:adapter 與 renderer 都當基線,或都當中線 | 按鈕、選項與進度條的文字垂直置中;`0%` 不貼到進度條底邊 | G-57 |
| A9 次要 | 焦點順序與鍵盤導覽(modal 頁,以及沒有 modal 頁時的按鈕、選項、滑桿) | 方向鍵、Tab、Enter 的行為由 adapter 決定,宿主只轉送;滑桿可用方向鍵調整 | G-26 |
| A12 次要 | 非 modal 頁的面板和底層面板一起依 `z` 排序 | `z` 較高的底層面板畫在非 modal 頁之上;modal 頁仍在最上層 | G-55 |
| A13 次要 | 條件比較:兩邊都是整數時以 `i64` 比較 | `9007199254740992 >= 9007199254740993` 為假 | G-56 |
| A10 次要 | animation read 的鍵加 param;文字可標成「已解好」、不再在地化;圖片資源由 adapter 或 renderer 管理;沒變時不重新 lowering;開啟頁面的 panel 也要檢查重疊;九宮格邊距大於圖片時縮小邊距而不是拒絕整份清單;淡入淡出的字幕套用 `caption_class` 的字型與陰影 | 見各條目 | G-27、G-30、G-8、G-37、G-25、G-51、G-52、G-53 |

### B. 繪製與嵌入(M3 起每個畫面都會用到)

| 優先 | 功能 | 完成條件 | 缺口 |
|---|---|---|---|
| B1 必要 | 重用 GPU buffer;DisplayList 沒變時重用上一幀的排字與頂點 | `content_hud_bench` 的 `render_cpu` 在清單不變時不再每幀配置約 2,000–3,300 次(release 現況 1.25–1.76 ms) | G-17、G-31 |
| B2 必要 | 不派送事件的命中查詢:`hit_test(x, y)` 回傳 author ID 與是否可互動 | 宿主不必手動維護可點元件的清單;Scene/Game 視窗能決定輸入給誰 | G-15 |
| B3 重要 | 錄進宿主的 encoder 與 texture view | 整幀可以只 submit 一次 | G-1 |
| B4 重要 | 第一幀預熱 API(renderer、字型、常用字) | 預熱後第一次繪製在 16 ms 內(現況約 150–165 ms,debug) | G-4、G-13 |
| B5 重要 | 換 wgpu device 時能釋放或重建 GPU 資源 | 換 device 後同一個 session 可繼續用,不會 panic | G-18 |
| B6 重要 | 字型資料庫可由宿主提供、多個 session 共用、可背景載入 | 建立第二個 session 不再讀字型檔 | G-20 |
| B7 次要 | HDR 目標的備用 texture;點擊後不留焦點框;嵌入用的無標題根節點;rfd、arboard 改成 feature | 見各條目 | G-19、G-16、G-5、G-14 |

### C. 編輯器(M4–M9 之前)

引擎可以用 `WidgetPaintProvider` 自訂元件,所以 Graph、Curve、Timeline 這類畫布不列為缺口。這一組除了 G-9–G-12,都是讀 `60d7866` 的程式碼並對照引擎現有編輯器的用法得出,還沒實際做到,狀態是「待證實」。括號內是 editor 與外掛原始碼裡對應 egui 用法的出現次數。

| 優先 | 功能 | 完成條件 | 缺口 |
|---|---|---|---|
| C1 必要 | 清單與表格:逐列、逐格指定顏色、圖示、按鈕或連結;增量新增與刪除列;選取回報穩定的列 ID;多選 | Console 4,000 列每幀 < 2 ms(release),新增一列不必替換整份;等級顏色與圖示保留 | G-9、G-10、G-11、G-12 |
| C2 必要 | TreeView:以 ID 識別(現在用標籤文字,同名會混淆)、真正的展開與收合、自訂圖示、多選、拖曳改父子、就地改名 | Hierarchy 有兩個同名物件時能分別選取;收合後子項不出現 | G-42 |
| C3 必要 | Tooltip:任何元件都能設定,停用的元件也能顯示(約 150 處) | 滑過按鈕顯示說明,停用時顯示原因 | G-43 |
| C4 必要 | 可拖曳改值的數字欄位(18 處):拖曳、直接輸入、範圍、步進、單位;一次拖曳只送一次「完成」 | Inspector 的位置、旋轉可拖曳修改,放開時只產生一筆編輯 | G-44 |
| C5 必要 | 元件之間拖放:來源帶資料、目標可接受或拒絕、放開時回報 | 從 Assets 拖模型到 Scene,或拖素材到 Inspector 欄位 | G-45 |
| C6 必要 | 可互動的 dock 元件:拖分頁重排、分割、浮動、關閉,背後接 `DockController` | 分頁可拖到別的區域,版面能存回並讀出 | G-46 |
| C7 重要 | 選單:子選單、分隔線、快捷鍵文字、停用與勾選;右鍵在游標位置開啟(menu_button 14 處、context_menu 9 處) | 主選單與 Hierarchy 右鍵選單和現在功能相同 | G-47 |
| C8 重要 | 可收合區塊與表單格線(CollapsingHeader 8 處、Grid 8 處) | Inspector 的元件區塊能收合並記住狀態 | G-48 |
| C9 重要 | 多行文字編輯:逐字上色、行內錯誤標示(undo/redo、行號、搜尋標示已經有) | Shader 編輯器的關鍵字上色與錯誤位置和現在相同 | G-49 |

### D. 發佈

| 優先 | 功能 | 完成條件 | 缺口 |
|---|---|---|---|
| D1 重要 | 每次可用的版本打 tag,README 與該版本的 API 一致 | 引擎以 tag 對應的 commit 固定版本 | G-3、G-6 |

### 建議順序

1. 先做 **A1–A4、A11 與 B1**:RTS、ADV 的 HUD 才恢復可用,M3 的外掛 HUD 也用得到 B1、B2。
2. 接著 **B2–B6 與 C1–C6**:沒有這些,M4 之後的編輯器會缺功能。
3. 其餘可以和 M3 之後的遷移同時進行。

## 欄位

- **影響**:做不到(功能或效果拿不掉就無法完成)、卡(做得到但要繞,成本或品質變差)、小(不便)。
- **狀態**:待證實、已證實、已繞過(寫明怎麼繞)、待 Axiom UI(跳過,等 Axiom UI 支援後回來做)、上游已修(寫明 Axiom UI commit)。

依使用者決定(2026-12-22):Axiom UI 做不到的功能先記在這裡然後跳過,不在宿主另做模擬;使用者改好 Axiom UI 後再回來做。標成「已繞過(待 Axiom UI 後移除)」的是在這之前做的宿主繞法。

## 紀錄

| # | 缺口 | 在哪裡碰到 | 影響 | 繞法 / 建議 | 狀態 |
|---|---|---|---|---|---|
| G-1 | `UiSession::render_to_texture` 只接受 `&wgpu::Texture` 並自己建立 command encoder,不能把 UI pass 錄進宿主已經在用的 encoder;每幀多一次 `queue.submit` | S1:每次呼叫自己 submit 一次;小 HUD 每幀 p50 0.54 ms(debug,依賴 opt-level 2) | 小(成本可接受,但無法與宿主的 pass 排在同一個 submit,也不能指定 view/mip) | 建議提供接受 `&mut wgpu::CommandEncoder` + `&wgpu::TextureView` 的版本 | 已證實 |
| G-2 | `axiom-ui-axiom-adapter` 的 `lower_to_display_list` 只產生繪製清單與版面觀察,沒有點擊判定或互動狀態;`ui.document` 的按鈕、滑桿、頁面切換要由宿主自己判定 | S2:以真實的 `content/axiom-town` 與 `content/adv` 測試。`lower_to_author_document` → AUL → `UiSession` 這條互動路徑:版面全失(region、anchor、theme、frame 都沒了,全部疊在左上角)、關閉的 pages 也畫出來、點 `pause_resume` 卻命中 `settings_master`、沒有任何 action 發出(按鈕的 action 名稱是序列化的 `RuntimeCommand` JSON);截圖 `target/ui-spike/s2/axiom-town-B.png` | 卡(`ui.document` 的互動要宿主自己做) | 繪製走 `lower_to_display_list`(與原本畫面一致,`axiom-town-A.png`),點擊由宿主用 `LayoutObservation` 的 widget 矩形判定,命令取自 `UiDocument` 本身;建議 adapter 讓 author 路徑保留版面並以可解析的 action 名稱輸出命令 | 已證實 |
| G-3 | Axiom UI 沒有發佈版本或 tag,工作目錄同時被修改(2026-12-18 有 10 個未提交的檔案);以 path 依賴引用時,`axiom-ui-widgets` 編譯失敗(`standard_widgets.rs:1367` 實作了 trait 沒有的 `ime_cursor_area_measured`) | spike S1 以 path 依賴建置時 | 卡(path 依賴不可用) | 以 git rev 固定(PLAN 決策 #1) | 已繞過 |
| G-4 | 第一次 `render_to_texture` 要 165 ms(建立 renderer、pipeline、字型與 glyph atlas),之後每幀 < 1 ms;SDK 沒有在畫第一幀之前預熱的 API | S1 第 0 幀 | 卡(超過 16 ms 主執行緒預算,開場或第一次開 HUD 會頓一下) | 宿主在載入畫面或啟動時先畫一幀到小的離屏 texture 預熱;建議 SDK 提供 `prepare(device, queue, format)` | 已證實 |
| G-5 | AUL 根節點必須是 `Window`,嵌入成疊層時 `Window` 的標題字仍會畫在畫面中(S1 截圖左側中間的 "HUD") | S1 截圖 | 小(要繞) | 標題給空字串,或找不畫標題的根節點;建議嵌入模式提供不畫 chrome 的根 | 已繞過(M1 `ui_host.rs` 用 `Window #root ""`,實機截圖 `target/ui-m1/before.png` 沒有標題字) |
| G-6 | 已提交的 `e4077bd` 沒有 `UiSession::diagnostics`(README/QUICKSTART 寫的 API 有部分只在未提交的工作中) | S1 編譯 | 小 | 依固定 rev 的實際 API 寫;文件與已提交版本不一致 | 上游已修(`60d7866` 有 `UiSession::diagnostics`;讀碼,引擎尚未升級) |
| G-7 | `lower_to_display_list` 的 `UiRuntimeSnapshot` 沒有 hover、按下、焦點、拖曳中的滑桿等互動狀態,繪製結果無法顯示按鈕回饋與鍵盤焦點 | S2 讀 `UiRuntimeSnapshot` 欄位(讀碼確認,尚未實作時碰到) | 卡(HUD 按鈕沒有 hover/按下效果,鍵盤操作看不到焦點) | 宿主在 display list 上自己疊加回饋框;建議 snapshot 加入 `hovered`/`pressed`/`focused` widget ID | 待證實 |
| G-8 | `lower_to_display_list` 的 image 需要宿主先上傳 texture 並傳入 `UploadedTextureInfo`,沒有給的 image 畫成空框(`adv-A.png` 上方) | S2 | 小 | 宿主上傳 `ui.document.images` 的圖再傳入 | 已證實 |
| G-9 | `for` 迴圈產生的列沒有虛擬化:每幀成本隨列數線性成長(1,000 列 5.28 ms、4,000 列 14.06 ms,steady p50;egui 的 `show_rows` 只畫看得到的列) | S3 Console(`target/ui-spike/s3`,依賴 opt-level 2) | 卡(Console 上限 2,000 列以上、Hierarchy、Assets 都會超出 16 ms) | 長清單改用虛擬化的 `TableView`,或在引擎端以 `WidgetPaintProvider` 自訂虛擬化的列元件 | 已證實 |
| G-10 | 清單狀態只能整份替換:新增一列要 `set_state` 整個 `List`(1,000 列 16.2 ms、4,000 列 31.8 ms,含 render) | S3 | 卡(Console 每幀可能新增訊息) | 限制每幀更新次數、只送可見範圍;建議 SDK 提供 list append/splice 的 patch | 已證實 |
| G-11 | 迴圈內不能有固定 ID(`static_id_in_loop`),而 action 參數不會解析迴圈變數:`-> open(@row.seq)` 送出的是字面字串 `"@row.seq"`;點到的是匿名 ID(`anon_0_1_0_0_0`),宿主無法得知點的是哪一列 | S3 點擊 Console 的一列 | 做不到(以 `for` 做的可點擊清單無法知道點了哪一項) | 用 `TableView`/`ListBox`/`TreeView` 的選取綁定(值為第一欄),或自訂元件;建議 action 參數支援迴圈項目的綁定 | 已證實;`60d7866` 的 `TableView` 可用 `id::` 前綴給穩定列 ID(讀碼),`for` 迴圈的部分沒有看到相關改動、未重測 |
| G-12 | `TableView` 的列只是字串:不能逐列設定顏色、圖示、徽章或連結,字型固定(前兩欄 sans、之後 monospace) | S3 讀 `TableViewWidget`(讀碼確認) | 卡(Console 的等級顏色、Problems 的嚴重度圖示、Hierarchy 的圖示都會消失) | 引擎端以 `WidgetPaintProvider` 自訂列元件 | 待證實;`60d7866` 的 `TableView` 對固定的等級字詞(ERROR、WARN 等)自動上色,並可指定欄寬與對齊(讀碼),仍不能自訂逐列顏色、圖示或連結 |
| G-13 | 第一次繪製含較多文字的畫面要 149 ms(同 G-4) | S3 第一次 render | 卡 | 同 G-4 | 已證實 |
| G-14 | 嵌入模式也會帶進桌面平台依賴:`axiom-ui` 無條件依賴 `axiom-ui-platform`,後者帶 `rfd`(檔案對話框)、`arboard`(剪貼簿);`axiom-ui-render` 帶 `cosmic-text`。沒有 feature 可以關掉,引擎的 headless/CLI 建置也會編譯它們 | M1 加依賴後 `cargo tree -p axiom-runtime -e normal -i rfd` / `-i arboard` | 小(建置時間與依賴面變大;第一次建置 `axiom-runtime` 約 10 分鐘,debug,含 Axiom UI 全部 crate) | 暫時接受;建議 SDK 把 platform 服務放到 default feature 後面,嵌入者可以關掉 | 已證實 |
| G-15 | 沒有「這一點有沒有落在可互動元件上」的查詢:`pointer_event` 一呼叫就會派送事件,`consumed` 也不保證只在命中元件時為真。宿主要決定輸入給誰(Axiom UI 還是 egui/遊戲),只能自己列出可互動元件的 ID,再逐一用 `layout_rect` 比對 | M1 `ui_host::UiHost::claims`(手動維護 `FPS_HUD_TARGETS`) | 卡(每份 HUD 都要多維護一份 ID 清單,漏列就點不到;M4 的 dock 與 `ViewportHole` 分流會更麻煩) | 宿主維護清單;建議 SDK 提供不派送的 `hit_test(x, y) -> Option<author_id>`,並標出元件是否可互動 | 已證實 |
| G-16 | 按鈕被點過之後保留鍵盤焦點框(藍色外框),滑鼠移開也不消失;沒有「指標點擊不取得焦點」的設定 | M1 實機:點過 FPS 讀數後的截圖 `target/ui-m1/after3.png` | 小(HUD 上的按鈕點一下就一直帶著焦點框) | 暫時接受;建議 widget 屬性 `focusable=false` 或只在鍵盤導覽時畫焦點框(focus-visible) | 已證實 |
| G-17 | `render_to_texture` 每次呼叫都重新建立 GPU 資源:globals uniform buffer 與 bind group,以及每個繪製批次的 vertex/index buffer(`axiom-ui-render/src/wgpu_renderer.rs` `render_cmds_into` 內的 `create_buffer_init`)。畫面沒變也一樣,沒有可重用的 buffer 或「沒變就不重畫」的路徑 | M1 的 FPS 讀數每幀都走這條路(讀碼確認;Codex M1 審查指出)。M2 切片 5 量測(release,1280×720,300 幀,`cargo run --release -p axiom-runtime --example content_hud_bench`):內容 HUD 的 `render` 每幀 CPU 1.25 ms(adv)/ 1.76 ms(axiom-town),配置 1999 / 3301 次、0.54 / 0.83 MB;等 GPU 完成 2.08 / 2.78 ms。同場景 egui 的 pass + tessellate 0.07 / 0.15 ms、171 / 476 次配置(不含 egui 的 GPU 繪製,階段不完全相同)。宿主的 `prepare` 畫面沒變時 0.004 ms、24 / 28 次配置(組 snapshot),每幀重新排版時 0.05 / 0.16 ms | 卡(違反「熱路徑不每幀配置」;HUD 或編輯器面板越多,每幀配置越多) | 暫時接受(在 16 ms 預算內;M2 仍依此每幀重畫);M3 外掛 HUD 前評估改成畫到快取 texture、只在內容變動時重畫;建議 SDK 重用 buffer(ring buffer)並提供 dirty 查詢 | 已證實 |
| G-18 | `UiSession` 的嵌入 renderer 只依 texture format 快取,沒有綁定或檢查 device;換了 wgpu device(重建 renderer、裝置遺失後重建)再用同一個 session 繪製,wgpu 會因為 bind group layout 屬於舊 device 而 panic。沒有「釋放/重建 GPU 資源」的 API | M1 Codex 審查第 8 輪(讀碼確認 `ensure_embedded_renderer` 只比較 format) | 卡(裝置遺失後的復原只能整個重建 session,連同狀態) | `UiHost` 記住 device,換 device 時回傳錯誤,要求建立新的 host;建議 SDK 的快取鍵加入 device,或提供 `release_gpu_resources()` | 已證實 |
| G-19 | 嵌入 renderer 的 1×1 白色備用 texture 用目標的 format 建立,卻固定上傳 4 個位元組(`[255,255,255,255]`,`bytes_per_row` 4);目標若是 HDR(`Rgba16Float`)等非 8-bit RGBA/BGRA format,wgpu 驗證失敗而 panic,不是回傳錯誤 | M1 Codex 審查第 10 輪(讀碼:`wgpu_renderer.rs` 約 1025–1050 行) | 卡(不能直接畫在 HDR 目標上;要畫到 8-bit 中間 texture 再合成) | `UiHost::render` 只接受 8-bit RGBA/BGRA 目標,其他回傳錯誤(視窗 surface 都屬於這幾種);建議 SDK 依 format 產生備用 texel,或備用 texture 固定用 `Rgba8Unorm` | 已證實(讀碼) |
| G-20 | 建立 session 時同步載入字型:候選清單寫死 `C:\Windows\Fonts\…` 等路徑,一個都找不到(Windows 不在 C:、精簡系統)就同步掃描整個系統字型目錄;沒有由宿主提供字型、延後載入或在多個 session 間共用字型資料庫的 API | M1 Codex 審查第 12 輪(讀碼:`axiom-ui-render/src/text.rs` 約 100–155 行);本機量測建立 `UiHost::fps_hud()` 3–7 ms、第一次排版 < 0.5 ms(debug) | 小卡(本機在 16 ms 內;非標準安裝的掃描時間未量測;每個 session 各自載入一次) | `UiHost` 在 `resumed` 同步建立;M2 起有多個 session 前需要共用字型或背景載入 | 已證實(讀碼),掃描路徑未量測 |
| G-21 | `lower_to_display_list` 把所有 widget 畫成一份平鋪的 DisplayList,沒有每個 widget 的 `Group`/`Layer`,也不回報每個 widget 的指令範圍;宿主無法對單一 widget 套用透明度、位移或縮放,`ui.document` 的 effects(fade、slide、scale、pulse、shake)做不出來 | M2 勘查(讀碼:`lowering.rs` 的 `draw_widget` 直接 push 指令) | 卡(遊戲 HUD 的 effects 只能顯示最終狀態) | 使用者決定(2026-12-20):降級,widget 顯示最終狀態。number roll 原本打算由引擎改 snapshot 的 variables 達成,切片 5 讀碼後放棄:egui 只改那一個 widget 顯示的數字(`ui_effects::Visual::number`),條件與其他綁同一變數的 widget 仍用真正的值,改 variables 會讓它們一起變;依使用者 2026-12-22 的規則記錄後跳過,目前顯示變數的最終值。建議 snapshot 接受每個 widget 的顯示數字覆寫;UI Editor 畫布(egui,到其批次)仍可預覽。建議 adapter 依 widget 包 `Layer`(opacity)+ `Group`(matrix),或接受每個 widget 的 transform/opacity 覆寫 | 已證實(讀碼) |
| G-22 | `FontSystem::load_font_bytes(family, bytes)` 忽略 `family`(參數是 `_family`),字型只能用檔案內部的 family 名稱找到;adapter 把 theme 文字類別的 `font`(`ui.document` 的字型 ID)直接當 family 名稱輸出,所以內容自帶的字型永遠對不到,退回系統字型 | M2 勘查(讀碼:`text.rs` 187–195、`map_family` 431;`lowering.rs` 1034) | 卡(內容字型不能用 ID 引用) | 引擎轉換文件時把字型 ID 換成該字型檔內部的 family 名稱;建議 `load_font_bytes` 登記別名,或 adapter 接受 ID→family 對照表 | 已證實(讀碼) |
| G-23 | adapter 的 `UiDocument` 有 `session_controls` 與 `flow` 欄位,`lower_to_display_list` 卻不使用:不畫存檔/讀檔/語系按鈕,未放置的 widget 一律直排(`flow: true` 應該由左到右換行);也不畫沒綁定 `{kind: prompt}` 時的預設互動提示 | M2 勘查(讀碼:`uidoc.rs` 有欄位,`lowering.rs` 無引用;引擎 `bound_ui.rs` 的 `session_controls`、`Flow::Wrap`、預設 prompt) | 卡(這些要宿主另外畫) | 宿主把這些當成文件自己的 widget 與 panel 加進轉換後的文件(ID 前綴 `axiom.hud.`;M2 切片 3,`content_hud.rs` 的 `add_extras`):存讀檔/語系按鈕在右上角一排(egui 在有底部面板時放在面板頂端)、預設 prompt 在畫面中央下方、錯誤與最後一行輸出在底部面板;`flow` 仍未支援。建議 lowering 支援這兩個欄位與預設 prompt | 已繞過(`flow` 除外) |
| G-24 | 進度條的 `flash`(低於門檻時閃爍,`ProgressFlash`)在 adapter 的 schema 裡,但 lowering 沒有畫 | M2 勘查(讀碼:`lowering.rs` 無 flash;引擎 `bound_ui.rs` 997–1017 依時間閃爍) | 小(血條低時不閃) | 宿主無法事後補(同 G-21,沒有每個 widget 的指令範圍);降級顯示不閃;建議 snapshot 帶時間、lowering 支援 flash | 已證實(讀碼) |
| G-25 | `lower_to_display_list` 每次呼叫都重新展開模板、驗證、排版、配置一份新的 DisplayList,沒有增量或快取 API | M2 設計(讀碼:函式開頭 `expand_templates` + `validate_expanded`) | 卡(違反引擎「熱路徑不每幀配置」的規則) | 宿主在 snapshot 與視窗大小沒變時重用上一幀結果;實際成本待量測 | 待證實(量測) |
| G-26 | display list 路徑沒有鍵盤導覽:modal page 的方向鍵/Tab 切換焦點、Enter/Space 觸發都要宿主自己做(G-2 的互動缺口的鍵盤部分) | M2 勘查(引擎 `bound_ui.rs` 的 modal 焦點規則) | 卡 | 宿主依 observation 的按鈕順序實作焦點循環並自己畫焦點框(G-7、G-36;M2 切片 3,實機:axiom-town 暫停頁 ↓ 後 Enter 開啟設定頁);建議 adapter 提供焦點順序與導覽。M2 審查第 3 輪補上沒有 modal 頁時的 Tab/Enter;滑桿仍不能用鍵盤調整(egui 可以) | 已繞過(滑桿除外) |
| G-27 | `UiRuntimeSnapshot::animation_reads` 以 (實體, 欄位) 為鍵,沒有 `param`:同一實體的兩個 `param` 讀取(不同參數)會互相覆蓋,條件的結果可能和引擎不同 | M2 切片 1(讀碼:`lowering.rs` 的 `eval_operand` 只用 entity 與 field;引擎 `AnimationRead` 有 `param`) | 小(目前沒有出貨內容在 HUD 條件裡讀 param) | 引擎照填,同鍵後者覆蓋;建議鍵加上 param | 已證實(讀碼) |
| G-28 | `Choices` widget 在 `LayoutObservation` 只有一個整體矩形,每個選項按鈕的矩形不回報;宿主做點擊判定時要照抄 lowering 裡的分割公式(間距 6、最小高度 28,乘縮放) | M2 切片 1(讀碼:`lowering.rs` 約 1069–1077 行) | 卡(公式一改,點擊就會對不上) | 宿主照抄公式並用測試釘住;建議 observation 回報每個選項的矩形 | 已證實(讀碼) |
| G-29 | snapshot 沒有「互動停用」狀態,lowering 也不讀 theme 按鈕類別的 disabled 外觀:遊戲暫停或開著 console 時,egui 把按鈕與選項畫成停用(灰),Axiom UI 照常畫成可按 | M2 切片 1 實機截圖(`target/ui-m2/before/start.png` 對 `after/start.png`,ADV 暫停中);讀碼:`lowering.rs` 無 disabled | 卡(看起來能按其實不能) | 待定:宿主無法事後改單一按鈕外觀(同 G-21);可能的做法是暫停時不讓點、在 adapter 支援前接受外觀差異。建議 snapshot 加 `interactive: bool` 並畫 disabled 外觀 | 已證實 |
| G-30 | 文字在 adapter 裡再在地化一次,而且退回規則和引擎不同:找不到時依序試 `doc.locale`、`en`,引擎只看目前語系、找不到就顯示 key;`ending` 引擎顯示原值,adapter 會在地化。沒有「這段已經是解好的文字」的綁定 | M2 切片 1(讀碼:`lowering.rs` 的 `localize`、`resolve_text_binding`) | 小 | 引擎把 speaker、line、choices、prompt 先解好再給 adapter(已解的文字剛好等於某個 key 時才會再被換掉);`ui.document` 的 key 綁定仍由 adapter 解,退回規則的差異待對照測試量出 | 已證實(讀碼) |
| G-31 | 顯示清單沒有變也要整份重畫:`AxiomWgpuRenderer::render_to_texture` 每次都重新排字、細分圖形、上傳頂點並提交,沒有「清單沒變就重用上一幀 GPU 資料」的 API;內容 HUD 每幀都要重畫(畫面每幀都由 3D 重畫) | M2 切片 2 實機量測(`content/adv`,1805×950、縮放 1.5,debug 執行檔,Axiom UI 各 crate 依 `profile.dev.package."*"` 為 opt-level 2):清單不變時 `render_to_texture` 每幀 2–4 ms,偶有 5–9 ms,一次 39 ms;重新排版 `lower_to_display_list` 只在狀態變時跑,0.06–0.27 ms;首次畫新字 88 個字形上傳 9.8 ms | 卡(16 ms 預算的 1/8–1/4 給一個靜態 HUD) | 宿主只在 snapshot 或視窗變時重新 lowering(已做);繪製本身無法省。release 數字待量。建議 renderer 快取上一幀的細分結果與頂點緩衝,清單相同時只重送 draw call | 已證實(量測,debug) |
| G-32 | 按鈕的命令只能是遊戲命令(`RuntimeCommand`),沒有宿主動作(存檔、讀檔、退出):宿主加進文件的按鈕要填一個不會被執行的假命令,再用 ID 自己判定點擊 | M2 切片 3(`content_hud.rs` 的 `host_button`) | 小 | 填 `call axiom.host save/load`,點擊由宿主依 ID 對應 `Action::Save`/`Load`;建議 widget 可帶宿主動作名稱 | 已繞過 |
| G-33 | 按鈕沒有「選取中」狀態:egui 的語系按鈕用 selectable label 標出目前語系,Axiom UI 的語系按鈕看不出哪個是目前的 | M2 切片 3(讀碼:`Widget::Button` 與 `draw_button_visual` 無 selected) | 小 | 接受外觀差異;建議 snapshot 或 widget 加 `selected` | 已證實(讀碼) |
| G-34 | 宿主無法把內容放進 adapter 自己合成的區塊(底部 `legacy_bottom_panel`、region 面板),也無法決定它們的順序;模板展開的 widget 一律排在文件 widget 之後;沒有可見子項的 panel 仍畫背景 | M2 切片 3(讀碼:`lowering.rs` 的合成 panel、`layout_and_draw_panel` 先畫底再算子項) | 卡 | 存讀檔一排改放右上角自己的 panel(文件已有右上 region 時加入該 region);預設 prompt 的 panel 只在有 prompt 時臨時加進文件再 lowering;沒有可見子項的根 panel(egui 的 `panel_visible` 規則)每次 lowering 前暫時放到一個不開的頁面(文件頁數已滿時借一個關閉的頁面),lowering 後還原(切片 4,`content_hud.rs` 的 `park`;頁面的 panel 與巢狀子 panel 沒有處理)。Axiom UI 支援後應拿掉這個繞法。建議 adapter 讓宿主指定插入位置、沒有可見子項時不畫 panel | 已繞過(待 Axiom UI 後移除) |
| G-35 | 滑桿沒有拖曳或「位置→數值」的支援:宿主要自己依 observation 的 widget 矩形換算(adapter 把軌道畫成整個寬度),拖曳中的草稿值也要放進 `slider_values` 才看得到;標籤固定 `{:.2}` 格式,不看 step/整數 | M2 切片 3(讀碼:`lowering.rs` 的 `Widget::Slider` 繪製;`content_hud.rs` 的 `Drag::at`) | 卡(換算公式一改,拖曳就會對不上) | 宿主照抄軌道公式並用測試釘住(拖到 25%/75% 得到 snap 後的值);建議 observation 回報軌道矩形或 adapter 提供 `value_at(widget, x)` | 已繞過 |
| G-36 | 沒有焦點外觀:宿主自己在清單最後加一個描邊矩形當焦點框;egui 對有主題的按鈕改畫 hover 外觀,這裡做不到(同 G-7) | M2 切片 3(`content_hud.rs` 的 `place_ring`) | 小 | 宿主畫焦點框;建議 snapshot 加 `focused` 並依主題畫 | 已繞過 |
| G-37 | 圖片要宿主自己配 `ResourceHandle`、上傳、在換內容時釋放,沒有 handle 配置器;上傳只吃直通(非預乘)alpha,egui 的 `ColorImage` 是預乘,要再轉一次 | M2 切片 3(讀碼:`upload_rgba_texture`、image pipeline 用 `ALPHA_BLENDING`;`content_hud.rs` 的 `render`) | 小 | 宿主每次轉換文件換一代 handle(generation),繪製前上傳缺的、釋放舊的;建議 adapter 或 renderer 管理圖片資源 | 已繞過 |
| G-38 | lowering 沒有安全區/內縮(inset):視窗頂端被宿主的開發列佔住時,錨定在頂端的 panel 與 region 仍貼著視窗邊緣畫,蓋到開發列;egui 路徑會把頂端 region 往下移開(`bound_ui.rs` 的 `s.top + 10`) | M2 切片 3 實機截圖(`target/ui-m2/after/t1_pause.png`:axiom-town 左上 tracker 與右上存讀檔一排壓到開發列;只影響開發 Play,shipped player 沒有開發列) | 小 | 宿主以「視窗高度減開發列」的 viewport lowering,再把整份清單包進 `Group` 往下平移,observation 的矩形一起平移(切片 4,`content_hud.rs` 的 `below`;開發列高度由 egui 那一幀的 `available_rect` 量得,`UiState::hud_top`)。副作用:有 `theme.reference` 的文件依較矮的區域算縮放(720p 下約 0.969,egui 依整個視窗),置中的 panel 置中在開發列下方的區域;只在開發 Play。Axiom UI 支援 inset 後應改用它。建議 `lower_to_display_list` 接受 inset(縮放仍依整個視窗) | 已繞過(待 Axiom UI 後移除) |
| G-39 | observation 裡文字與按鈕的 widget 矩形是整欄寬(或整個 grid 格子),不是文字實際的寬度;egui 回報的是排出來的大小。`ui_layout` 的 widget 矩形因此和 egui 不同,widget 之間的 `ui_overlap`、widget 的 `ui_offscreen` 診斷也跟著不同(例:axiom-town 把 emotes 疊到對話框上時多報 `widget:line`/`widget:emote_pose` 重疊;開發 Play 下少報兩個 emote 出界) | M2 切片 4 兩條路徑對照(`crates/axiom-runtime/tests/content_hud_layout.rs`) | 小 | 對照測試只比 region 與 panel 的診斷,widget 的不比;建議 observation 回報內容的實際大小(或另給 content rect) | 已證實 |
| G-40 | region 一律畫成寬 280 的直欄:沒有 egui 各 region 的最大寬度(上 760、下 900、左右 240 等),也沒有 `top`/`bottom`/`left`/`right` 由左到右換行排列(`bound_ui.rs` 的 `anchor`、`Flow::Wrap`);Axiom UI 的版面也沒有會換行的 row。RTS 的頂部與底部列因此變成畫面中間高 330–340 的直欄 | M2 切片 4 兩條路徑對照(rts 1280×720:egui 頂部 497×43、底部 503×69;Axiom UI 兩個都是 280 寬、341 與 328 高;實機 `target/ui-m2/after/s4_rts.png`:頂部列成為畫面中央的長直欄,最後一項被底部按鈕蓋住,底部提示文字被切掉) | 卡(RTS、street 的 HUD 難用) | 使用者決定先降級並記錄,不在宿主模擬(2026-12-22);對照測試不比 region 的位置。建議 adapter 依 region 套用 egui 的寬度與排列,並提供會換行的 row 版面 | 待 Axiom UI |
| G-41 | 文字 widget 排版時一律當成一行(高度 `size * 1.35`,`measure_child`),繪製時卻帶 `max_width` 讓 renderer 折行:折出的第二行超出自己的矩形,壓到下一個 widget,observation 的矩形也少算了高度。未放置 widget 的底部面板寬度是視窗的 72%(egui 是全寬),長句因此更容易折行 | M2 切片 5 的 m1 smoke 截圖(`content/adv` 英文存檔 `english`:對話第二行「you help me find her?'」與下一行「Investigation progress」重疊;egui 基準同一存檔全寬一行,不重疊) | 卡(長句、英文、較窄視窗的對話文字會互相蓋住) | 依使用者規則記錄後跳過,不在宿主模擬 | 待 Axiom UI |
| G-42 | `TreeView` 的列是 `depth:icon:label` 字串,選取值就是標籤文字,同名的兩列分不出來;沒有展開/收合的行為(只有圖示字元)、圖示只有幾種固定字元、單選、不能拖曳或就地改名 | `60d7866` 讀碼(`standard_widgets.rs`);M5 Hierarchy 會用到 | 做不到(Hierarchy 的同名物件) | 建議列帶穩定 ID、展開狀態、圖示、多選與拖放事件 | 待證實 |
| G-43 | 沒有 tooltip:只有擴充點 `emit_overlay_cmds_ctx` 的說明提到,沒有任何元件或屬性提供 | `60d7866` 全庫搜尋;現有編輯器約 150 處用 `on_hover_text`、`on_disabled_hover_text` | 卡 | 建議加通用屬性 `tooltip`,停用的元件也顯示 | 待證實 |
| G-44 | 沒有可拖曳改值的數字欄位;catalog 列了 `NumberInput`,但 `register_standard_widgets` 沒有對應的實作 | `60d7866` 讀碼(`standard_widgets.rs`)、`catalog.rs` 1317;現有編輯器 18 處 `DragValue` | 卡(Inspector 的主要操作) | 建議實作 `NumberInput`(拖曳、輸入、範圍、步進),並區分拖曳中與完成 | 待證實 |
| G-45 | 沒有元件之間的拖放:`dragstart` 只在 behavior 層派送事件,沒有資料內容、放置目標與接受判斷;`on_file_drop` 只處理作業系統的檔案 | `60d7866` 讀碼(`behavior.rs`、`axiom-ui/src/lib.rs`) | 做不到(拖素材到場景或欄位) | 建議提供拖曳資料、目標判斷與放置事件,並能跨到 `ViewportHole` | 待證實 |
| G-46 | `DockController` 有拖曳、停靠、浮動的資料操作,但沒有接上它的互動元件;AUL 的 `Dock` 其實是 `TabGroupWidget`,只能點選切換分頁 | `60d7866` 讀碼(`standard_widgets.rs`)、`dock.rs` | 卡(M4 要自己做 dock 的繪製與輸入) | 建議提供由 `DockController` 驅動的 dock 元件,每個 pane 可放子樹或 `ViewportHole` | 待證實 |
| G-47 | `ContextMenu` 是一層 `options` 字串:沒有子選單、快捷鍵文字、停用或勾選;右鍵只送出名稱固定的 `context_menu` action,位置要宿主自己處理 | `60d7866` 讀碼(`standard_widgets.rs`) | 卡 | 建議選單項目改成有結構的資料,並提供在游標處開啟 | 待證實 |
| G-48 | 沒有可收合區塊(Collapsing/Accordion) | `60d7866` 全庫搜尋;現有編輯器 8 處 `CollapsingHeader` | 小(可用按鈕加 `visible` 綁定代替) | 建議提供會記住狀態的收合元件 | 待證實 |
| G-49 | `TextArea` 的語法上色以整行為單位(`syntax_line_color`),不能逐字上色或標示錯誤位置 | `60d7866` 讀碼(`standard_widgets.rs`);現有 Shader 編輯器用 egui 的 `code_editor` 與自訂 `layouter` | 卡 | undo/redo、行號與搜尋標示已經有;建議接受逐段的顏色與底線 | 待證實 |
| G-50 | adapter 的底部面板沒有捲動,也沒有高度上限:內容比視窗高時往上長出視窗,上面的項目看不到也點不到(egui 是視窗高 87% 內的 `ScrollArea`) | M2 Codex 審查第 1 輪(對照 `bound_ui.rs` 的 `bound_document` 與 `content_hud.rs` 的 lowering);出貨內容 `content/adv` 在 1280×720 沒有遇到 | 做不到(小視窗或選項多的對話,可能選不到選項) | 依使用者規則記錄後跳過 | 待 Axiom UI |
| G-51 | 重疊診斷排除屬於頁面的根 panel,開啟中的頁面裡兩個 panel 重疊時 `ui_layout` 不回報 | M2 Codex 審查第 1 輪(讀碼:`compute_layout_diagnostics` 的 `page_owned_panels`) | 小(AI 檢查版面時看不到) | 依使用者規則記錄後跳過 | 待 Axiom UI |
| G-52 | 九宮格左右(或上下)邊距相加大於來源圖片時,renderer 拒絕整份清單(`invalid_nine_slice`);這種內容能通過引擎驗證,egui 也畫得出來 | M2 Codex 審查第 1 輪(讀碼:`preflight_cmds`;以 GPU 測試重現) | 小 | 畫不出來時整份 HUD 退回 egui,遊戲不會結束(`ContentHud::render_or_fail`) | 已繞過 |
| G-53 | 淡入淡出的字幕固定用 `sans` 字型置中,忽略 `caption_class` 的字型與陰影;進度直接取變數,不支援 `ticks` 的漸變 | M2 Codex 審查第 1 輪(讀碼:`lowering.rs` 的 ScreenFade) | 小 | 漸變由引擎算好後以變數傳入(`axiom.hud.fade`);字型與陰影接受差異 | 已繞過(字型、陰影除外) |
| G-54 | `FontSystem` 只能加入字型,不能移除或替換;重載改過的字型檔時,同一個 family 會同時有新舊兩份,選到哪一份不確定 | M2 Codex 審查第 2 輪(讀碼:`text.rs` 的 `load_font_bytes`) | 小 | 宿主在字型內容改變時重建 `FontSystem` 與 renderer(只在熱重載字型時發生;重建時間未量測) | 已繞過 |
| G-55 | 開啟中的非 modal 頁一律畫在底層面板與 region 之後,面板的 `z` 只在同一頁內比較;egui 把它們和底層面板一起依 `z` 排 | M2 Codex 審查第 5 輪(讀碼:adapter `lowering.rs` 的 `base_roots` 與 `open_pages`) | 小 | 無,依規則跳過。出貨內容沒有非 modal 頁;建議 adapter 把非 modal 頁的根面板併入底層一起依 `z` 排序,modal 頁才疊在上面 | 待 Axiom UI |
| G-56 | 條件的大小比較先把兩邊轉成 `f64`,超過 2^53 的整數會比錯;引擎以 `i64` 比整數 | M2 Codex 審查第 6 輪(讀碼:adapter `lowering.rs` 的條件比較、引擎 `gameplay.rs` 的 `Test::Ge`) | 小 | 無,依規則跳過;只影響超過約 9×10^15 的整數 | 待 Axiom UI |
| G-57 | 文字畫得偏低:adapter 給的 `y` 是基線(按鈕 `(h + size * 0.72) / 2`、文字 `size * 0.92`、進度條 `h * 0.72`),renderer 卻當成中線,再往下加 `ascent * 0.35` | M2 第 6 輪 smoke 截圖(`artifacts/m1-20261223-043432-893/before-key.png`:按鈕文字偏下、進度條的 `0%` 貼到底邊;讀碼:adapter `lowering.rs`、`wgpu_renderer.rs` 與 `cpu_ref.rs` 的 `baseline_y`) | 中 | 無,依規則跳過。滑桿等以中線給 `y` 的地方要一起核對 | 待 Axiom UI |
