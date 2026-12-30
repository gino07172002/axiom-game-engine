# 烘焙光照貼圖:UV1 Baked Indirect(`render.lightmaps` + `render.lightmap`)

工作線 E3(計畫:`docs/plan-engine-gaps-e3.zh-TW.md`)。對應 Unity 的 **Baked Lightmaps、Mixed lights 的 Baked Indirect 模式**:引擎外烘好的間接光圖集取代內建 lit shader 的環境光 / IBL 漫射;直接光、點光 / 聚光、高光與自發光照樣即時計算。會改變的光(電燈、時段)用下面的「分層與權重」。AI 代理從 `discover lightmaps` 取得同一份流程,`discover unity_mapping` 有對照列。

圖集可以用 `axiom lightmap-bake` 烘(見「用引擎烘焙」),或在 Blender 等工具烘好,都以內容套件宣告。執行期不烘焙。

## 資料模型

```json
"resources": {
  "render.lightmaps": {"maps": {"room": {"path": "lightmaps/room.hdr"}}}
},
"entities": [
  {"id": "floor", "components": {
    "render.geometry": {"shape": "plane"},
    "render.lightmap": {"map": "room", "scale_offset": [0.5, 1, 0, 0], "intensity": 1}
  }}
]
```

| 欄位 | 說明 |
|---|---|
| `render.lightmaps.maps.ID.path` | 套件相對路徑,`.hdr`(Radiance RGBE,線性,建議)或 `.png`(8-bit,當作 sRGB 解碼成線性)。最多 32 張 |
| `render.lightmaps.weights.NAME` | `{value, keep}`:具名權重的起始值(0..16,預設 1)與是否在 0 時仍留在顯存(預設否)。最多 256 個。見「分層與權重」 |
| `render.lightmap.map` | 上面的 ID;不存在 = `unknown_lightmap` |
| `render.lightmap.scale_offset` | `[scale_u, scale_v, offset_u, offset_v]`,預設 `[1,1,0,0]`:圖集 uv = `TEXCOORD_1 * scale + offset`,UV 用 glTF 慣例(v 向下,原點在圖的左上)。意義同 Unity `lightmapScaleOffset`,但 Unity 是 v 向上:從 Unity 搬過來時 scale 與 offset_u 照抄,`offset_v = 1 - scale_v - unity_offset_v`(例:Unity `[1,0.5,0,0.5]` 上半 → `[1,0.5,0,0]`) |
| `render.lightmap.intensity` | 0..16,預設 1。0 = 沒有間接光(要回到環境光請移除元件) |
| `render.lightmap.weight` | 縮放這張圖的權重名;省略 = 固定 1 |
| `render.lightmap.layers` | 最多再加 3 層 `{map, scale_offset, intensity, weight}`,光相加 |
| `render.lightmap.ambient` | 權重名:保留多少環境光 / IBL 漫射;省略 = 0 |

元件只能放在 `render.static_mesh`(glTF,需要 `TEXCOORD_1`)或 `render.geometry`(程序幾何,UV1 = 表面展開;通常與 UV0 相同,但 `barycentric_uv: true` 時 UV0 改成每個三角形的重心座標,UV1 仍是表面展開)上;方塊 `render.mesh` 與骨架網格沒有烘焙光照,會被拒絕(`lightmap_owner`)。prefab 提供的網格也算。

## 分層與權重:會開關、會變化的光

光可以相加,所以**每一組一起變化的光烘一張圖**,不要替每種組合各烘一張:天空、走廊燈、房間燈三張圖,就涵蓋「走廊開或關 × 房間開或關」四種畫面。

畫面上的間接光 = Σ 圖 × `intensity` × 權重 + 環境光 × `ambient` 的權重。

```json
"render.lightmaps": {
  "maps": {"sky": {"path": "lightmaps/sky.hdr"}, "room": {"path": "lightmaps/room.hdr"}},
  "weights": {"room_lamp": {"value": 0, "keep": true}}
}
"render.lightmap": {"map": "sky", "layers": [{"map": "room", "weight": "room_lamp"}]}
```

執行中用動作切換(玩法規則、`runtime.bindings`、協定、外掛的 `queue_call` 都可以):

```json
{"kind": "call", "capability": "render", "action": "lightmap_weights",
 "args": {"weights": {"room_lamp": 1}, "duration": 0.5}}
```

- 每個權重從**目前的值**線性走到新值,`duration` 0..60 秒,預設 0(立刻)。淡化中途再送一次,就從當下的值轉向。
- `{"clear": true}` 讓遊戲改過的權重回到 `render.lightmaps` 寫的值,可以和 `weights`、`duration` 一起用。
- **時段**:日景與夜景各一張,權重一個往 1、一個往 0。白天只靠環境光、晚上才有燈光圖時,用 `ambient` 的權重把環境光淡出。
- 同一張圖可以用不同 `scale_offset` 放好幾層的內容;不過圖是整張載入的,會各自開關的層分成不同的圖才省得到顯存。
- **顯存**:權重 0 而且沒有 `keep` 的圖不載入;約 600 幀沒用到就釋放。第一次打開時圖在背景解碼,那一層會晚幾幀出現,其他層不受影響,暗房間也不會先閃一下環境光;`on_change` 探針可能因此多拍一次。開燈要立刻有反應就用 `keep`:這些圖不論物件在不在鏡頭內都留在顯存。
- **預算**算的是同時需要的圖。動作要求的組合(淡化時含淡出中的)放不下時回 `lightmap_budget`,什麼都不改;先把別的關掉,再送一個動作。圖的大小以這個世界建立時(開啟、重新開始、編輯、讀檔、重載到有變的圖)為準,執行中不再讀檔:在引擎外重烘變大的圖,沒有重載就打開時會記成 `over_budget`;刪掉的圖到下次建立前仍算原來的大小。讀不到檔頭或單邊超過 2048 的圖不佔預算,也不會讓動作失敗:那一層不顯示,原因在 `unused`(載入問題只列權重大於 0 的層)。
- 權重是模擬狀態:隨固定步前進、存進檢查點、重播結果相同;編輯內容熱重載後,遊戲改過的值保留;如果和編輯後需要的圖加起來超出預算,全部權重改用編寫的值(讀檔時圖變大了也一樣)。
- `on_change` 反射探針在淡化**結束後**重拍一次,不是每一幀。
- 每個像素多一次取樣是一層的成本;權重 0 的層不取樣。

外掛可以在 `extract` 直接改 `RenderFrame::lightmaps.weights`(依名稱排序)或 `MeshFrame::lightmap` 的 `layers`。畫面用權重的 `value`;要讓 `on_change` 探針跟著重拍,也要改 `settled`。這樣關掉的層,嚴格截圖仍要求它的圖讀得到。

## 代理流程(已實測)

以下序列在全新資料庫上照 `discover lightmaps` 執行並截圖驗證(E3 M4 驗收,證據見計畫的 M4 補記)。

1. **套件宣告圖集。** 套件目錄 = `manifest.json` + `world.json`(要有 `title`)+ 圖集檔(這裡是 `lightmaps/room.hdr`)。用 `--pack` 搭配一個會開啟世界的指令初始化**新的**資料庫,例如 `axiom --db w.sqlite --pack PACK query`(`discover` 不開資料庫,不算初始化):
   ```json
   // manifest.json
   {"id":"spike.lm","version":1,"world":"world.json","capabilities":{"core":1,"render":1}}
   // world.json
   {"schema_version":2,"id":"spike-lm","title":"Spike","capabilities":{"core":1,"render":1},
    "resources":{"render.lightmaps":{"maps":{"room":{"path":"lightmaps/room.hdr"}}},
                 "render.environment":{"ambient":{"mode":"color","color":[0.35,0.35,0.35],"intensity":1}}},
    "entities":[]}
   ```
   用 `apply` / `acl` 寫一個沒有套件宣告的路徑會被拒絕(`unverified_env_path`,和 `render.environment` 天空圖同一套來源檢查)。
2. **編輯(不要再帶 `--pack`)。**
   ```sh
   axiom --db w.sqlite --pack PACK acl -e 'create empty id=floor
   add floor render.geometry
   add floor render.lightmap
   create light directional
   create camera id=cam at=0,2,4 rot=-25,0,0'
   ```
   `add floor render.lightmap` 不帶 JSON 時預設 = 世界宣告的圖中**依字母排序的第一張**、`scale_offset [1,1,0,0]`、`intensity 1`;世界還沒宣告任何(有 `path` 的)圖時是 `no_default`,這時寫 `{"map":"ID"}` 也只會得到 `unknown_lightmap`:圖必須先在套件的 `world.json` 宣告,再以 `--pack` 初始化新資料庫(ACL / `apply` 寫入的路徑不被信任)。
3. **截圖 / 觀察。**
   ```sh
   AXIOM_PLAYER_NO_DIALOG=1 axiom --db w.sqlite play --port 0 --start --smoke-frames 30 --screenshot out.png
   ```
   輸出的 `lightmaps` 要看到 `bound_entities` = 掛上的數量、`unused` 是空的。`--port 0` 的 smoke 跑完就結束;要即時觀察,用固定 port 跑 `play --port 4242 --start`,另一個指令 `axiom --connect 127.0.0.1:4242 observe`(沒有 `--connect` 的 `observe` 只讀資料庫,沒有 `metrics.lightmaps`)。

> **陷阱:`play --pack DIR` / `editor --pack DIR` 會重新匯入套件並取代資料庫裡的世界**(`replace_world`),先前用 ACL 做的編輯會消失(revision 歷史還在,可 `undo`)。初始化之後一律不帶 `--pack`。

驗收時的 A/B:同一個世界 `set floor render.lightmap/intensity 0` 再截圖,球體背光面從圖集的顏色變成全黑(只剩直接光),證明顏色來自圖集。

## 世界必須編寫燈光

只有「有編寫燈光」的世界(有 directional `render.light`,或 `render.environment` 有 ambient / fog / sky)才走新的 lit 路徑並取樣光照貼圖。舊版外觀的世界會把每個掛了元件的物件記成 `unused.legacy_look`。

## 用引擎烘焙:`axiom lightmap-bake`

```sh
axiom --pack PACK lightmap-bake --job bake.json --out NEW_PACK
axiom --db new.sqlite --pack NEW_PACK play
```

在 CPU 上追蹤光線,把結果寫成一份**新的**套件:原套件的副本,加上 `lightmaps/<map>.hdr`、`render.lightmaps` 的宣告和每個目標的 `render.lightmap`。原套件不會改;`--out` 必須是還不存在的資料夾。同樣的輸入每次都得到同樣的檔案,與執行緒數(`--threads`)無關。要重烘時,從原套件再烘一次。

加上 `--cache DIR` 會把每一層的光存起來:改一盞燈只重算那一層;移動物件、改材質、改 `samples` 等會影響所有層的事則全部重算(報告的 `cached` 列出沿用的層)。換一個版本的 `axiom` 也會重算。這個資料夾不會自動清理,隨時可以刪;不能放在套件裡面。烘焙中按 Ctrl+C 就停,不會留下新套件。

```json
{"texels_per_meter": 16, "samples": 64, "bounces": 4,
 "targets": ["floor", "wall-*"],
 "exclude": ["door"],
 "layers": [{"map": "room", "environment": true, "lights": ["ceiling-*"], "direct": true}]}
```

| 欄位 | 說明 |
|---|---|
| `texels_per_meter` | 每公尺幾個圖素,預設 16。全部目標拼進一張圖,放不下(單邊 2048)就分成 `map`、`map-2`…;所有圖加起來超過 16M 圖素會報錯 |
| `samples` | 每個圖素射出幾條光線,預設 64。越多雜訊越少,時間等比增加 |
| `bounces` | 光最多被幾個表面反彈,預設 4,0 = 沒有反彈光 |
| `denoise` | 預設 `true`:去掉光線少造成的雜訊。只處理反彈光與環境光;燈的直接光本來就沒有雜訊,影子邊緣不受影響 |
| `targets` | 要烘的實體(`render.static_mesh` 或 `render.geometry`)。`*` 代表任何文字,以下的名單也是 |
| `exclude` | 烘焙時當作不存在的實體,例如會開的門、包住燈泡的燈罩 |
| `shared` | 選填,`[["chair-1", "chair-*"], …]`:每組只烘第一個寫到的,其他的顯示同一塊光。網格必須相同,適合光線差不多的重複物件 |
| `layers` | 1 到 4 層,各一張圖,光相加(見「分層與權重」)。一起烘和分開烘的結果相同,時間比分開少,因為光線只追一次 |
| `weight` | 選填,控制這一層的權重名。套件裡沒有這個權重時加上 `{"value": 1, "keep": true}` |
| `map` | `render.lightmaps` 的 ID,也是檔名 |
| `environment` | 烘環境光(`ambient` 的顏色、漸層或天空),會被物體擋住 |
| `lights` | 烘哪些 `render.light`(要是開著的) |
| `direct` | `false`(預設):只烘這些燈的**反彈光**,燈在遊戲裡照樣即時亮。`true`:連直接光和影子一起烘(影子邊緣在每個圖素裡取 16 點,所以是平滑的,但不會隨燈的大小變柔),並在新套件裡關掉這些燈,否則會亮兩次。**沒有烘的東西(角色、會動的物件、`render.mesh` 方塊)就再也照不到這盞燈**,沒有別的光時會全黑;有這種東西的地方用 `false`。報告的 `without_light` 列出它們 |

- **亮度和引擎一致**:燈的衰減、錐角、範圍、`clip` 用和著色器相同的公式;空曠處的環境光等於沒有光照貼圖時的環境光。但烘焙的燈一律有影子,也不受同畫面 32 盞的限制。
- **誰會擋光**:開著的 `render.static_mesh`、`render.geometry`、`render.mesh`,除了 `exclude`、有 `physics.body` 或 `animation.player` 的、`cast_shadow: false` 的,以及半透明的材質。會被動作或程式移動的東西要自己列在 `exclude`。離燈不到 `source_radius` 的東西不擋那盞燈。
- 單面材質的背面擋光但不反光。圖素的周圍大多是背面時,當作在物體裡面,改用旁邊的亮度;報告的 `inside` 是這種圖素的數量。
- **第二組座標(`TEXCOORD_1`)**:模型有就用它,必須在 0..1 之內且不重疊。沒有的 `.glb` / `.gltf` 會自動排一組,寫進**新套件裡的模型副本**(報告的 `models`):方向相近且相連的面攤成一塊,塊與塊之間留空。同一個模型的所有實體共用一組,依最小的那個留空,所以大小差很多的實體最好分成兩個模型檔。副本只增加資料,原有的位置、法線、材質、動畫不變;跨兩塊的頂點會重複,檔案因此變大。一個檔裡有的部分有、有的沒有時會報錯。
- **開關燈**:會開關的燈自己一層,寫 `weight` 和 `direct: true`;燈的直接光、影子、反彈光都在圖裡,用 `render.lightmap_weights` 開關。兩層都有同一盞燈(或都有環境光)時,兩層都要有 `weight`,否則會亮兩次而被拒絕。
- **材質**:反光的顏色取自基本色乘貼圖;`alphaMode: MASK` 的洞讓光通過,半透明(`BLEND`)整個讓光通過。
- **目前的限制**:自發光不發光;天空圖片(`equirectangular`)的光還不能烘;實體要寫在套件自己的 `world.json`,不能來自相依套件。

## 用 Blender 烘焙(E3 M5 已實測)

腳本 `D:\ref\scripts\bake_lightmap.py`(repo 外的工具鏈,Blender 5.2.2 實測)以 JSON 設定檔驅動,無頭執行;`--python-exit-code 1` 讓 Python 錯誤變成非 0 結束碼:

```sh
"D:/Blender 5.2/blender.exe" --background --factory-startup --python-exit-code 1 --python "D:/ref/scripts/bake_lightmap.py" -- bake.json
```

```json
{"glbs": ["D:/game/content/<game>/architecture.glb"],
 "box": {"min": [-19.4, 3.9, 4.45], "max": [-11.3, 9.3, 8.95]},
 "lights": [{"kind": "point", "position": [-15.2, 6.8, 7.5], "color": [1, 0.84, 0.72], "intensity": 4.4, "range": 16.5, "source_radius": 0.4},
            {"kind": "directional", "rotation": [0.0807, 0.9175, 0.3039, -0.2436], "color": [1, 0.93, 0.84], "intensity": 0.85}],
 "d_ref": 2.6, "background": [0.49, 0.38, 0.36],
 "size": 1024, "samples": 512, "device": "CPU",
 "out_glb": "pack/dorm.glb", "out_hdr": "pack/lightmaps/dorm.hdr", "report": "bake_report.json"}
```

座標、旋轉(`[x,y,z,w]`)與燈光值都用遊戲(glTF,Y 向上)的數值,直接抄 `core.transform` / `render.light`;燈光要列**所有**會照到這個區域的燈(包括太陽與其他房間的燈),因為整棟建築都參與光線追蹤。腳本做的事(手動在 Blender 做也是同樣步驟):

1. 匯入 GLB:共用的網格先複製成單一使用者、移除骨架修改器,再把每個物件的世界矩陣直接烘進頂點與自訂法線(法線用逆轉置矩陣;只清掉父物件會讓 Blender 把斜切的變換拆回 TRS,幾何會移位)。
2. 用 `box` 六個平面**切開**(不刪除)所有網格:盒內的面合併成要烘焙的物件,盒外的面留在場景裡當遮擋與反彈面(不烘焙、不匯出)。只刪掉盒外會讓切口外的世界光漏進來,把結果烘得太亮。切開前把法線存成角點向量屬性、切完再設回自訂法線:直接切的話,切口新角點的自訂法線會內插錯(實測傾斜面差 51°)。
3. 新增 UV map 2(`lightmap`):Smart UV Project + Pack Islands(margin 參數 4/size,Blender 的 scaled margin,不是精確 4 px),所有面在同一張圖裡互不重疊,所以元件的 `scale_offset` 用預設 `[1,1,0,0]`。內容必須**剛好一組** UV(貼圖 UV),否則拒絕:已有第二組時新 UV 會變成 `TEXCOORD_2`,引擎會用舊的 UV1 取樣。若每個物件各自 0..1 分開烘,就要拼進圖集的矩形,再用 `scale_offset` 指向該矩形。
4. 燈光換算(白色表面的光,Axiom 沒有 1/π):
   - 點光:Axiom `I·(1−d/R)²`(`lighting.wgsl`);Cycles `K·P/d²`,`K = 1/(4π²)`(校正烘焙 1 m 0.0251、2 m 0.0253)。在 `d_ref` 相等:`P = I·(1−d_ref/R)²·d_ref²/K`。兩條曲線在 `d_ref` 與 `R − d_ref` 相交:兩個交點之間 Cycles 較暗,兩點之外較亮,超過 `R` 時 Axiom 是 0、Cycles 仍有光(宿舍燈 `R` 16.5、`d_ref` 2.6:1 m 約 5.4 倍、15 m 約 2.58 倍;若 `d_ref > R/2`,較近的交點是 `R − d_ref`);`range ≤ d_ref` 的燈會被拒絕(否則烘成 0)。Cycles 把 `source_radius` 當球形光源(軟陰影),Axiom 用它做漫射 wrap。
   - 方向光:Cycles sun strength `S = π·I`(校正烘焙得 1.000)。
   - `background`:從開口看出去的世界光(這裡用遊戲環境光的 equator × intensity)。
5. 烘焙 = Axiom 從圖集拿來取代 ambient / IBL 漫射的那一項(Unity 的 Baked Indirect):**所有間接光**(燈與天空,多次反彈)**加上天空的直接光**。兩次 Cycles Diffuse 烘焙、Color 關閉(白色表面輻射):第 1 次 Indirect(燈全開);第 2 次 Direct(燈關掉,只剩天空;場景裡若有自發光材質,它照到區域的直接光也會在這一次,而且引擎不會另外算,所以不算重複);兩者相加。燈的直接光不烘,因為引擎即時算。只烘 Indirect 會漏掉天空直接照到的光(開放的庭院會變黑)。
6. 腳本**自己寫** Radiance `.hdr`(線性 RGBE、未壓縮掃描線、上列先),並讀回比對(誤差 > 1% 就失敗)。Blender 的 `Image.save()` 會套顯示轉換:實測線性 0.2377 被寫成 0.525(sRGB 編碼),引擎當線性讀就會亮兩倍。
7. 移除烘焙用的影像節點,匯出 GLB:UV map 1 = `TEXCOORD_0`、UV map 2 = `TEXCOORD_1`(匯出器把 V 翻成 glTF 慣例,與 `scale_offset` 一致)。腳本讀回 GLB,檢查每個 primitive 都有 `TEXCOORD_1` 且沒有 `TEXCOORD_2`。
8. 輸出:三個檔案先寫成 `.tmp` 並全部驗過,再一起換上(舊檔先移到 `.bak`)。寫暫存檔與換檔前都先以原子寫入更新記錄檔 `%LOCALAPPDATA%/axiom/bake_lightmap/journal.json`(輸出存成絕對路徑;`D:pack/x` 這種隨磁碟目前目錄而變的路徑會被拒絕)(階段與每個輸出原本是否存在),出錯或行程被強制結束都用同一套規則自動還原:換檔完成前 → 回到上一次的輸出(有 `.bak` 就移回;原本不存在的就刪掉);已完成 → 保留新輸出、刪掉 `.bak`。還原的每一步都可以重跑,下次執行會先完成它,不需要人工處理。記錄檔也記下每個輸出目錄的身分;還原時目錄已被換掉(例如 junction 改指別處)就停下並保留記錄檔,不會動到別的套件。還原後會在鎖內重新檢查一次路徑(還原可能把連結或備份放回原處),輸出目錄在烘焙前就建立。所以套件不會留下 UV 與圖集來自不同次烘焙的狀態;限制:正在輪詢檔案的讀者可能短暫看到新網格配舊圖集;行程在換檔中被強制結束後,到下一次執行完成還原之前,套件可能缺檔(例如只有新網格、沒有圖集與報告)。同一個使用者同時只跑一個烘焙:同一目錄的 `lock`(位置由系統 API 取得,不在腳本旁、也不看環境變數,所以腳本的任何複本、連結或啟動方式都共用它) 用作業系統的檔案鎖(行程結束時由系統釋放,不會留下要人工刪的鎖),拿到鎖之後先完成上一次中斷的發佈(含烘焙中途被結束時留下的暫存檔),才開始這次的工作。已經存在的 `.tmp` / `.bak` 檔(不是這個腳本留下的)會被拒絕而不是覆蓋;區域裡每個網格都必須剛好一組 UV(合併時沒有 UV 的網格會被補成 (0,0))。拒絕:沒有正確副檔名(`.glb` / `.hdr` / `.json`;匯出器會替沒副檔名的路徑補 `.glb`)、輸出、暫存或備份路徑等於任何輸入(含硬連結)或彼此相同、輸出是資料夾、盒內沒有幾何、size 超出 16..2048;沒有材質的面會補一個預設材質(否則那些面烘不到)。
9. 寫 `bake_report.json`:面數、材質數、匯入的網格數與切完後仍有盒外面的遮擋物件數、圖集非 0 texel 數(含烘焙邊緣擴張,不等於 UV 覆蓋)、亮度中位數 / p95、關燈直接光佔比(`lamps_off_direct_share`:天空加自發光)、`.hdr` 讀回誤差、燈光能量、各步驟秒數。

手動做的話:存 `.png` 時圖片色彩空間要是 sRGB、不要套 Filmic / AgX 檢視轉換;`.hdr` 要確認存出來是線性(用上面的讀回比對);圖的每邊 ≤ 2048。掛上元件後看觀察:少了 `TEXCOORD_1` 的 primitive 會記成 `unused.missing_uv1`(`inspect-glb` 目前不回報 UV 屬性)。

### 實測:私有遊戲宿舍 F4

- 匯入整棟 遊戲建築模型 82 個網格,切開後 81 個仍有盒外的面(遮擋物件;`c08` 整個在盒內);區域 3299 個面、31 個材質;20 盞 HQ 燈(含太陽)。1024² 圖集,512 samples CPU:間接 283 s + 關燈直接 31 s,全部 5 分 20 秒(修正切口法線後重烘:區域 10,065 個角點中 42 個的法線變動超過 1°,都在盒子切口)。31 個 primitive 都有 `TEXCOORD_1`、沒有多餘 UV;`.hdr` 讀回最大相對誤差 0.39%。圖集亮度中位數 0.253(線性)、p95 0.91;關燈直接光(天空;這裡沒有自發光)佔 3.3%(房間封閉,只從門與窗的開口進來)。
- A/B 套件(`D:\ref\lightmap_ab\dorm_f4`,repo 外,因為幾何來自遊戲素材):`make_pack.js` 產生套件與烘焙設定;`ab.sh screens|perf|pairs` 每次用全新的隔離資料庫重做截圖或量測(相機 `-11.9,6.0,6.7`、rotation `[0,0.7071068,0,0.7071068]`;A = 同一世界移除 `render.lightmap`),原始截圖、差圖與量測 JSON 都在 `results/`。同遊戲的 `render.environment` 與 20 盞 HQ 燈,房間為一個 `render.static_mesh`。B 有 `render.lightmap`:`bound_entities 1`、`unused {}`。
- 畫面(截圖目視 + 放大 8 倍的亮度差圖):天花板變亮(遊戲環境光對朝下的面用較暗的 ground 色,烘焙看到地板與牆反彈上來的光);牆腳、床與書桌底下、下半部護牆板變暗(接觸遮蔽,平均環境光做不到)。截圖 1920×1080(debug,切口法線修正後的重烘),整體平均差 5.88/255(修正前那次重做的統計數字相同;非 0 texel 539,181 → 539,198,圖集確有變動,但沒保留舊圖,所以沒驗證畫面逐像素相同——反彈光也可能讓鏡頭內的 texel 改變),放大 8 倍後較亮約 153 萬像素、較暗約 21 萬像素;差異小,因為直接光主導:20 盞燈只有太陽與大廳吊燈投影,其他局部燈會穿牆照亮。部分 UV 島邊緣有細線(取樣到島外 texel);放大差圖仍看得到少量烘焙雜訊。
- 量測(**release**,MX150 / Vulkan,1920×1080 視窗,`AXIOM_GPU_TIMING=1`,同一台機器上有其他程序;用的是修正太陽方向前的圖集,取樣成本與圖集內容無關;原始資料在 `results/perf_r1`):5 回合交錯(每回合 300 幀)與 10 組相鄰配對(每組 150 幀)。配對差的中位數:world pass −0.36 ms、總 GPU −0.61 ms,B 較慢只有 4/10 組;同一設定在序列中從 15 ms 漂到 43 ms;配對差 9 組在 ±3.6 ms 內,第 10 組是 −13.3 ms(world)/ −16.7 ms(總);5 回合交錯的配對差範圍 −11.3..+15.6 ms(world)。第二次 `ab.sh pairs`(修正太陽方向後、修正切口法線前的圖集,`results/pairs`):同一場景 world 從 13 ms 到 176 ms,配對差中位數 +4.0 ms(world)/ +5.0 ms(總),B 較慢 8/10,範圍 −6.5..+94 ms——兩次的正負號相反。`ab.sh` 只檢查最後一幀的綁定(圖集是非同步載入,前幾幀可能還是環境光退回),所以這些也不是穩定狀態的比較。**量不出差異**:不能宣稱有成本或有節省,也沒有分離出取樣成本或漂移原因。CPU 端沒有單獨量。
- 記憶體:1024² 圖集在 GPU 上 4 MiB(`metrics.lightmaps.gpu_bytes`);解碼後的像素(`Rgba16Float`,8 MiB)也留在共用影像快取裡,直到快取清空(16 項)或失效,所以 CPU 端也常駐約 8 MiB。行程峰值工作集(`process_memory`)在 `results/perf_r1/pairs` 是 B 與 A 中位數差 +0.08 MB(+79,872 bytes);重做的截圖各跑一次,差 +1.3 MB(前一次 +1.7 MB)。這種行程層級的量測無法證明 CPU 像素已釋放,也分不出圖集的成本。
- 遊戲本身目前不會用到:總部建築是 `animation.player` 資產,不是 `render.static_mesh`。

## 共用圖集與 `scale_offset`

`content/lightmap-lab` 示範兩塊地板與兩片 GLB 面板共用一張 `room.hdr`:左半 `[0.5,1,0,0]`、右半 `[0.5,1,0.5,0]`,另有一塊不掛元件的對照地板。它也有 `night` 與 `lamp` 兩層,權重 `day` / `night` / `lamp` / `ambient`,起始畫面只有 `day`。

## 觀察:`metrics.lightmaps`

`observe`(以及 `play --smoke-frames` 的輸出)有:

```json
"lightmaps": {"atlases":1,"texels":65536,"gpu_bytes":262144,"budget_texels":16777216,
              "bound_entities":4,"unused":{}}
```

`metrics.lightmap_weights` 列出每個權重目前的值,淡化中的還有起點、終點與走到第幾個固定步:`{"day": 1, "lamp": {"value": 0.5, "from": 0, "to": 1, "step": 30, "steps": 60}}`。

`unused` 以原因分組:`{entities, example, map, error?}`。

| 原因 | 意思 |
|---|---|
| `pending` | 圖集還在背景解碼 |
| `failed` | 圖集讀不到或損毀(`error` 是解碼器訊息);少那一層,物件沒有任何一層可用時退回環境光 |
| `over_budget` | 磁碟上的圖集被換成超出預算的版本 |
| `custom_material` | `render.material` 自訂 surface shader 不取樣光照貼圖 |
| `legacy_look` | 世界沒有編寫燈光 |
| `unlit` | `KHR_materials_unlit` primitive |
| `toon` | `render.toon` primitive |
| `missing_uv1` | glTF primitive 沒有 `TEXCOORD_1` |

## 預算與錯誤

- 最多 32 張圖;每邊 ≤ 2048;同時需要的不同圖集合計 ≤ 16M texels(四張 2048²,64 MiB)(同一個檔案只算一次;只被權重 0 且沒有 `keep` 的層用到的不算,沒有任何物件用到的照算);每個檔案 ≤ 32 MiB(套件解析時檢查,和天空圖相同)。在改到 `render.lightmaps` 或需要更多圖的寫入時讀檔頭檢查(`lightmap_budget`;檔頭讀不出尺寸也是這個錯誤碼);`render.lightmap_weights` 需要更多圖時用世界建立時記下的大小檢查(讀不出尺寸的不佔預算)。不在每幀檢查。
- GPU 端每張圖以 `Rgb9e5Ufloat` 上傳(`gpu_bytes` = texels × 4):三個顏色各 9 位元、共用一個指數;`.hdr` 本身只有 8 位元,所以看不出差別。

| 錯誤碼 | 何時 |
|---|---|
| `unknown_lightmap` | `render.lightmap/map` 指向不存在的圖 |
| `unknown_lightmap_weight` | `weight`、`ambient` 或動作的 `weights` 指向不存在的權重 |
| `lightmap_owner` | 元件放在沒有 `render.static_mesh` / `render.geometry` 的物件上 |
| `lightmap_budget` | 圖太大、合計超出預算,或檔頭讀不出尺寸 |
| `unverified_env_path` | 圖集路徑不是套件宣告的 |
| `render_lightmap_not_ready` | 無頭截圖時圖集失敗或超出預算:不寫 PNG,指標指向該圖的 `path` |

## 熱重載、存檔與打包

- `play --watch` 或協定 `{"op":"reload_assets"}`:改過的圖集重新上傳(權重 0 而沒有載入的,等到打開時才讀新的檔案),`OnChange` 反射探針重烘;刪除或損毀的圖集不再顯示並回報 `failed`(物件沒有任何一層可用時退回環境光)。開 `--watch` 時修好檔案會自動恢復;沒開時要再送一次 `reload_assets`。監看以檔案大小和修改時間判斷圖集有沒有變(和模型檔相同),兩者都沒變的替換也要自己送。
- 圖集不進 revision;資料庫重開、`undo` 後照樣綁定。
- `axiom --pack DIR package --out OUT` 會把宣告的圖集一起打包,但打包的是**套件裡的 `world.json`**,不是資料庫。用 ACL 做的場景要先 `axiom --db w.sqlite export DIR/world.json` 寫回套件;目前 `export` 會把圖集路徑寫成已驗證的絕對路徑,打包時被拒(`escapes package root`),要把 `render.lightmaps.maps.ID.path` 改回套件相對路徑(例 `lightmaps/room.hdr`)後再 `package`;`render.mesh_library.meshes.ID.path`(GLB)、天空 / 探針圖也一樣要改回相對路徑,否則打包可能成功但遊戲去作者電腦上的絕對路徑找檔案(E3 M4 實測;已列入 backlog)。

## 不支援

- **Light Probes**(給動態物件的烘焙 SH):沒有。替代:`render.reflection_probe` 的 `diffuse_intensity` 反彈、場景層級的 `render.environment` ambient、SSAO、局部點光 / 聚光。
- Shadowmask / Subtractive 模式、方向性光照貼圖(directional lightmaps)、執行中或編輯器內烘焙。
- toon、unlit、方塊網格、骨架網格不取樣光照貼圖;自訂材質只有在 shader 呼叫 `axiom_lightmap_light` 時才取樣(`docs/shaders.zh-TW.md`「光照貼圖」)。
