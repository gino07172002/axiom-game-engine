# Axiom UI 缺口紀錄

把引擎的 UI 從 egui 換成 Axiom UI(`D:\Axiom_UI`)的過程中,遇到 Axiom UI 缺少的功能、做起來卡、或做不到的效果,都記在這裡。依使用者決定,這次遷移**不修改 Axiom UI**,只記錄。計畫見 [PLAN.md](PLAN.md)。

每一筆都要有實際的發生位置。只讀程式碼推測、還沒實際碰到的,標成「待證實」,證實或否定後更新狀態。

## 改善建議(給之後改 Axiom UI 用,依優先序)

依遷移時實際卡住的程度排列;每項對應下面紀錄的條目。

1. **`ui.document` 的互動與回饋**(G-2、G-7、G-26):讓 author 路徑保留版面並輸出可解析的命令,或在 display list 路徑提供命中查詢;snapshot 加 hovered/pressed/focused;提供鍵盤焦點順序與導覽。現在這些全部由引擎自己做。
2. **每個 widget 可套效果**(G-21、G-24):lowering 依 widget 包 `Layer`(opacity)與 `Group`(matrix),或接受每個 widget 的 transform/opacity 覆寫;支援進度條 flash。沒有它,HUD 的特效只能降級。
3. **字型**(G-22、G-20):`load_font_bytes` 登記別名(或 adapter 接受字型 ID→family 對照);字型資料庫可由宿主提供、在多個 session 間共用,並可背景載入。
4. **GPU 資源與裝置**(G-1、G-17、G-18、G-19、G-4、G-13):可傳入宿主的 encoder;buffer 重用;快取鍵加入 device 或提供釋放/重建;備用 texture 依 format 產生;首幀預熱 API。
5. **lowering 完整度與成本**(G-23、G-25、G-8):支援 `session_controls`、`flow`、預設 prompt;增量/快取 lowering;圖片可由 adapter 管理上傳。
6. **嵌入與平台**(G-14、G-5、G-15、G-16):桌面依賴改成 feature;嵌入不需要 `Window` 根節點;不派送事件的命中查詢;點擊後焦點框行為可設定。
7. **清單與表格**(G-9–G-12):虛擬化、增量更新、迴圈內固定 ID、逐列樣式。
8. **發佈**(G-3、G-6):打 tag/發佈版本;文件與已提交 API 一致。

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
| G-5 | AUL 根節點必須是 `Window`,嵌入成疊層時 `Window` 的標題字仍會畫在畫面中(S1 截圖左側中間的 "HUD") | S1 截圖 | 小(要繞) | 標題給空字串,或找不畫標題的根節點;建議嵌入模式提供不畫 chrome 的根 | 已繞過(M1 `ui_host.rs` 用 `Window #root ""`,實機截圖 `target/ui-m1/before.png` 沒有標題字) |
| G-6 | 已提交的 `e4077bd` 沒有 `UiSession::diagnostics`(README/QUICKSTART 寫的 API 有部分只在未提交的工作中) | S1 編譯 | 小 | 依固定 rev 的實際 API 寫;文件與已提交版本不一致 | 已證實 |
| G-7 | `lower_to_display_list` 的 `UiRuntimeSnapshot` 沒有 hover、按下、焦點、拖曳中的滑桿等互動狀態,繪製結果無法顯示按鈕回饋與鍵盤焦點 | S2 讀 `UiRuntimeSnapshot` 欄位(讀碼確認,尚未實作時碰到) | 卡(HUD 按鈕沒有 hover/按下效果,鍵盤操作看不到焦點) | 宿主在 display list 上自己疊加回饋框;建議 snapshot 加入 `hovered`/`pressed`/`focused` widget ID | 待證實 |
| G-8 | `lower_to_display_list` 的 image 需要宿主先上傳 texture 並傳入 `UploadedTextureInfo`,沒有給的 image 畫成空框(`adv-A.png` 上方) | S2 | 小 | 宿主上傳 `ui.document.images` 的圖再傳入 | 已證實 |
| G-9 | `for` 迴圈產生的列沒有虛擬化:每幀成本隨列數線性成長(1,000 列 5.28 ms、4,000 列 14.06 ms,steady p50;egui 的 `show_rows` 只畫看得到的列) | S3 Console(`target/ui-spike/s3`,依賴 opt-level 2) | 卡(Console 上限 2,000 列以上、Hierarchy、Assets 都會超出 16 ms) | 長清單改用虛擬化的 `TableView`,或在引擎端以 `WidgetPaintProvider` 自訂虛擬化的列元件 | 已證實 |
| G-10 | 清單狀態只能整份替換:新增一列要 `set_state` 整個 `List`(1,000 列 16.2 ms、4,000 列 31.8 ms,含 render) | S3 | 卡(Console 每幀可能新增訊息) | 限制每幀更新次數、只送可見範圍;建議 SDK 提供 list append/splice 的 patch | 已證實 |
| G-11 | 迴圈內不能有固定 ID(`static_id_in_loop`),而 action 參數不會解析迴圈變數:`-> open(@row.seq)` 送出的是字面字串 `"@row.seq"`;點到的是匿名 ID(`anon_0_1_0_0_0`),宿主無法得知點的是哪一列 | S3 點擊 Console 的一列 | 做不到(以 `for` 做的可點擊清單無法知道點了哪一項) | 用 `TableView`/`ListBox`/`TreeView` 的選取綁定(值為第一欄),或自訂元件;建議 action 參數支援迴圈項目的綁定 | 已證實 |
| G-12 | `TableView` 的列只是字串:不能逐列設定顏色、圖示、徽章或連結,字型固定(前兩欄 sans、之後 monospace) | S3 讀 `TableViewWidget`(讀碼確認) | 卡(Console 的等級顏色、Problems 的嚴重度圖示、Hierarchy 的圖示都會消失) | 引擎端以 `WidgetPaintProvider` 自訂列元件 | 待證實 |
| G-13 | 第一次繪製含較多文字的畫面要 149 ms(同 G-4) | S3 第一次 render | 卡 | 同 G-4 | 已證實 |
| G-14 | 嵌入模式也會帶進桌面平台依賴:`axiom-ui` 無條件依賴 `axiom-ui-platform`,後者帶 `rfd`(檔案對話框)、`arboard`(剪貼簿);`axiom-ui-render` 帶 `cosmic-text`。沒有 feature 可以關掉,引擎的 headless/CLI 建置也會編譯它們 | M1 加依賴後 `cargo tree -p axiom-runtime -e normal -i rfd` / `-i arboard` | 小(建置時間與依賴面變大;第一次建置 `axiom-runtime` 約 10 分鐘,debug,含 Axiom UI 全部 crate) | 暫時接受;建議 SDK 把 platform 服務放到 default feature 後面,嵌入者可以關掉 | 已證實 |
| G-15 | 沒有「這一點有沒有落在可互動元件上」的查詢:`pointer_event` 一呼叫就會派送事件,`consumed` 也不保證只在命中元件時為真。宿主要決定輸入給誰(Axiom UI 還是 egui/遊戲),只能自己列出可互動元件的 ID,再逐一用 `layout_rect` 比對 | M1 `ui_host::UiHost::claims`(手動維護 `FPS_HUD_TARGETS`) | 卡(每份 HUD 都要多維護一份 ID 清單,漏列就點不到;M4 的 dock 與 `ViewportHole` 分流會更麻煩) | 宿主維護清單;建議 SDK 提供不派送的 `hit_test(x, y) -> Option<author_id>`,並標出元件是否可互動 | 已證實 |
| G-16 | 按鈕被點過之後保留鍵盤焦點框(藍色外框),滑鼠移開也不消失;沒有「指標點擊不取得焦點」的設定 | M1 實機:點過 FPS 讀數後的截圖 `target/ui-m1/after3.png` | 小(HUD 上的按鈕點一下就一直帶著焦點框) | 暫時接受;建議 widget 屬性 `focusable=false` 或只在鍵盤導覽時畫焦點框(focus-visible) | 已證實 |
| G-17 | `render_to_texture` 每次呼叫都重新建立 GPU 資源:globals uniform buffer 與 bind group,以及每個繪製批次的 vertex/index buffer(`axiom-ui-render/src/wgpu_renderer.rs` `render_cmds_into` 內的 `create_buffer_init`)。畫面沒變也一樣,沒有可重用的 buffer 或「沒變就不重畫」的路徑 | M1 的 FPS 讀數每幀都走這條路(讀碼確認;Codex M1 審查指出) | 卡(違反「熱路徑不每幀配置」;HUD 或編輯器面板越多,每幀配置越多) | 暫時接受(M1 只有一個小元件);M3 外掛 HUD 前評估改成畫到快取 texture、只在內容變動時重畫;建議 SDK 重用 buffer(ring buffer)並提供 dirty 查詢 | 已證實 |
| G-18 | `UiSession` 的嵌入 renderer 只依 texture format 快取,沒有綁定或檢查 device;換了 wgpu device(重建 renderer、裝置遺失後重建)再用同一個 session 繪製,wgpu 會因為 bind group layout 屬於舊 device 而 panic。沒有「釋放/重建 GPU 資源」的 API | M1 Codex 審查第 8 輪(讀碼確認 `ensure_embedded_renderer` 只比較 format) | 卡(裝置遺失後的復原只能整個重建 session,連同狀態) | `UiHost` 記住 device,換 device 時回傳錯誤,要求建立新的 host;建議 SDK 的快取鍵加入 device,或提供 `release_gpu_resources()` | 已證實 |
| G-19 | 嵌入 renderer 的 1×1 白色備用 texture 用目標的 format 建立,卻固定上傳 4 個位元組(`[255,255,255,255]`,`bytes_per_row` 4);目標若是 HDR(`Rgba16Float`)等非 8-bit RGBA/BGRA format,wgpu 驗證失敗而 panic,不是回傳錯誤 | M1 Codex 審查第 10 輪(讀碼:`wgpu_renderer.rs` 約 1025–1050 行) | 卡(不能直接畫在 HDR 目標上;要畫到 8-bit 中間 texture 再合成) | `UiHost::render` 只接受 8-bit RGBA/BGRA 目標,其他回傳錯誤(視窗 surface 都屬於這幾種);建議 SDK 依 format 產生備用 texel,或備用 texture 固定用 `Rgba8Unorm` | 已證實(讀碼) |
| G-20 | 建立 session 時同步載入字型:候選清單寫死 `C:\Windows\Fonts\…` 等路徑,一個都找不到(Windows 不在 C:、精簡系統)就同步掃描整個系統字型目錄;沒有由宿主提供字型、延後載入或在多個 session 間共用字型資料庫的 API | M1 Codex 審查第 12 輪(讀碼:`axiom-ui-render/src/text.rs` 約 100–155 行);本機量測建立 `UiHost::fps_hud()` 3–7 ms、第一次排版 < 0.5 ms(debug) | 小卡(本機在 16 ms 內;非標準安裝的掃描時間未量測;每個 session 各自載入一次) | `UiHost` 在 `resumed` 同步建立;M2 起有多個 session 前需要共用字型或背景載入 | 已證實(讀碼),掃描路徑未量測 |
| G-21 | `lower_to_display_list` 把所有 widget 畫成一份平鋪的 DisplayList,沒有每個 widget 的 `Group`/`Layer`,也不回報每個 widget 的指令範圍;宿主無法對單一 widget 套用透明度、位移或縮放,`ui.document` 的 effects(fade、slide、scale、pulse、shake)做不出來 | M2 勘查(讀碼:`lowering.rs` 的 `draw_widget` 直接 push 指令) | 卡(遊戲 HUD 的 effects 只能顯示最終狀態) | 使用者決定(2026-12-20):降級,widget 顯示最終狀態;number roll 由引擎改 variables 達成;UI Editor 畫布(egui,到其批次)仍可預覽。建議 adapter 依 widget 包 `Layer`(opacity)+ `Group`(matrix),或接受每個 widget 的 transform/opacity 覆寫 | 已證實(讀碼) |
| G-22 | `FontSystem::load_font_bytes(family, bytes)` 忽略 `family`(參數是 `_family`),字型只能用檔案內部的 family 名稱找到;adapter 把 theme 文字類別的 `font`(`ui.document` 的字型 ID)直接當 family 名稱輸出,所以內容自帶的字型永遠對不到,退回系統字型 | M2 勘查(讀碼:`text.rs` 187–195、`map_family` 431;`lowering.rs` 1034) | 卡(內容字型不能用 ID 引用) | 引擎轉換文件時把字型 ID 換成該字型檔內部的 family 名稱;建議 `load_font_bytes` 登記別名,或 adapter 接受 ID→family 對照表 | 已證實(讀碼) |
| G-23 | adapter 的 `UiDocument` 有 `session_controls` 與 `flow` 欄位,`lower_to_display_list` 卻不使用:不畫存檔/讀檔/語系按鈕,未放置的 widget 一律直排(`flow: true` 應該由左到右換行);也不畫沒綁定 `{kind: prompt}` 時的預設互動提示 | M2 勘查(讀碼:`uidoc.rs` 有欄位,`lowering.rs` 無引用;引擎 `bound_ui.rs` 的 `session_controls`、`Flow::Wrap`、預設 prompt) | 卡(這些要宿主另外畫) | 宿主把這些當成文件自己的 widget 與 panel 加進轉換後的文件(ID 前綴 `axiom.hud.`;M2 切片 3,`content_hud.rs` 的 `add_extras`):存讀檔/語系按鈕在右上角一排(egui 在有底部面板時放在面板頂端)、預設 prompt 在畫面中央下方、錯誤與最後一行輸出在底部面板;`flow` 仍未支援。建議 lowering 支援這兩個欄位與預設 prompt | 已繞過(`flow` 除外) |
| G-24 | 進度條的 `flash`(低於門檻時閃爍,`ProgressFlash`)在 adapter 的 schema 裡,但 lowering 沒有畫 | M2 勘查(讀碼:`lowering.rs` 無 flash;引擎 `bound_ui.rs` 997–1017 依時間閃爍) | 小(血條低時不閃) | 宿主無法事後補(同 G-21,沒有每個 widget 的指令範圍);降級顯示不閃;建議 snapshot 帶時間、lowering 支援 flash | 已證實(讀碼) |
| G-25 | `lower_to_display_list` 每次呼叫都重新展開模板、驗證、排版、配置一份新的 DisplayList,沒有增量或快取 API | M2 設計(讀碼:函式開頭 `expand_templates` + `validate_expanded`) | 卡(違反引擎「熱路徑不每幀配置」的規則) | 宿主在 snapshot 與視窗大小沒變時重用上一幀結果;實際成本待量測 | 待證實(量測) |
| G-26 | display list 路徑沒有鍵盤導覽:modal page 的方向鍵/Tab 切換焦點、Enter/Space 觸發都要宿主自己做(G-2 的互動缺口的鍵盤部分) | M2 勘查(引擎 `bound_ui.rs` 的 modal 焦點規則) | 卡 | 宿主依 observation 的按鈕順序實作焦點循環並自己畫焦點框(G-7、G-36;M2 切片 3,實機:axiom-town 暫停頁 ↓ 後 Enter 開啟設定頁);建議 adapter 提供焦點順序與導覽 | 已繞過 |
| G-27 | `UiRuntimeSnapshot::animation_reads` 以 (實體, 欄位) 為鍵,沒有 `param`:同一實體的兩個 `param` 讀取(不同參數)會互相覆蓋,條件的結果可能和引擎不同 | M2 切片 1(讀碼:`lowering.rs` 的 `eval_operand` 只用 entity 與 field;引擎 `AnimationRead` 有 `param`) | 小(目前沒有出貨內容在 HUD 條件裡讀 param) | 引擎照填,同鍵後者覆蓋;建議鍵加上 param | 已證實(讀碼) |
| G-28 | `Choices` widget 在 `LayoutObservation` 只有一個整體矩形,每個選項按鈕的矩形不回報;宿主做點擊判定時要照抄 lowering 裡的分割公式(間距 6、最小高度 28,乘縮放) | M2 切片 1(讀碼:`lowering.rs` 約 1069–1077 行) | 卡(公式一改,點擊就會對不上) | 宿主照抄公式並用測試釘住;建議 observation 回報每個選項的矩形 | 已證實(讀碼) |
| G-29 | snapshot 沒有「互動停用」狀態,lowering 也不讀 theme 按鈕類別的 disabled 外觀:遊戲暫停或開著 console 時,egui 把按鈕與選項畫成停用(灰),Axiom UI 照常畫成可按 | M2 切片 1 實機截圖(`target/ui-m2/before/start.png` 對 `after/start.png`,ADV 暫停中);讀碼:`lowering.rs` 無 disabled | 卡(看起來能按其實不能) | 待定:宿主無法事後改單一按鈕外觀(同 G-21);可能的做法是暫停時不讓點、在 adapter 支援前接受外觀差異。建議 snapshot 加 `interactive: bool` 並畫 disabled 外觀 | 已證實 |
| G-30 | 文字在 adapter 裡再在地化一次,而且退回規則和引擎不同:找不到時依序試 `doc.locale`、`en`,引擎只看目前語系、找不到就顯示 key;`ending` 引擎顯示原值,adapter 會在地化。沒有「這段已經是解好的文字」的綁定 | M2 切片 1(讀碼:`lowering.rs` 的 `localize`、`resolve_text_binding`) | 小 | 引擎把 speaker、line、choices、prompt 先解好再給 adapter(已解的文字剛好等於某個 key 時才會再被換掉);`ui.document` 的 key 綁定仍由 adapter 解,退回規則的差異待對照測試量出 | 已證實(讀碼) |
| G-31 | 顯示清單沒有變也要整份重畫:`AxiomWgpuRenderer::render_to_texture` 每次都重新排字、細分圖形、上傳頂點並提交,沒有「清單沒變就重用上一幀 GPU 資料」的 API;內容 HUD 每幀都要重畫(畫面每幀都由 3D 重畫) | M2 切片 2 實機量測(`content/adv`,1805×950、縮放 1.5,debug 執行檔,Axiom UI 各 crate 依 `profile.dev.package."*"` 為 opt-level 2):清單不變時 `render_to_texture` 每幀 2–4 ms,偶有 5–9 ms,一次 39 ms;重新排版 `lower_to_display_list` 只在狀態變時跑,0.06–0.27 ms;首次畫新字 88 個字形上傳 9.8 ms | 卡(16 ms 預算的 1/8–1/4 給一個靜態 HUD) | 宿主只在 snapshot 或視窗變時重新 lowering(已做);繪製本身無法省。release 數字待量。建議 renderer 快取上一幀的細分結果與頂點緩衝,清單相同時只重送 draw call | 已證實(量測,debug) |
| G-32 | 按鈕的命令只能是遊戲命令(`RuntimeCommand`),沒有宿主動作(存檔、讀檔、退出):宿主加進文件的按鈕要填一個不會被執行的假命令,再用 ID 自己判定點擊 | M2 切片 3(`content_hud.rs` 的 `host_button`) | 小 | 填 `call axiom.host save/load`,點擊由宿主依 ID 對應 `Action::Save`/`Load`;建議 widget 可帶宿主動作名稱 | 已繞過 |
| G-33 | 按鈕沒有「選取中」狀態:egui 的語系按鈕用 selectable label 標出目前語系,Axiom UI 的語系按鈕看不出哪個是目前的 | M2 切片 3(讀碼:`Widget::Button` 與 `draw_button_visual` 無 selected) | 小 | 接受外觀差異;建議 snapshot 或 widget 加 `selected` | 已證實(讀碼) |
| G-34 | 宿主無法把內容放進 adapter 自己合成的區塊(底部 `legacy_bottom_panel`、region 面板),也無法決定它們的順序;模板展開的 widget 一律排在文件 widget 之後;沒有可見子項的 panel 仍畫背景 | M2 切片 3(讀碼:`lowering.rs` 的合成 panel、`layout_and_draw_panel` 先畫底再算子項) | 卡 | 存讀檔一排改放右上角自己的 panel(文件已有右上 region 時加入該 region);預設 prompt 的 panel 只在有 prompt 時臨時加進文件再 lowering;建議 adapter 讓宿主指定插入位置、沒有可見子項時不畫 panel | 已繞過 |
| G-35 | 滑桿沒有拖曳或「位置→數值」的支援:宿主要自己依 observation 的 widget 矩形換算(adapter 把軌道畫成整個寬度),拖曳中的草稿值也要放進 `slider_values` 才看得到;標籤固定 `{:.2}` 格式,不看 step/整數 | M2 切片 3(讀碼:`lowering.rs` 的 `Widget::Slider` 繪製;`content_hud.rs` 的 `Drag::at`) | 卡(換算公式一改,拖曳就會對不上) | 宿主照抄軌道公式並用測試釘住(拖到 25%/75% 得到 snap 後的值);建議 observation 回報軌道矩形或 adapter 提供 `value_at(widget, x)` | 已繞過 |
| G-36 | 沒有焦點外觀:宿主自己在清單最後加一個描邊矩形當焦點框;egui 對有主題的按鈕改畫 hover 外觀,這裡做不到(同 G-7) | M2 切片 3(`content_hud.rs` 的 `place_ring`) | 小 | 宿主畫焦點框;建議 snapshot 加 `focused` 並依主題畫 | 已繞過 |
| G-37 | 圖片要宿主自己配 `ResourceHandle`、上傳、在換內容時釋放,沒有 handle 配置器;上傳只吃直通(非預乘)alpha,egui 的 `ColorImage` 是預乘,要再轉一次 | M2 切片 3(讀碼:`upload_rgba_texture`、image pipeline 用 `ALPHA_BLENDING`;`content_hud.rs` 的 `render`) | 小 | 宿主每次轉換文件換一代 handle(generation),繪製前上傳缺的、釋放舊的;建議 adapter 或 renderer 管理圖片資源 | 已繞過 |
| G-38 | lowering 沒有安全區/內縮(inset):視窗頂端被宿主的開發列佔住時,錨定在頂端的 panel 與 region 仍貼著視窗邊緣畫,蓋到開發列;egui 路徑會把頂端 region 往下移開(`bound_ui.rs` 的 `s.top + 10`) | M2 切片 3 實機截圖(`target/ui-m2/after/t1_pause.png`:axiom-town 左上 tracker 與右上存讀檔一排壓到開發列;只影響開發 Play,shipped player 沒有開發列) | 小 | 待做:宿主以較矮的 viewport lowering 再用 `Group` 平移整份清單,或接受;建議 `lower_to_display_list` 接受 inset | 已證實 |
