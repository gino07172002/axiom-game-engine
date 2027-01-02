# 風格化材質與美術管線(`render.toon`、`render.outline`、`render.decal`、模型熱重載)

> 工作線 W2d(2026-11-12),對應 `docs/gaps-paladin-night.zh-TW.md` 的 B5、E1、E2、E4、E5。
> 示範內容包:`content/style-lab`(第一方吉祥物 glb + 程序球體 + 兩張自繪 PNG)。

三個元件都掛在**有網格的實體**上(`animation.player` 匯入的 glTF / PMX,或 `render.geometry` 程序網格),
作用在內建網格 shader。沒有這些元件的物件畫面不變(所有新 shader 參數為 0 時走原本的分支)。

## `render.toon`(元件,capability `render`)

```json
{"bands":2,"softness":0.08,"threshold":0.05,"shadow_color":[0.56,0.5,0.72],
 "rim_color":[1,0.95,0.9],"rim_strength":0.35,"rim_power":4,
 "skin":{"wrap":0.45,"tint":[1,0.38,0.3],"materials":["skin","blush"]},
 "face":{"bone":"head","forward":[0,0,1],"blend":0.75,"materials":["skin","eye"]}}
```

| 欄位 | 範圍(預設) | 意義 |
|---|---|---|
| `bands` | 1..8(2) | 陰影色到全亮之間的亮度階數;1 = 兩色 |
| `softness` | 0..1(0.1) | 每一階邊緣的寬度,0 = 硬邊 |
| `threshold` | -0.9..0.9(0) | 陰影側結束的位置(光線餘弦,wrap 之後) |
| `shadow_color` | RGB 0..1 | 陰影側乘上的顏色(帶色相的陰影) |
| `rim_color` / `rim_strength` / `rim_power` | RGB、0..1(0.3)、0.5..16(4) | 邊緣光(Fresnel 次方,越大越細) |
| `materials` | 材質名稱(glTF `material.name`,PMX 材質名)或 primitive ID(`node/mesh/primitive`)清單(空 = 全部) | 這個外觀套在哪些 primitive(**逐 primitive / 材質群組**) |
| `skin` | `{wrap 0..1 (0.5), tint, materials}` | **皮膚透光的近似**:wrap lighting(光照延伸過明暗交界)+ 交界線附近一條染色帶。**不是次表面散射(SSS)**,沒有擴散、沒有厚度 |
| `face` | `{bone?, forward (0,0,1), blend 0..1 (1), materials}` | **臉部陰影控制(近似)**:臉部 primitive 的著色法線往 `forward`(在 `bone` 的空間,沒有就用實體空間)彎,臉上的明暗由頭的朝向決定,不會出現鼻子 / 眼窩的雜亂陰影。不是 SDF 臉部陰影貼圖 |

- 光照:每個太陽(directional)的 `N·L` 先經 wrap,再分成 `bands` 階;sun 0 的陰影貼圖也量化成硬邊;陰影側 = 環境光 × `shadow_color`。局部光(point / spot / area)、霧、色調曲線與一般網格相同。
- 世界沒有編寫燈光時(舊版平光),toon 以舊版固定主光分階。
- 編輯器 Unlit 顯示模式:toon 不作用(平塗底色)。
- 有 `render.material`(自訂 surface shader)的實體:由自訂 shader 決定光照,`render.toon` 不作用;描邊與貼花仍作用。
- 有 toon 的 primitive 不套 `render.surface` 反射。

## `render.outline`(元件)

```json
{"width":2.5,"units":"pixels","color":[0.08,0.05,0.12],"materials":[]}
```

- **反向外殼(inverted hull)**:把 primitive 再畫一次,頂點沿法線往外推,剔除正面,只留下輪廓外的一圈。
- `units: pixels`(預設)寬度 0..16 個實體像素,螢幕上固定粗細;`meters` 寬度 0..0.2 m,隨距離變細。
- 只畫**不透明** primitive(套用自訂材質的 alpha 之後;規則與投射陰影相同);mask / blend(頭髮卡片、透明)沒有外殼。
- 法線分裂的硬邊(方塊角)外殼會有缺口 — 反向外殼的已知限制。
- 雙面材質:glTF `doubleSided` 已由匯入器讀入、網格 pipeline 依它關閉背面剔除(`import/gltf.rs` `double_sided`、`mesh_render.rs` pipeline 選擇;本工作線只查證、未改)。**雙面 primitive 不畫外殼**:薄片沒有「內側」,繞向背對鏡頭的薄片,它的外殼會蓋住薄片本身(示範包第一次截圖時吉祥物的白色上衣與頭髮因此變暗,`outlined()` 規則與測試)。要描邊雙面的薄片,請在建模時做成有厚度的封閉體,或讓材質不是 doubleSided。
- 成本:每個有外殼的 primitive 多一次 draw(同一份頂點、同一個 bind group,一條新 pipeline `mesh outline pipeline`)。

## `render.decal`(元件;第二層貼圖)

```json
{"image":"emblem","blend":"alpha","opacity":1,
 "projector":{"bone":"chest","position":[0,0.07,0.12],"size":[0.11,0.11,0.2]}}
```

- `image`:`ui.document` 的圖片資產 ID(PNG,≤ 4 MiB、≤ 2048²;與 UI 圖片同一個解碼與預算)。世界驗證時檢查圖片存在(`unknown_image` 指向 `…/components/render.decal/image`);Assets 的 Find Usages / Rename 會找到這個欄位。
- 兩種貼法:
  - **UV**(沒有 `projector`):`rect: [u0,v0,u1,v1]` = 圖片蓋住網格 UV 的哪個矩形(glTF UV,v 向下)。需要網格有 UV。
  - **投影**(`projector`):在 `bone`(沒有就實體)空間裡的一個盒子(`position`、`rotation` 四元數、`size`),沿盒子 -Z 投影;圖片的左右 = 盒子 X,上下 = 盒子 Y。背向 +Z 的面不畫。跟著骨骼動(胸口徽章跟著身體轉)。吉祥物 glb 沒有 UV,所以示範用投影。
- `blend`:`alpha`(依圖片 alpha 蓋上)、`multiply`(乘,畫暗部細節)、`add`(加,發光)。`opacity` 0..1。`materials` 限定 primitive(空 = 全部)。
- 一個實體一層貼花(臉部的眼 / 眉 / 嘴 / 腮紅可以畫在同一張圖)。自訂材質(`render.material`)也套用(在 surface hook 之前疊到 base color)。
- 圖片解碼在 runtime 建置時(背景啟用 job),以檔案內容雜湊快取(最多 32 張);GPU 貼圖每個實體 + 模型一份,圖片換了才重建 bind group。

## 模型貼圖:共用、縮小層級、半透明的順序

- **內容相同的貼圖只上傳一份**,不管在哪個 GLB 裡、檔名是什麼(以解碼後的像素比對)。`observe` 的 `mesh_textures`:`textures` 張數、`bytes` 實際佔用、`separate_bytes` 每個模型各存一份時的量,`spare_models` 是留在顯存、但目前畫面沒用到的模型數。
- **離開畫面的模型先留在顯存**(`render.static_mesh` 等不變形的模型),轉頭回來不用重新上傳;額外佔用最多 256 MB,超過時先丟最久沒出現的。世界裡已經沒有的、貼圖剛換成壓縮版的,不會留。
- 每張貼圖在 GPU 上產生**完整的 mipmap**(多佔三分之一),取樣用三線性加 8 倍各向異性,斜看的地板與天花板不再閃爍。顏色在線性空間平均;法線平均後重新拉回長度 1;鏤空與半透明的顏色只平均看得到的部分,邊緣不會泛出底色。鏤空(`MASK`)的形狀一律讀原尺寸的 alpha,遠處的圍網不會變細或消失。自訂材質(`render.shaders`)鏤空時連顏色也讀原尺寸,因為它可能用任何一個通道決定形狀。貼花圖沒有 mipmap。
- 貼圖在背景**壓縮**成原來的四分之一(顏色、金屬、粗糙、遮蔽用 BC7,法線用 BC5),畫面照常先用原圖,壓好之後每幀換掉一部分。
  - 結果存在資料庫旁的 `<資料庫檔名>.textures/`,以像素內容為鑰匙,下次開啟直接讀;超過 256 MB 時刪掉最久沒用的。整個資料夾可以隨時刪除,不影響世界。
  - 保留原樣的:邊長不是 4 的倍數、小於 4,096 像素、壓縮後均方根誤差超過 5/255(雜訊之類),以及顯示卡沒有 BC 格式時的全部貼圖。貼花圖、介面圖片與 `render.shaders` 自己的圖片不壓縮。
  - 壓縮版上了顯卡之後,**原始像素不再留在主記憶體**,只留原本的圖檔(PNG、JPEG);烘焙、縮圖或另一種用途要用時再解碼。這些貼圖沒有模型在用時仍留在顯卡上,另外最多 128 MB;超過而被丟掉的,再出現的那一幀要在主執行緒解碼一次。照舊留著像素的:保留原樣的貼圖、程式產生的貼圖、圖檔超過像素一半大小的。`observe` 的 `mesh_textures.from_file` 是像素已不在主記憶體的張數。
  - 玩家設定 `quality.compress_textures`(預設開)可以關掉,只影響之後才載入的模型;作者用 `settings default quality.compress_textures false` 給預設值。
  - `observe` 的 `mesh_textures` 另有:`compressed` 目前壓縮的張數、`waiting` 還在等的張數,以及啟動以來的 `encoded`(新壓的)、`from_cache`(讀快取的)、`kept`(保留原樣的)、`failed`、`worker_ms`;結果存不進去時有 `cache_problem`。編輯器的狀態列在壓縮時顯示剩幾張。
  - 剛載入的幾秒內,畫面會從原圖換成壓縮的。要每次一樣的截圖用 `wait: settled`,它會等換完;等固定幀數的截圖,有沒有快取可能差一點點。
- `hidden` 藏起來的零件**不佔繪製位置**。同時顯示的零件上限是 65,536;緩衝區從 8,192 個位置開始,不夠時加倍。
- 半透明的零件和方塊**由遠到近畫**,和清單順序無關;以每個零件的範圍框中心比較,距離一樣時照世界的順序。攝影機在範圍框裡面時(天空穹頂)以框的半對角線比較,所以會排在它裡面的東西之前。互相穿插的半透明面仍然分不出先後;前後交疊的**大片**玻璃,斜看時前面那片的中心可能比較遠而先畫,把大片玻璃依窗格拆成幾個零件就不會。

## 模型熱重載(缺口 E4)

| 入口 | 行為 |
|---|---|
| 協定 `{"op":"reload_assets"}` | 開始一次重載,立刻回覆 `{ok, started, job}`;結果在 `observe` → `assets_reload.last` |
| `{"op":"reload_assets","watch":true\|false}` | 開 / 關檔案監看:每秒在主執行緒 `stat` 一次每個模型檔與它資料夾裡的檔案(大小 + 修改時間;第一次看到的檔案不算變更;跨 revision 保留),有變就自動開始重載。世界沒有模型或模型超過 64 個時回錯誤。`observe` 的 `assets_reload.watch_poll_ms_max` 記錄最慢一次輪詢 |
| `{"op":"reload_assets","cancel":true}` | 取消執行中的重載 |
| 編輯器 Assets ▸ Reload Changed Models(`asset.reload`)、Watch Model Files(`asset.watch on\|off`) | 同上(`editor_view {command}` 也可) |

- 背景 job(`asset_reload`,60 秒 watchdog、可取消、進度 = 已雜湊的檔案數 / 檔案數 + 1、出現在編輯器狀態列的 jobs 與 `observe`):
  1. 對世界的每個模型算內容雜湊(模型檔位元組串流 + 匯入選項 + 同資料夾其他檔案的路徑 / 大小 / 修改時間,FNV-1a;和匯入快取的鍵同一組輸入,所以 glTF 的 `.bin`、貼圖改了也算),檔案之間檢查取消。
  2. 有任何雜湊和上次接受的不同(第一次一律視為不同)→ 在 worker 上建一個新的 runtime(匯入快取只對內容變了的檔案失效)。
- 主執行緒(下一幀)用每個動畫實體的資產**內容鍵**比較:
  - 第一次重載(還沒有基準)且內容鍵都一樣 → `unchanged`,什麼都不換;之後的重載只要雜湊和上次接受的不同就會建置。
  - 檔案變了但沒有動畫實體的內容鍵改變(例如只改了同資料夾的貼花 PNG,或模型只在之後才 spawn)→ 仍然 adopt 重建的 runtime(`reloaded`、`changed: []`),之後的 spawn 與建置都用新檔。
  - 有變、骨架相同(骨骼 ID 與父子關係依序一致)→ `reloaded`,像一次 revision 熱重載一樣 adopt:片段時間、控制器狀態、物理等照常延續。
  - 骨架變了 → `refused`(訊息指出實體與第一根不同的骨骼),原本的 runtime 不動。
  - job 期間有新的 revision 在啟用、或上一個 revision 啟用失敗還沒補上(`requested_rev != rev`)→ `superseded`(那次啟用本來就會載入新檔,也不能被重載蓋掉)。
  - 建置 runtime 這一步本身不能中途取消(和 revision 啟用相同),只受 60 秒 watchdog 限制;取消在檔案之間與建置前生效。
- 記錄:`assets_reload.last = {state, changed, files_changed, hash_ms, build_ms, adopt_ms, elapsed_ms}`,同一行也寫到 Console(`Assets reloaded (…) in N ms`)與編輯器狀態列。
- 限制:參考圖疊圖檢視(缺口 E4 的後半)沒有做;不在模型資料夾裡的貼花 PNG 不會被監看(貼花快取以內容雜湊判斷,下一次 runtime 建置就會讀到);樣式欄位裡的材質 / 骨骼名稱只能對已載入的模型檢查,所以打錯字是在 runtime 建置時報錯(錯誤指出元件欄位,上一個可用的 runtime 繼續跑),不是在提交時;`render.toon` / `outline` / `decal` 掛在沒有網格的實體上不作用、也不報錯。

## 量測:CPU 蒙皮佔比(缺口 E5,`rigorous-perf`)

方法:`cargo build --release -p axiom-runtime --example perf_bench`,`perf_bench --pack content/X`;3 輪,每輪三個內容包交錯執行;`step` = 一個 120 Hz 固定步(含動畫姿勢求值),`render_frame` = 每個畫出的幀從 runtime 抽出渲染資料(CPU 蒙皮 `skin::deform` 在這裡,每個 `animation.player` 每幀一次),`deform` = 只量 `skin::deform`(新增的 `skinning` 段:同一批 player 的資產、靜止姿勢,240 幀)。**release build、CPU 時間**;同一台機器同時有其他代理在編譯,數字偏高且抖動。GPU 時間不在此量測(MX150 目前每幀約 145 ms 卡在 present acquire,見計畫整合補記),截圖驗證是另一回事。

| 內容包 | player / 蒙皮頂點 | step p50(3 輪) | render_frame p50(3 輪) | deform p50(3 輪) | 中位數:deform / render_frame |
|---|---|---|---|---|---|
| style-lab | 3 / 29,040 | 0.011 / 0.006 / 0.005 ms | 0.82 / 0.68 / 0.58 ms | 0.57 / 0.44 / 0.45 ms | 0.45 / 0.68 = 66% |
| mascot | 2 / 19,920 | 0.004 / 0.003 / 0.003 ms | 0.79 / 0.51 / 0.50 ms | 0.57 / 0.31 / 0.40 ms | 0.40 / 0.51 = 79% |
| animator-lab | 1 / 9,120 | 0.004 / 0.004 / 0.004 ms | 0.23 / 0.24 / 0.22 ms | 0.23 / 0.24 / 0.26 ms | ≈ 100%(兩次量測同量級) |

結論:
- 在 runtime 的 CPU 工作裡,蒙皮確實是大宗(抽出渲染資料的 2/3 以上;固定步本身 < 0.02 ms)。約 15–25 ns / 頂點;缺口清單裡 18,550 頂點的角色估計 0.3–0.5 ms / 幀(**估計**,由每頂點成本外推,未用該資產量測)。
- 但它佔 16 ms 主執行緒預算約 2–4%,而實際幀時間由 GPU / present 等待主導(數百倍於此)。證據**不支持**「蒙皮主導幀時間」,所以**沒有做 GPU 蒙皮原型**。
- 沒量到的:渲染器端把蒙皮結果轉成頂點緩衝並上傳(`MeshRenderer::prepare` 每幀一個 Vec + `write_buffer`),以及 `skin::deform` 本身每幀的配置(render_frame 每幀 13–31 次配置,大多來自蒙皮的輸出 Vec 與矩陣表)。若之後角色數量增加,先做的應是重用蒙皮輸出緩衝(不配置),再考慮 GPU 蒙皮。

## 驗證紀錄

(見 `docs/plan-engine-next.zh-TW.md` 執行紀錄 W2d)