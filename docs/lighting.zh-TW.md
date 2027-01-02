# 燈光系統(`render.light` 與 `render.environment`)

參考 Blender / Unity 的燈光類型。燈光是一般元件,和其他內容一樣走交易協定(`apply` / ACL / 編輯器),不需要改 Rust。
範例內容包:`content/light-lab`(夜間廣場,`Play Light Lab.cmd`);`content/shadow-lab`(聚光燈 / 點光源陰影)。

## `render.light`(元件,capability `render`)

燈光沿實體的**本地 -Z 軸**照射,跟 `render.camera` 的方向慣例相同。位置、方向都來自 `core.transform`(含 parent)。

```json
{"kind":"spot","color":[0.85,0.92,1],"intensity":5,"range":9,
 "spot":{"inner_degrees":28,"outer_degrees":44},"source_radius":0.05,"shadows":false,"enabled":true}
```

| 欄位 | 說明 |
|---|---|
| `kind` | `directional` / `point` / `spot` / `area`(必填) |
| `color` | RGB 0..1,預設 `[1,1,1]` |
| `intensity` | 0..100,預設 1 |
| `range` | 公尺 0.01..500。point / spot / area **必填**;directional **不可填** |
| `spot` | 只限 `spot`(且 spot 必填):`{inner_degrees, outer_degrees}`,**整個錐角**(Unity spotAngle、Blender spot_size 的定義),`0 ≤ inner ≤ outer`、`outer` 1..179。內外角之間用 smoothstep 漸弱 |
| `area` | 只限 `area`(且 area 必填):`{shape: rect\|disk, size:[w,h]}`,公尺 0.01..100;rect 沿本地 X / Y,disk 必須是 `[直徑, 直徑]`。大小不受 transform scale 影響 |
| `source_radius` | 選填,只限 point / spot,0..range:讓明暗交界變柔和(近似球形光源) |
| `clip` | 選填,只限 point / spot / area:`{half:[x,y,z], offset?:[x,y,z]}`,公尺,沿實體的本地軸(面光源朝下時,本地 Z 就是上下)。盒子外面完全照不到,用來讓燈不穿過牆和樓板。邊界是硬的,讓盒子伸進牆裡幾公分,牆面才不會落在邊界上。比陰影便宜,也不佔陰影名額;盒子裡的東西仍然不會互相遮光 |
| `specular` | 選填,只限 point / spot / area,0..1,預設 0:這盞燈在光滑表面上的高光強度。見下方「局部燈的高光」 |
| `shadows` | 預設 false。見下方「陰影」 |
| `enabled` | 預設 true |

驗證是嚴格的:未知欄位、種類不符的欄位(例如 point 帶 `spot`)、超出範圍的數值都會讓交易失敗,並回傳原因。

### 預算

- 作用中的場景合起來最多 **4 盞 directional**、**512 盞 point / spot / area**(關著的也算,結果因此是確定的),全部場景合計最多 **1024 盞** point / spot / area。每一幀畫鏡頭看得到的其中最多 **32 盞**(先放投影的,再依在鏡頭處的強度),其餘計入 `lights.dropped`。超過時交易失敗(`directional light budget exceeded` / `point/spot/area light budget exceeded`)。
- GPU 的局部光陣列有 32 格,由編寫的燈光和 VFX 粒子光源(`vfx.library` renderer `light`)共用:**編寫的燈光先放(依實體編寫順序),VFX 光源接在後面(依 emitter 順序)**,放不下的丟棄。32 格沒有改:每格從 32 bytes 增加到 80 bytes,每個 view 的 uniform 從 1280 bytes 增加到 3072 bytes(8 個相機共 24 KB);加入天空後再增加到 3328 bytes(8 個相機共 26 KB);加入 `clip` 後每格 112 bytes,每個 view 4352 bytes(8 個相機共 34 KB);加入燈光方格(下一條)後每個 view 8448 bytes(8 個相機共 66 KB)。有 `clip` 的燈,盒子不在畫面裡時不佔格子。
- **燈光方格**(`crates/axiom-runtime/src/lighting.rs` 的 `LightCells`):畫面用到的局部光所照得到的空間切成最多 1024 個立方格,每格記下哪些燈可能照到它。像素只算自己那一格的燈,不必 32 盞全部問一遍。面光源以燈面的長方形(圓形取外接的正方形)和正面那一側計算,所以長條燈不會再被背後或樓上的像素算到。結果與逐盞計算相同,只影響速度。同一個像素被很多盞燈照到時仍然是每盞都要算;要更快,就減少 `range` 或替房間裡的燈加 `clip`。燈沒有變動時方格不重算。自訂材質自己逐盞取燈(`axiom_additional_light`)或用 `axiom_local_lights_banded` 時仍是全部的燈都算。

### 平行光(directional)

- 使用**第一盞啟用中的** directional(依實體編寫順序)當主光,其餘(最多到第 4 盞)也會照明,但**只有第一盞能投射陰影**,而且要它的 `shadows: true`。第一盞 `shadows: false` 時,陰影 pass 直接跳過。
- 陰影矩陣沿著該平行光方向,範圍沿用 `render.settings.shadow_extent`,中心預設固定在**世界原點**,所以大場景遠處沒有陰影;`render.settings.shadow_follow_camera: true` 時中心跟著作用中的相機移動,場景可以再用 `scenes` 的 `shadow_extent` 各自設範圍。要近處清楚、遠處也有影子時用 `shadow_distance`(見下一條)。
- **太陽陰影分級**:`render.settings.shadow_distance`(1–1000 m,預設不設)讓太陽陰影從同一個中心延伸到這個距離。`shadow_extent` 是近處那張細的陰影圖,往外再加 1 張(距離是它的 4 倍以內)或 2 張(超過 4 倍,中間那張取兩者的幾何平均)較粗的;每張圖最外面 10% 漸變成下一張,最後一張漸變成沒有陰影。例如 `{"shadow_extent": 13, "shadow_distance": 120, "shadow_follow_camera": true}`:半徑 13、39.5、120 m,一個 texel 1.3、3.9、11.7 cm。場景可以用 `scenes` 的 `shadow_distance` 蓋過它,`0` = 這個場景只要近處那張(室內)。
  - 代價:每張圖都是 `quality.shadows` 的大小(2048² 是 16 MiB),也各要一個深度 pass。匯入 / 程序網格只畫進看得到它影子的那幾張;方塊部件每張都畫。沒有設、或不大於 `shadow_extent` 時只有一張,和以前相同。
  - 遠處那幾張的偏移照各自的 texel 算,沒有 0.136 m 上限。反射探針的擷取仍用自己的一張陰影圖。沒有編寫燈光的世界不分級。
  - `observe` 的 `metrics.quality.shadow_levels` 是目前有幾張。
- 世界裡**沒有任何啟用的 directional** 時,沿用舊版寫死的太陽(方向 `(-0.45,0.85,0.35)`、顏色 `(1.12,1.0,0.82)`、舊的陰影矩陣)。所以停用唯一一盞 directional 會讓預設太陽回來;要「沒有太陽」請把 intensity 設成 0。

### 點光源、聚光燈

- 衰減:`(1 - 距離/range)²`,超過 range 為 0(和舊的 VFX 光源同一個公式)。
- 聚光燈再乘上 `smoothstep(cos(outer/2), cos(inner/2), dot(光軸, 光→表面方向))`。inner = outer 時視為硬邊。
- `source_radius`:把 N·L 改成 wrap 形式 `(N·L + k)/(1 + k)`,`k = source_radius / 距離`(上限 1)。`source_radius = 0` 時和原本完全相同。這是**近似**,不是真正的球形面光源積分。

### 面光源(area)— **近似**

面光源**不是** LTC(Linearly Transformed Cosines)那種準確的面光源積分。實作方式:

1. 取矩形 / 圓盤上**離被照點最近的一點**當代表點;
2. 對該點套用點光源的 range 衰減與 N·L;
3. 再乘上單面發光的餘弦 `max(dot(光軸, 代表點→表面), 0)`,所以只朝 -Z 那面發光。

面積越大、照亮的區域越大(代表點會跟著移動),但亮度不會按面積積分,也沒有正確的鏡面反射形狀。schema 說明與編輯器選單都標了「approximate」。

### 局部燈的高光

`specular` 大於 0 的燈,會在打蠟的地板、桌面、金屬上照出反光(和太陽相同的 GGX 公式)。預設 0,所以原有世界的畫面與速度不變。

- 要看得到,表面必須有 PBR 材質或 `render.surface`,而且世界有編寫光照(directional 或 `render.environment`)。`render.mesh` 方塊、`render.toon` 與自訂材質不會自動有。
- 面光源的高光是燈的形狀(長條燈照出長條),point / spot 依 `source_radius` 變大。這也是**近似**:取離反射光線最近的一點,並依燈的大小調暗。
- 只在漫射光照得到的範圍內出現,跟著同一個 `range`、`clip` 與陰影。
- 每個被照到的像素都要多算一次,燈很多時只開看得出差別的那幾盞。GPU 的時間沒有量過。

### 陰影

| 種類 | 狀態 |
|---|---|
| directional | 第一盞啟用的 directional 可投射陰影(2048²,3×3 PCF) |
| spot | `shadows: true`:一張 **1024²** 透視陰影貼圖(涵蓋外錐角 + PCF 邊距),3×3 PCF。外錐角必須 ≤ 160°(`spot light shadows require outer_degrees <= 160`) |
| point | `shadows: true`:**cube 陰影**,6 個 90° 透視面,每面 **512²**,3×3 PCF(存成 2D 陣列的 6 層,shader 依主軸選面) |
| area | **不支援**,`shadows: true` 會被拒絕:`area light shadows not supported yet` |

- **預算**(`World::compile` 檢查,和燈光數量預算一樣計算所有帶 `render.light` 的實體,不論啟用與否):`shadows: true` 的 spot 最多 **2** 盞、point 最多 **1** 盞;超過時交易失敗(`light_budget`:`spot light shadow budget exceeded (3 > 2)` / `point light shadow budget exceeded (2 > 1)`)。directional 的 `shadows` 不計入(只有第一盞會投影)。
- 投影的燈光:啟用中、在作用場景裡、`shadows: true` 的 spot / point,依實體編寫順序。編輯器 Inspector 尚未提交的草稿預覽不經過 compile,所以畫面上可能暫時超過預算:超出的燈光照明但不投影,`observe` 的 `local_shadows.ignored` 會計數。
- **只投影、看不見的替身**:`render.static_mesh` 的 `cast_shadow: "only"`。鏤空(mask)與半透明的材質不投影,所以樹葉、鐵絲網可以自己設 `cast_shadow: false`,再放一個形狀簡單的不透明替身負責影子。替身不出現在畫面、外框與反射探針裡,只畫進太陽與局部燈光的陰影貼圖。
- 誰會遮光 / 被遮:方塊部件(不透明,和平行光陰影同一條規則:自訂材質 alpha opaque / inherit)與匯入 / 程序網格的不透明 primitive 都會**投射**;方塊、網格(含 `render.toon`)、自訂材質的 `axiom_local_light` 都會**接收**。網格投影到局部燈光陰影**不需要**編寫平行光(和太陽陰影不同:局部陰影是新內容,沒有舊畫面要保留)。VFX 粒子不接收局部陰影,也不投影。每個 view 自己的 instance(編輯器輔助線)不投影。
- 太陽的偏移:沿法線移 1.5 個 texel、再往太陽方向移 1 個 texel(一個 texel = `shadow_extent` × 2 ÷ 2048 公尺,最多算 0.136 m),加上深度 pass 的 slope bias。離遮擋物比這更近的地方照得到光:`shadow_extent` 13 m 時約 3 cm、33 m 時約 8 cm、120 m 時約 29 cm,所以薄牆旁、桌腳邊需要貼合的影子時把範圍縮小(可搭配 `shadow_follow_camera`)。沒有編寫燈光的世界保留舊畫面:固定 0.34 m。
- 聚光燈 / 點光源的偏移:shader 沿法線移 1.5 個陰影貼圖 texel、再往燈光方向移 1 個 texel(以該點到燈光的距離換算成公尺),加上深度 pass 本身的 slope bias(和太陽相同)。很靠近燈光的牆角會有些許 peter-panning;燈光放在物體**裡面**時會被該物體完全擋住(近平面 = range 的 1%,夾在 0.01–0.1 m)。
- 每幀都重畫有投影燈光的陰影面(沒有偵測靜態場景):要正確偵測就得比對每幀所有方塊 instance、網格變形與燈光矩陣,而角色、轉動的方塊、VFX 幾乎每幀都在變;量測見下方「量測(聚光燈 / 點光源陰影)」。沒有投影燈光時不跑任何 pass,也不配置貼圖。
- 記憶體:第一次出現投影燈光時才配置 spot 陣列(1024² × 2 層 Depth32,8 MiB)與 point 陣列(512² × 6 層,6 MiB),之後保留;之前綁的是 1×1 佔位貼圖。陰影 pass 重用平行光的兩條深度 pipeline(每個面把矩陣寫進相機 globals 後面的額外槽位),**沒有新增 pipeline 變體**;陰影貼圖大小與視窗無關,所以改變視窗大小不影響。
- `observe` 的 `metrics.local_shadows`(只在有投影燈光的 GPU 執行時出現):`casters`(id、kind)、`faces`(這幀的深度 pass 數)、`ignored`、`resolution`。GPU 時間在 Profiler(`editor.debug.profiler.gpu.mean_ms.local_shadows`),或 Play 時設 `AXIOM_GPU_TIMING=1` 搭配 `--smoke-frames`,最後的 JSON 會有 `gpu_timing.mean_ms`。同一處的 `clock` 是量測期間 GPU 的時脈(約每秒問一次 `nvidia-smi`;沒有它就寫 `unavailable`):`mhz.min` / `mhz.max`、上限 `max_mhz`、`held_back_by`(省電、過熱等降頻原因)與 `steady`。`steady: false` 或兩次的 `mhz` 差很多時,時間不能互相比較。
- 範例:`content/shadow-lab`(聚光燈照著角色與方塊、點光源在方塊之間、牆後的箱子測試漏光)。

點光源為什麼用 cube 不用雙拋物面(dual-paraboloid):雙拋物面只要 2 個 pass,但投影是非線性的,只在頂點上做;這個引擎的場景大多是低面數方塊(一面牆每面只有 2 個三角形),大三角形在拋物面空間裡會被「拉直」,陰影邊緣明顯錯位,除非把幾何細分。cube 的 6 個透視面是線性投影,方塊與網格都正確;代價是 6 個深度 pass,量測見下方。

面光源仍然不會被物體遮擋(光會穿過牆);`shadows: false` 的點光源 / 聚光燈也一樣。

## `render.environment`(資源,capability `render`)

```json
{"ambient":{"mode":"gradient","sky":[0.05,0.06,0.12],"equator":[0.025,0.03,0.05],"ground":[0.012,0.01,0.015],"intensity":1},
 "fog":{"color":[0.02,0.03,0.06],"density":0.025}}
```

- `ambient`(選填):
  - `{"mode":"color","color":[r,g,b],"intensity":k}`:單色環境光;
  - `{"mode":"gradient","sky":…,"equator":…,"ground":…,"intensity":k}`:Unity Trilight。法線朝上用 sky,水平用 equator,朝下用 ground,之間線性插值。
  - 省略時沿用舊版:ground `(0.11,0.16,0.19)` 到 sky `(0.37,0.48,0.53)` 的半球漸層,再乘 `0.85 + accent × 0.15`(`render.settings.accent`)。編寫了 ambient 就**不再**乘 accent。
- `fog`(選填):`{color, density}`,指數平方霧 `1 - exp(-(density × 距離)²)`(Unity ExponentialSquared 的定義)。省略時沿用舊版(`k = 0.00012`,約等於 density 0.011)。
- `sky`(選填,見下節「天空」)。省略時背景沿用舊版固定的螢幕空間漸層。
- `post`(選填):FXAA、HDR(`Rgba16Float` + 曝光 + ACES tone mapping)與 bloom,預設關閉;見 [post-processing.zh-TW.md](post-processing.zh-TW.md)。HDR 開啟時,內建光照路徑不再套下面提到的 `x/(x+0.7)` 色調曲線,改由後處理統一 tone map。

### 天空(`render.environment.sky`)與天空光

```json
{"sky":{"mode":"procedural","sun_size_degrees":1.5,"atmosphere":1,"ground_color":[0.22,0.2,0.18],"exposure":1},
 "ambient":{"mode":"sky","intensity":1}}
```

| 模式 | 欄位 | 說明 |
|---|---|---|
| `gradient` | `zenith_color`、`horizon_color`、`ground_color`(rgb 0..1,必填)、`exponent` 0.1..8(預設 1)、`intensity` 0..8(預設 1) | 依**視線方向**:地平線以上 `mix(horizon, zenith, pow(up, exponent))`,地平線以下約 10° 內漸變到 ground |
| `procedural` | `sun_size_degrees` 0..10(預設 1.5,0 = 不畫日盤)、`atmosphere` 0..4(預設 1,越大地平線霧帶越高、日落越紅;0 = 整片天頂色)、`ground_color`、`exposure` 0..8(預設 1) | 解析式日光天空,跟著**第一盞啟用的 directional**(沒有時是預設太陽)的方向與顏色:太陽高 = 藍天,接近地平線 = 暖色地平線,低於地平線 = 夜色;太陽周圍有光暈與日盤。**近似**,不是物理散射解算 |
| `equirectangular` | `path`(`.hdr` 或 `.png` 全景圖,最寬 4096)、`intensity`(預設 1)、`rotation_degrees`(預設 0)。背景直接取原圖;反射與環境光用縮小過的版本。原圖留在顯示記憶體裡(4096×2048 是 64 MB) |

- **漸變**:動作 `render.set_environment` 的 `duration`(0–10 秒)讓 `sky`、`ambient`、`fog`、`post` 慢慢變過去。`gradient` 與 `procedural` 之間兩個天空疊著淡入淡出(背景、反射與天空光都是);曝光、泛光與 SSAO 也會內插,只有一邊有泛光時從強度 0 開始或結束。**立刻切換的**:`equirectangular` 與其他天空之間(或兩張不同的圖)、一邊沒有 `sky`、一邊沒有 `post.hdr`(色調曲線不同,要漸變就兩邊都寫 `hdr`)、抗鋸齒。漸變途中再下一個,沒寫到的欄位繼續走到原本的終點;兩個天空正疊著(或兩邊環境光的模式不同、只有一邊有)時,從比較明顯的那一個開始,所以會跳一下。漸變期間 `refresh: on_change` 的反射探針每幀都要重新擷取,同以前的 `gradient` 漸變。
- 背景天空在每個 view 用 inverse view-projection 算出像素的世界方向,所以會跟著相機轉;多相機各自正確(NDC 由像素位置和該 view 的 viewport 矩形算出:把 NDC 當 vertex→fragment varying 傳的版本在 MX150 Vulkan 驅動 32.0.15.6614 建立 pipeline 時直接當掉)。**正交相機**的每個像素方向相同,整片是同一個顏色。
- 背景天空**不套**色調曲線與霧(跟舊版背景一樣直接輸出,只截到 1,所以 `gradient` 寫的顏色就是畫面上的顏色);物體上的反射與天空光則和其他光照一樣經過 `x/(x+0.7)` 與霧。所以完美鏡面裡的天空會比背後的天空暗一些,遠方霧化的地面也不會和地平線完全融合。
- `ambient: {"mode":"sky","intensity":k}` = **天空光**:CPU 每幀用固定 16×16 方向格點(等立體角)積分天空(不含日盤),得到法線朝上 / 水平(四個方位平均)/ 朝下的 irradiance/π,再乘 `k` 當作 trilight。必須同時有 `sky`,否則交易失敗(`ambient mode sky requires a sky`)。
- 只寫 `sky` 不寫 ambient:背景換成天空,環境光仍是舊版預設。
- 編輯器:World 視窗 ▸ **SKY** 列的 Gradient / Procedural / None 按鈕,或 World 選單 ▸ Sky…(`world.sky gradient|procedural|none`);ACL `sky gradient|procedural|none`。兩者同一個 `ops::set_sky`:沒有 `render.environment` 時建立它(並補 `render` capability),放入預設天空,沒有編寫 ambient 時加上 `ambient: sky`;同一模式再按一次不寫入(保留調整過的數值);`none` 移除天空與 sky 模式的 ambient(其他 ambient、fog 保留)。細部數值在 Inspector 開 `render.environment` 調整(`*_color` 欄位是色票),或 `set resources[id=render.environment] sky/exposure 1.4`。
- 編寫的天空在不透明幾何**之後**畫(depth LessEqual 對清空的遠平面),只有看得到天空的像素才算方向與公式;舊版背景仍然最先畫(depth Always),路徑不變。
- 量測見下方「量測(天空、反射、網格陰影)」。

### 表面反射(`render.surface`,元件)

```json
{"metallic":1,"smoothness":0.9}
```

- `metallic` 0..1(預設 0):0 = 絕緣體(正入射 4% 反射),1 = 金屬(反射染上 base color,沒有漫射)。`smoothness` 0..1(預設 0.5):1 = 鏡面般清楚的天空反射,0 = 模糊成 trilight。
- 作用在該物件**所有** `render.mesh` 方塊部件,以及它的匯入 / 程序網格(`animation.player`、`render.geometry`;網格只在世界有編寫燈光時生效,跟網格的光照模型同一個條件)。自訂材質(`render.material`)的物件由材質 shader 決定外觀,不套用。
- 反射內容:在 `render.reflection_probe` 的盒子裡是那個探針拍到的東西(見下面「同時用到哪些反射探針」);其他地方有 `sky` 時是天空(smoothness 越低越往 trilight 模糊,smoothness > 0.95 時看得到日盤),沒有 `sky` 時是 trilight。Fresnel 用 Schlick + 依 smoothness 的掠射項。沒有螢幕空間反射(SSR):探針拍攝之後才移動的物體不會出現在反射裡,除非探針重拍;陰影裡的表面仍反射天空(沒有反射遮蔽)。
- 沒有 `render.surface` 的物件畫面完全不變。
- 編輯器:Inspector ▸ Add component ▸ `render.surface`(滑桿範圍來自 schema);ACL `add SEL render.surface [JSON]`、`set SEL render.surface/smoothness 0.9`。

### 房間(`render.rooms`):牆後面的東西不畫

攝影機的視錐擋不住牆:站在房間裡,整棟建築都在視錐內。把房間和開口寫成資源,引擎就只畫從開口看得到的 `render.static_mesh`:

```json
"render.rooms": {
  "rooms": {
    "library":  {"min":[4.5,3.3,-39.5], "max":[18,7,-32]},
    "corridor": {"min":[0,3.3,-42],     "max":[58.5,7,-39.5]}
  },
  "portals": [
    {"rooms":["library","corridor"], "min":[6,3.3,-39.6], "max":[8,5.4,-39.4]},
    {"rooms":["library"], "min":[5,4.2,-32.1], "max":[17.5,6.3,-31.9]}
  ]
}
```

- `rooms`:世界座標的盒子,最多 512 個,可以相接或重疊。`portals`:門、窗、樓梯口的盒子,最多 2048 個;寫兩個房間,或只寫一個表示開向室外。門一律當成開著。
- 做法:從攝影機所在的房間出發,每穿過一個開口,看得到的範圍就縮小到那個開口的外框,走到沒有新的範圍為止。模型碰到(含 0.3 m 以內)看得到的房間,而且落在那個範圍裡,才畫。擺在開口裡的模型(門扇、閘門)從任一側的房間看得到就畫,牆再厚也一樣。
- 沒有完全放進任何一個房間的模型(外牆、屋頂、跨房間的牆),以及碰到房間側面或天花板、平鋪在地板裡的模型,同時算室外:看得到室外時也會畫。房間的盒子比家具大一點(幾公分),靠牆的家具就不會被當成外牆;盒子的底放在地板表面,樓板本身留在盒子外面。
- 房間只用來少畫:同時有好幾個攝影機時,任何一個看得到的模型都會送出,由深度決定誰擋住誰。
- 只影響攝影機的畫面;影子與反射探針照舊看得到它們。材質會移動頂點(`vertex_offset`)或有 `render.outline` 的模型不會被房間藏起來。
- 有沒有效看 `observe` 的 `draw`:`calls`(這一幀畫了幾次,含影子)、其中畫進影子貼圖的 `shadow_calls`(隔壁房間的物件仍要投影子,房間功能不減少它),以及 `triangles`。
- **適合什麼場景**:開口又少又小的室內(地城、地下室、只有門的走廊)。每面牆都是大片窗戶的建築幾乎省不到:隔著窗本來就看得到對面,而家具、窗台、樓板擋住的東西不在這個方法的範圍內。實測見 `docs/perf-baseline.zh-TW.md`。
- 不受影響:正交攝影機、編輯器的 Scene 視角、動畫與程序模型(仍然全部畫)。
- **漏寫一個開口,後面的東西就會消失**;攝影機站在牆裡(不在任何房間、離開口也超過 0.3 m)時算室外。拿不準時把開口寫大一點,只會多畫,不會畫錯。
- 編寫:ACL `resource create render.rooms [JSON]`、協定的 `set_resource`,或編輯器的 World 視窗與 Inspector,和其他資源相同;錯誤的房間名稱或盒子在寫入時就會被拒絕。內容套件合併時,房間與開口各自併在一起。

### 遠處換簡化模型(`lods`)

`render.static_mesh` 可以寫遠處要換成哪個模型,或從多遠開始不畫:

```json
"render.static_mesh": {
  "mesh": "desk",
  "lods": [
    {"distance": 25, "mesh": "desk_far"},
    {"distance": 90}
  ]
}
```

- 最多 4 段,由近到遠。`mesh` 是 `render.mesh_library` 的鍵;最後一段可以不寫,代表從那裡起不畫。
- `distance` 是攝影機到模型包圍盒(所有各段合起來的盒子)的公尺數,以垂直視角 60 度為準。視角較小(望遠)算比較近,較大算比較遠;正交攝影機看的是畫面高度。同時有好幾個攝影機時,以最近的為準,鏡子裡看到的也算。
- 往回走要再近一成才換回細的(25 m 換掉的,22.5 m 以內才回來),站在門檻附近不會閃。切換是直接換,沒有淡入淡出。
- **影子**跟著畫面上的那個模型;不畫的那一段也沒有影子。**反射探針、光照貼圖烘焙與碰撞形狀**一律用完整的 `mesh`:攝影機走遠走近不會讓探針重拍。探針拍得到的物件因此兩個模型都會留在顯存裡。
- `hidden`、`render.material_slots`、`render.toon`、`render.outline`、`render.decal` 照樣套用到每一段,以材質名稱對應,所以簡化模型請沿用同樣的材質名稱。`hidden` 的名稱只要求 `mesh` 有;`render.toon`、`render.outline`、`render.decal` 列出的材質與骨骼則每一段都要有。
- **光照貼圖**:簡化模型的 `TEXCOORD_1` 和原本一樣時不用多寫。自己有一塊時寫 `lightmap_scale_offsets`,依 `render.lightmap` 的層序每層一個 `[su, sv, ou, ov]`;用的是同樣的那幾張圖與權重。烘焙工具只烘 `mesh`。
- 所有模型在載入時就讀進記憶體,這個功能省的是繪製,不是載入時間或記憶體。畫面沒用到的模型會在顯存裡留一陣子(見 `docs/materials.zh-TW.md`)。有沒有效看 `observe` 的 `draw`:`calls` 與 `triangles`。

### 平面反射(`render.planar_reflection`)

鏡子、亮面地板、水面用的真實倒影。元件是一片矩形,在實體自己的 XY 平面上、從 +Z 那面看;水面或地板繞 X 轉 -90 度(四元數 `[-0.7071, 0, 0, 0.7071]`)。它疊在原本的表面上,不改那個表面的材質,所以放在表面前方幾毫米,避免閃爍。

```json
{"id": "restroom/mirror", "components": {
  "core.transform": {"position": [0, 1.5, -2.99]},
  "render.planar_reflection": {"size": [1.2, 0.8]}
}}
```

| 欄位 | 預設 | 說明 |
|---|---|---|
| `size` | 必填 | 寬、高(公尺,0.01–500),再乘上實體的縮放 |
| `tint` | 白 | 倒影乘上的顏色 |
| `intensity` | 1 | 倒影蓋住後面表面的程度,0–1 |
| `fresnel` | 0 | 0 = 鏡子,從哪裡看都一樣;1 = 玻璃或水,正面幾乎看不到、斜看才明顯 |
| `ripple` | 無 | `{strength, density, speed}`:倒影晃動。平靜的水約 `strength: 0.02`;`density` 是每公尺幾個波 |
| `resolution` | 0.5 | 倒影的解析度,占畫面每邊的比例,0.1–1 |
| `max_distance` | 30 | 比這遠就不畫;最後五分之一的距離淡出 |
| `enabled` | true | 關掉就不花成本 |

- **每幀最多畫一面**:第一台攝影機看得到的最近那一面(有 `render.rooms` 時不算別間房間的)。其他的面看起來像沒有這個元件,所以後面的材質要單獨看也合理。全世界最多 64 面。
- **成本**:世界多畫一次(不透明與半透明的模型、方塊、天空),影子貼圖不重畫。鏡子照到攝影機後面的東西,所以那些模型與局部燈光也會算進這一幀。沒有鏡子在畫面裡時不重畫世界。量測(MX150、release、`render-lab` 複本、1805×950、沒有後處理、時脈固定 1480 MHz):整幀 GPU 時間從 1.85 ms 變成 2.15 ms(7×3.6 m 的鏡子)與 2.23 ms(14×14 m 的水面)。這個場景只有幾個物件;物件多的場景接近再畫一次世界的成本,要自己量。
- **倒影裡沒有**:粒子、SSAO、泛光與其他後處理(貼回畫面之後才一起套用)、除錯線條、其他鏡子、第一人稱的手。鏡子也照不進反射探針。
- 分割畫面時只有第一個畫面有倒影;線框顯示模式沒有。

### 同時用到哪些反射探針

一個世界(所有場景合計)最多 256 個 `render.reflection_probe`,同時用到 8 個。多於 8 個時每一幀這樣挑:

1. `priority` 高的先;
2. 鏡頭在它的盒子裡的先;
3. 盒子離鏡頭近的先(有好幾個鏡頭時,取離它最近的那個鏡頭);
4. 盒子小的先,再來依 ID。

所以房間很多時,全部用同一個 `priority` 就好:走到哪間,那一間和附近的就在用。已經在用的會讓出位置的條件比較嚴(新的要近兩成又一公尺以上),在門口來回走不會輪流重拍;截圖(`--screenshot`、`snapshot`)不套用這一條:同一個鏡頭位置一定用同樣的 8 個,與走過去的路徑無關。

- **換進來的探針要重拍一次**(一幀最多拍 2 個,拍好之前那裡用天空或環境色),其他的不動;走遠又回來的也算換進來,`on_load` 的也會重拍。
- 遠處的房間沒有探針可用時,那裡的反射退回天空或環境色。大廳看得到很多間房時,把看得最清楚的幾個設高一點的 `priority`。
- 用到的 8 個重疊時誰蓋過誰和以前相同:`priority`、盒子小的、ID,與鏡頭無關。
- `observe` 的 IBL 指標有 `probes`(這一幀啟用的探針數,用到與沒用到的都算;停用的、不在作用中場景的不算;編輯器沒有顯示 3D 視角時是 0)與 `total_bakes`;多於 8 個時還有 `in_use`(正在用的 ID)。

### 反射探針(`render.reflection_probe`)什麼時候重拍

`render.bake_probes {}` 重拍全部,並重新讀圖檔;`render.bake_probes {"probe": "ID"}` 只重拍那一個(圖檔不重新檢查有沒有改過;還在記憶體裡就用那一份。讀不到的圖修好後,要用 `{}` 重拍全部)。執行中一幀最多拍 2 個,所以重拍全部要好幾幀;不在用的等到用到時才拍。

`source: {mode: "scene"}` 的探針有兩種 `refresh`:

- `on_load`:載入世界時拍一次,之後一直是那時的樣子;多於 8 個時是每次換進來時拍一次,所以走遠再回來會變成回來時的樣子,截圖也一樣;停用(或所在的場景關掉)再啟用也會重拍。畫面裡的光照貼圖還在讀取時會等讀完才拍。除此之外只在 `render.bake_probes`、探針的 `source` 設定改變,或(`capture_sky: true` 時)天空改變時重拍。移動探針不會重拍。
- `on_change`(預設):**拍得到的東西**改變時才重拍。每個探針各自判斷,算進去的有:
  - 與探針範圍(中心各向 `far`)相交的方塊與網格;
  - 範圍外、但太陽或投影的聚光燈 / 點光源會把它的影子投進範圍內的物件;
  - 照得到範圍的局部光(含粒子光)、平行光、環境設定、材質與 shader、探針自己的位置;用到 `time` 的材質每個 tick 都算改變。

不多於 8 個探針時,攝影機走動或轉向不會觸發重拍,範圍外的角色走動也不會。範圍內有一直在動的東西(角色、閃爍的燈、用 `time` 的材質)時仍會一直重拍,這很花 GPU:把 `far` 縮到房間大小(預設是 120 公尺,通常太大),或改用 `on_load`。最近 128 幀裡有 32 幀以上重拍時,`observe` 的 IBL 指標會出現 `warning` 並寫出探針 ID。

拍攝不看攝影機:探針用以自己為中心挑出的局部光,攝影機背後的燈也拍得到。只為探針留在畫面清單裡的 `render.static_mesh`(看不到,也不在太陽陰影範圍內),不會送進畫面;它照不進這一幀的太陽、聚光燈與點光源陰影貼圖時,也不會送進陰影,只在探針拍攝時畫。

限制:範圍以網格原本的包圍盒計算,`vertex_offset` 把頂點推進範圍內不會觸發重拍,原本在範圍外的 `render.static_mesh` 重拍了也拍不到;執行中改的參數會移動頂點時也一樣,讓模型原本的位置就在範圍內。

## 和舊版的相容性

- 沒有 `render.light` directional、也沒有 `render.environment` 的世界,畫面跟改動前一樣:axiom-town、fps、shader-lab、action、effects-tour 在同一個視窗大小下前後截圖逐像素比對,576,000 像素中最多 2 個像素差 1/255(浮點捨入)。
- 天空 / 反射 / 網格陰影這一版(工作線 R):沒有編寫燈光的內容包逐像素比對不變(axiom-town、fps、shader-lab、light-lab、effects-tour、action、two-cameras、mascot、rts,1440×900 smoke 截圖:同一 exe 連跑兩次的雜訊只有 fps HUD 右上角 16×13 的數字區;改動前後其餘差異最多 2 個像素差 1/255)。**已經編寫燈光**的內容包裡的網格會開始接收 / 投射陰影,這是刻意的改變(light-lab 沒有網格,所以不變)。
- 太陽陰影偏移改成跟著 texel 大小這一版:沒有編寫燈光的內容包畫面不變(fps、two-cameras、shader-lab,1805×950 截圖比對,色差最多 1/255)。**已經編寫燈光**的內容包會多出離遮擋物 34 cm 以內的影子:腳底、桌腳、薄牆內側,以及角色臉上的頭髮影子(light-lab、plaza、style-lab 看得到)。面數很低的平滑球體(8 段)在明暗交界處會露出面的形狀。
- 匯入的三角網格(角色、glTF、`render.geometry`):沒有編寫燈光時仍用原本的平光公式(不接收也不投射陰影,舊畫面不變);世界一旦編寫了 directional、`render.environment`(ambient / fog / sky 任一項),網格改用和方塊相同的模型(環境光 + 平行光 + 局部光 + 霧 + 色調曲線),並且:
  - **接收** sun 0 的陰影(同一張 2048² 陰影貼圖、同樣的 3×3 PCF;網格的 camera bind group 多了陰影貼圖與比較取樣器,自訂材質的 `SurfaceInput.shadow` 也是實際值);
  - **投射**陰影:不透明的 primitive(材質 alpha opaque,或自訂材質 alpha opaque)在 sun depth pass 畫進陰影貼圖(不剔除背面,深度偏移和方塊相同);mask / blend 不投射。自訂材質的 `vertex_offset` 不影響投影(陰影用未位移的幾何)。
- 自訂材質(`render.shaders`):`SurfaceInput.diffuse` / `shadow` 改成第一盞 directional(或預設太陽)的值;`axiom_local_light(p, n)` 現在包含編寫的 point / spot / area 光和 VFX 光源。
- 聚光燈 / 點光源陰影這一版(W3d):沒有投影局部燈光的內容包畫面不變。1920×1080 smoke 截圖(60 幀)改動前後逐像素比對:plaza、street、light-lab 0 個像素不同;fps 只有右上角 18×13 的 FPS 數字區(151 個像素,每次執行都會變)。

## 編輯器與無頭操作

| 編輯器 | 無頭(ACL) |
|---|---|
| Object 選單 / 指令面板:`object.light_directional`、`object.light_point`、`object.light_spot`、`object.light_area` | `create light directional\|point\|spot\|area [id=] [at=x,y,z] [parent=] [scene=]` |
| Hierarchy「+ Object」▸ Directional / Point / Spot / Area light | 同上;也可寫 `create light.point` |

預設值:directional 和預設太陽同方向、`shadows: true`;point range 6;spot range 10、內外角 30° / 45°、朝正下方;area 2×1 m 矩形、range 8、朝正下方。預設 ID 是 preset 名稱(`light.point`、`light.point/2`…)。

Gizmo(場景工具列 Gizmos 開關,隱藏的物件不畫):directional = 小圓 + 箭頭(標 SUN);point = 三個軸向的 range 圓(有 source_radius 再加一個小圓);spot = 外錐(邊緣在 range 球面上)+ 較暗的內錐圓 + 光軸;area = 矩形 / 圓盤外框 + 法線。停用的燈光畫暗色,選取中的畫白色。Hierarchy 標籤 `LIGHT`。

## 量測(聚光燈陰影要不要做)

> 歷史紀錄:當時決定不做;W3d 已實作聚光燈 / 點光源陰影,新量測見文末「量測(聚光燈 / 點光源陰影,W3d)」。

先量現有平行光陰影的成本,當作「多一張陰影貼圖」的代價估計(聚光燈陰影同樣是一個深度 pass 加上 PCF 取樣)。

- 環境:**debug build**(`target/debug/axiom.exe`)、NVIDIA GeForce MX150 / Vulkan、960×600 隱藏視窗(`--smoke-frames`)。
- 量測時**暫時**把 present mode 改成 `AutoNoVsync`(量完已改回 `AutoVsync`),否則每幀都被 vsync 卡在 16.7 ms,看不出差異。
- 方法:每次都開新的 process,每幀成本 = (600 幀的牆鐘時間 − 60 幀的牆鐘時間) / 540。A = 第一盞 directional `shadows: true`(陰影 pass + 9 次 PCF 取樣),B = `shadows: false`(跳過陰影 pass,shader 也不取樣)。A / B 交錯(ABBA…),取中位數。

| 場景 | 回合 | A(有陰影)中位數 | B(無陰影)中位數 | 差 |
|---|---|---|---|---|
| `content/light-lab`(27 個方塊部件) | 5 | 2.48 ms | 2.60 ms | 測不出來(落在雜訊內,B 甚至比較慢) |
| `content/rts-bench` + `create light directional id=sun`(64 個單位) | 7 | 4.73 ms | 3.81 ms | 約 +0.9 ms / 幀(7 回合中有 6 回合 A 比較慢) |

結論:在 MX150 上,一張 2048² 陰影貼圖在方塊多的場景大約多 1 ms / 幀(debug build,數字會隨負載變動 2–3 倍,只能當量級參考)。每多一盞投影的聚光燈就要多一個 pass,而且還需要額外的貼圖綁定與每盞燈的矩陣。這一版**不實作**聚光燈陰影,`shadows: true` 會被明確拒絕。點光源要 6 面 cube map,成本約是聚光燈的 6 倍,同樣不做。沒有量 GPU 時間戳(wgpu 沒開 `TIMESTAMP_QUERY`),上面的數字是整個 process 的牆鐘時間差。
## 量測(天空、反射、網格陰影)

- 環境:**release build**(`cargo build --release -p axiom -j1`)、NVIDIA GeForce MX150 / Vulkan、1440×900 隱藏視窗(`--smoke-frames`)、`content/render-lab`。量測用的 build **暫時**把 present mode 改成 `AutoNoVsync`,並加一個只存在於量測 build 的環境變數略過網格投影 pass(量完都已還原,沒有提交)。
- 方法:每次開新 process,每幀成本 = (600 幀牆鐘 − 60 幀牆鐘) / 540;A / B 交錯(ABBA…)7 回合,取中位數。**同時有其他代理在編譯**,同一設定的回合之間差到 2–3 倍,下表只能當量級參考。

| 比較 | A 中位數 | B 中位數 | 差 | A 較慢的回合 |
|---|---|---|---|---|
| 天空(程序天空 + 天空光,先畫的版本)vs `sky none` | 6.44 ms | 4.53 ms | +1.9 ms | 6/7 |
| 天空(後畫的版本)vs `sky none` | 7.37 ms | 5.41 ms | +2.0 ms | 4/7 |
| 後畫 vs 先畫(同一份內容,兩個 build) | 8.04 ms | 8.12 ms | 測不出來 | 2/7 |
| `render.surface`(地面、金屬方塊、鉻球)vs 移除 | 5.60 ms | 6.22 ms | 測不出來(A 還比較快) | 1/7 |
| 網格投影 pass(1 個 2466 頂點的角色)vs 略過 | 6.41 ms | 6.44 ms | 測不出來 | 3/7 |

結論:反射與網格投影在這個場景落在雜訊內;天空背景大約多 2 ms / 幀的量級(第二輪只有 4/7 回合較慢,不是穩定的結果)。把天空改成在不透明幾何之後畫沒有量到改善,保留它是因為只算看得到的像素、不改變畫面。沒有量 GPU 時間戳(這是整個 process 的牆鐘時間差);CPU 端天空光積分每幀 256 個方向,沒有單獨量。

## 量測(聚光燈 / 點光源陰影,W3d)

- 環境:**debug build**、NVIDIA GeForce MX150 / Vulkan、`AXIOM_WINDOW_SIZE=1920x1080` 隱藏視窗、`content/shadow-lab`(13 個實體:10 個方塊部件 + 1 個 2466 頂點的骨架角色)。**同時有其他代理在編譯並使用同一張 GPU**。
- 方法:GPU timestamp(`AXIOM_GPU_TIMING=1` + `--smoke-frames 300`,每個 process 量到 295 幀的平均;timestamp 在 pass 之間,是編碼器時間點,不是精確的單一 pass 時間)。四種設定(兩盞都投影 / 只有 spot / 只有 point / 都不投影)各用一個隔離 DB,交錯 3 回合(順序 ABCD、DCBA、ABCD),取中位數。

| 設定 | `local_shadows` 每回合(ms) | 中位數 | `world` 每回合(ms) |
|---|---|---|---|
| spot + point(7 個面) | 0.661 / 0.341 / 0.307 | **0.34 ms** | 14.7 / 6.5 / 6.1 |
| 只有 spot(1 個 1024² 面) | 0.270 / 0.118 / 0.142 | **0.14 ms** | 11.5 / 4.2 / 5.9 |
| 只有 point(6 個 512² 面) | 0.259 / 0.241 / 0.141 | **0.24 ms** | 13.9 / 12.6 / 7.1 |
| 都不投影 | 0 / 0 / 0(不跑 pass) | 0 | 11.9 / 11.6 / 3.5 |

結論:陰影深度 pass 本身在這個場景每幀約 0.1–0.3 ms(debug);point 的 6 個 512² 面(共 1.57 M texel)和一個 1024² spot(1.05 M texel)同一量級。取樣端(world pass 裡每個像素多 9 次比較取樣)被 GPU 共用的雜訊蓋過:同一設定的 world 時間在回合之間差到 3 倍,**無法宣稱**有或沒有差。和上面「聚光燈陰影要不要做」的舊量測(整個 process 牆鐘差,2048² 太陽陰影在 rts-bench 約 +0.9 ms / 幀)方法不同、不能直接相減;舊量測擔心的「點光源 6 倍成本」在這裡沒有出現,因為每面只有 512²、場景三角形很少。大場景(上千個方塊)時每個面都要畫全部投影物,成本會隨面數 × 物件數成長(沒有逐面剔除),預算(2 spot + 1 point = 最多 8 個面)就是為此設的上限。沒有量 release。