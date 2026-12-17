# Axiom UI 缺口紀錄

把引擎的 UI 從 egui 換成 Axiom UI(`D:\Axiom_UI`)的過程中,遇到 Axiom UI 缺少的功能、做起來卡、或做不到的效果,都記在這裡。依使用者決定,這次遷移**不修改 Axiom UI**,只記錄。計畫見 [PLAN.md](PLAN.md)。

每一筆都要有實際的發生位置。只讀程式碼推測、還沒實際碰到的,標成「待證實」,證實或否定後更新狀態。

## 欄位

- **影響**:做不到(功能或效果拿不掉就無法完成)、卡(做得到但要繞,成本或品質變差)、小(不便)。
- **狀態**:待證實、已證實、已繞過(寫明怎麼繞)、上游已修(寫明 Axiom UI commit)。

## 紀錄

| # | 缺口 | 在哪裡碰到 | 影響 | 繞法 / 建議 | 狀態 |
|---|---|---|---|---|---|
| G-1 | `UiSession::render_to_texture` 只接受 `&wgpu::Texture` 並自己建立 command encoder,不能把 UI pass 錄進宿主已經在用的 encoder;每幀多一次 `queue.submit` | S1:每次呼叫自己 submit 一次;小 HUD 每幀 p50 0.54 ms(debug,依賴 opt-level 2) | 小(成本可接受,但無法與宿主的 pass 排在同一個 submit,也不能指定 view/mip) | 建議提供接受 `&mut wgpu::CommandEncoder` + `&wgpu::TextureView` 的版本 | 已證實 |
| G-2 | `axiom-ui-axiom-adapter` 的 `lower_to_display_list` 只產生繪製清單與版面觀察,沒有點擊判定或互動狀態;`ui.document` 的按鈕、滑桿、頁面切換要由宿主自己判定 | S2:以真實的 `content/axiom-town` 與 `content/adv` 測試。`lower_to_author_document` → AUL → `UiSession` 這條互動路徑:版面全失(region、anchor、theme、frame 都沒了,全部疊在左上角)、關閉的 pages 也畫出來、點 `pause_resume` 卻命中 `settings_master`、沒有任何 action 發出(按鈕的 action 名稱是序列化的 `RuntimeCommand` JSON);截圖 `target/ui-spike/s2/axiom-town-B.png` | 卡(`ui.document` 的互動要宿主自己做) | 繪製走 `lower_to_display_list`(與原本畫面一致,`axiom-town-A.png`),點擊由宿主用 `LayoutObservation` 的 widget 矩形判定,命令取自 `UiDocument` 本身;建議 adapter 讓 author 路徑保留版面並以可解析的 action 名稱輸出命令 | 已證實 |
| G-3 | Axiom UI 沒有發佈版本或 tag,工作目錄同時被修改(2026-12-18 有 10 個未提交的檔案);以 path 依賴引用時,`axiom-ui-widgets` 編譯失敗(`standard_widgets.rs:1367` 實作了 trait 沒有的 `ime_cursor_area_measured`) | spike S1 以 path 依賴建置時 | 卡(path 依賴不可用) | 以 git rev 固定(PLAN 決策 #1) | 已繞過 |
| G-4 | 第一次 `render_to_texture` 要 165 ms(建立 renderer、pipeline、字型與 glyph atlas),之後每幀 < 1 ms;SDK 沒有在畫第一幀之前預熱的 API | S1 第 0 幀 | 卡(超過 16 ms 主執行緒預算,開場或第一次開 HUD 會頓一下) | 宿主在載入畫面或啟動時先畫一幀到小的離屏 texture 預熱;建議 SDK 提供 `prepare(device, queue, format)` | 已證實 |
| G-5 | AUL 根節點必須是 `Window`,嵌入成疊層時 `Window` 的標題字仍會畫在畫面中(S1 截圖左側中間的 "HUD") | S1 截圖 | 小(要繞) | 標題給空字串,或找不畫標題的根節點;建議嵌入模式提供不畫 chrome 的根 | 已證實 |
| G-6 | 已提交的 `e4077bd` 沒有 `UiSession::diagnostics`(README/QUICKSTART 寫的 API 有部分只在未提交的工作中) | S1 編譯 | 小 | 依固定 rev 的實際 API 寫;文件與已提交版本不一致 | 已證實 |
| G-7 | `lower_to_display_list` 的 `UiRuntimeSnapshot` 沒有 hover、按下、焦點、拖曳中的滑桿等互動狀態,繪製結果無法顯示按鈕回饋與鍵盤焦點 | S2 讀 `UiRuntimeSnapshot` 欄位(讀碼確認,尚未實作時碰到) | 卡(HUD 按鈕沒有 hover/按下效果,鍵盤操作看不到焦點) | 宿主在 display list 上自己疊加回饋框;建議 snapshot 加入 `hovered`/`pressed`/`focused` widget ID | 待證實 |
| G-8 | `lower_to_display_list` 的 image 需要宿主先上傳 texture 並傳入 `UploadedTextureInfo`,沒有給的 image 畫成空框(`adv-A.png` 上方) | S2 | 小 | 宿主上傳 `ui.document.images` 的圖再傳入 | 已證實 |
| G-9 | `for` 迴圈產生的列沒有虛擬化:每幀成本隨列數線性成長(1,000 列 5.28 ms、4,000 列 14.06 ms,steady p50;egui 的 `show_rows` 只畫看得到的列) | S3 Console(`target/ui-spike/s3`,依賴 opt-level 2) | 卡(Console 上限 2,000 列以上、Hierarchy、Assets 都會超出 16 ms) | 長清單改用虛擬化的 `TableView`,或在引擎端以 `WidgetPaintProvider` 自訂虛擬化的列元件 | 已證實 |
| G-10 | 清單狀態只能整份替換:新增一列要 `set_state` 整個 `List`(1,000 列 16.2 ms、4,000 列 31.8 ms,含 render) | S3 | 卡(Console 每幀可能新增訊息) | 限制每幀更新次數、只送可見範圍;建議 SDK 提供 list append/splice 的 patch | 已證實 |
| G-11 | 迴圈內不能有固定 ID(`static_id_in_loop`),而 action 參數不會解析迴圈變數:`-> open(@row.seq)` 送出的是字面字串 `"@row.seq"`;點到的是匿名 ID(`anon_0_1_0_0_0`),宿主無法得知點的是哪一列 | S3 點擊 Console 的一列 | 做不到(以 `for` 做的可點擊清單無法知道點了哪一項) | 用 `TableView`/`ListBox`/`TreeView` 的選取綁定(值為第一欄),或自訂元件;建議 action 參數支援迴圈項目的綁定 | 已證實 |
| G-12 | `TableView` 的列只是字串:不能逐列設定顏色、圖示、徽章或連結,字型固定(前兩欄 sans、之後 monospace) | S3 讀 `TableViewWidget`(讀碼確認) | 卡(Console 的等級顏色、Problems 的嚴重度圖示、Hierarchy 的圖示都會消失) | 引擎端以 `WidgetPaintProvider` 自訂列元件 | 待證實 |
| G-13 | 第一次繪製含較多文字的畫面要 149 ms(同 G-4) | S3 第一次 render | 卡 | 同 G-4 | 已證實 |
