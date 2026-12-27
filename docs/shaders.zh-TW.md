# Shader 與材質

雙擊 `Play Shader Lab.cmd`。畫面從左至右展示 Lit、Toon、WGSL 掃描線、Alpha Mask 格柵和半透明外殼，前方的吉祥物示範逐 primitive 材質槽。左上方的球體用 `library-toon.wgsl` 示範主光分段、藍色點光的分段補光、輪廓光與 HDR 調色。展示資料位於 `content/shader-lab`。

```powershell
. .\scripts\env.ps1
cargo build --workspace
.\target\debug\axiom.exe --db data/shader-preview.sqlite --pack content/shader-lab play --start
```

內容包在 manifest 與 world 同時宣告 `render: 1` 和 `shader: 1`。`render.shaders` 保存可重用的 shader 程式和材質實例，物件或 prefab 的 `render.material` 以 `{"id":"scanner"}` 指定材質。方塊材質會套到物件的全部 parts。匯入蒙皮網格的材質會套到該物件全部 primitive，並保留各 primitive 的 base color 和貼圖。原本內容可以繼續使用預設渲染。

## 材質槽(逐 primitive)

匯入模型(`animation.player` 的 GLB/glTF、`render.static_mesh`)可以用 `render.material_slots` 讓不同 primitive 使用不同材質,類似 Unity 每個 submesh 一個材質槽:

```json
"render.material_slots": {"names": {"hair": "scanner", "white": "violet", "skin": null}, "indices": {"3": "glass"}}
```

- `names` 以 glTF 材質名稱精確比對;`indices` 以匯入後的 primitive 索引(從 0 起)比對,只用於沒有名稱的 glTF 材質。
- 值為材質 ID 時使用該材質;`null` 強制使用內建渲染(可遮蔽 `render.material` 或 prefab 繼承的槽)。沒有條目的 primitive 沿用物件的 `render.material`,沒有時使用內建渲染。
- 每個元件最多 64 個條目。材質 ID 必須存在於 `render.shaders`;寫入時若模型檔可讀,指定材質的名稱或索引必須存在於模型(`unknown_material_slot`)。已存的舊 revision 不因此無法開啟,只有改動到該元件或模型路徑時才檢查。
- 方塊 `render.mesh` 不使用材質槽。
- 指定自訂材質的 primitive 只有在 shader 呼叫 `axiom_lightmap_light` 時才取樣烘焙光照貼圖,與整個物件使用 `render.material` 時相同。

`shader-lab` 的 `slots` 物件把 `hair` 設為橘色掃描線 `slot-scan`、`white` 設為紫色分段光照 `slot-toon`,其餘 primitive 保留內建渲染。

編輯器:選取物件後執行 `object.material_slot name|index KEY [MATERIAL|native]`(省略 MATERIAL 會清除條目);Inspector 的通用表單也能直接編輯 `render.material_slots`。AI 使用對應的 ACL:

```text
materialslot slots name hair scanner
materialslot slots name skin native
materialslot slots name hair
```

| Shader | 行為 |
|---|---|
| `lit` | 使用漫射光與環境光。方塊另可接收場景陰影 |
| `unlit` | 直接輸出乘上 `tint` 的顏色與來源 alpha |
| `toon` | 分段光照與邊緣亮度，使用 `bands` 和 `rim` |
| 自訂 ID | 執行內容包內的 WGSL `surface` 函式 |

材質可指定線性 RGBA `tint`、依名稱覆寫的 `parameters`、`alpha`、`alpha_cutoff` 和 `double_sided`。`alpha: inherit` 對方塊使用不透明，對匯入網格沿用原材質。`opaque` 和 `mask` 寫深度，`blend` 在它們之後繪製並停用深度寫入。混合使用繪製順序，交疊透明物件可能需要調整順序。方塊的不透明材質投射陰影，透明與遮罩方塊跳過投影。匯入三角網格目前使用直接光照。

## 自訂 WGSL

Shader 定義接受內嵌 `wgsl` 或包內相對路徑 `file`。載入包時會把 `.wgsl` 內容存入世界資料，讓每個 revision 可重現。專案檔可以獨立編輯，遊戲中的修改透過交易套用。

```wgsl
fn surface(s: SurfaceInput) -> vec4<f32> {
    let pulse = 0.5 + 0.5 * sin(s.time * s.params.x);
    return vec4<f32>(s.base_color.rgb * pulse, s.base_color.a);
}
```

### Surface ABI

方塊、匯入三角網格與程序化三角網格共用這個介面。WGSL hook 可用輔助函式、常數及條件分支。Axiom 管理 entry point、binding、深度與 alpha 處理。

| `SurfaceInput` 欄位 | WGSL 型別 | 單位、範圍與來源 |
|---|---|---|
| `base_color` | `vec4<f32>` | 線性 RGBA。方塊取 part 顏色，網格取材質、貼圖與貼花結果，兩者都乘上材質 `tint`。 |
| `world_position` | `vec3<f32>` | 受光位置，世界座標（公尺）。 |
| `normal` | `vec3<f32>` | 世界空間單位法線，背面反向。 |
| `uv` | `vec2<f32>` | 網格使用 base texture UV 與其變換。方塊依面法線選擇世界座標投影（公尺）。 |
| `view_direction` | `vec3<f32>` | 從受光位置指向相機的世界空間單位向量。 |
| `time` | `f32` | 模擬秒數。 |
| `diffuse` | `f32` | 舊介面。第一盞打包太陽的 `max(dot(normal, direction), 0)`，範圍 0–1。 |
| `shadow` | `f32` | 舊介面。方塊取太陽 0 的陰影，網格在未編寫方向光或環境時回傳 1。1 表示受光。 |
| `params` | `vec4<f32>` | 槽 0–3，沿用原有意義。 |
| `tangent` | `vec4<f32>` | xyz 為世界空間單位切向量，w 為切線座標系手性（±1）。 |
| `uv1` | `vec2<f32>` | 網格的第二組 UV，方塊沿用 `uv`。 |
| `params1` | `vec4<f32>` | 槽 4–7。 |
| `params2` | `vec4<f32>` | 槽 8–11。 |
| `params3` | `vec4<f32>` | 槽 12–15。 |

| `AxiomLight` 欄位 | WGSL 型別 | 單位與範圍 |
|---|---|---|
| `direction` | `vec3<f32>` | 指向光源的世界空間單位向量。取樣點與光源位置重合時使用 +Y。 |
| `color` | `vec3<f32>` | 線性 RGB × 光源強度，可大於 1。 |
| `attenuation` | `f32` | 0–1。局部光為距離衰減乘上 spot 錐角或 area 發光面餘弦，太陽為 1。 |
| `shadow` | `f32` | 0–1 可見度，1 表示受光。 |

| `AxiomToonStyle` 欄位 | WGSL 型別 | 來源（這個 primitive 的 `render.toon`；方塊與沒有 `render.toon` 的物件全為 0） |
|---|---|---|
| `toon` | `vec4<f32>` | `bands`（1–8，0 表示沒有 toon）、`softness`、`threshold`、皮膚 `wrap`（不屬於 `skin.materials` 的 primitive 為 0）。可直接傳給 `axiom_toon_ramp` 等函式。 |
| `shadow_color` | `vec3<f32>` | `shadow_color`，0–1。 |
| `rim_color` | `vec4<f32>` | RGB 為 `rim_color`，A 為 `rim_strength`，0–1。 |
| `rim_power` | `f32` | `rim_power`。 |
| `skin_tint` | `vec3<f32>` | `skin.tint`，0–1。 |
| `face` | `vec4<f32>` | xyz 為骨骼驅動的世界空間臉部方向（單位向量或 0），w 為這個 primitive 的 `face.blend`（不屬於 `face.materials` 時為 0）。 |

| `AxiomToonLights` 欄位 | WGSL 型別 | 每盞局部光的輻射 `光色 × 衰減 × 陰影` 乘上下列權重後加總 |
|---|---|---|
| `ramp` | `vec3<f32>` | `axiom_toon_ramp(N·L, toon.x, toon.y, toon.z, toon.w)` |
| `wrap` | `vec3<f32>` | `max((N·L + toon.w) / (1 + toon.w), 0)`（wrap 漫射） |
| `terminator` | `vec3<f32>` | `axiom_toon_terminator(N·L, toon.z, toon.w)` |
| `specular` | `vec3<f32>` | `smoothstep(specular.y, specular.z, pow(max(N·H, 0), specular.x))`；`specular.x ≤ 0` 時為 0 |

| `AxiomBehind` 欄位 | WGSL 型別 | 單位與範圍 |
|---|---|---|
| `color` | `vec3<f32>` | 已經算好光與霧的顏色，不要再經過 `axiom_finish`。有 HDR 後製時色調曲線最後才套用，所以值可以大於 1。 |
| `position` | `vec3<f32>` | 那個像素上不透明表面的世界位置（公尺）；天空在攝影機的 `far`。 |
| `distance` | `f32` | 從攝影機到 `position` 的距離（公尺）。 |

| WGSL 函式 | 輸入與輸出 |
|---|---|
| `surface(s: SurfaceInput) -> vec4<f32>` | 內容提供的片段 hook，回傳線性 RGBA。材質的 alpha 模式決定遮罩、混合或不透明輸出。 |
| `vertex_offset(p: vec3<f32>, n: vec3<f32>, uv: vec2<f32>, time: f32, params: vec4<f32>) -> vec3<f32>` | 選填的頂點 hook。輸入本地位置（公尺）、本地法線、UV、模擬秒數與槽 0–3，回傳本地頂點位置。省略時沿用 `p`。 |
| `axiom_main_light(p: vec3<f32>) -> AxiomLight` | 世界位置 `p` 的太陽 0（含陰影）。沒有方向光時，使用方塊內建路徑與舊 `diffuse` 共用的預設太陽，方向為 `normalize(vec3(-0.45, 0.85, 0.35))`，線性 RGB 為 `(1.12, 1.0, 0.82)`，取樣預設太陽陰影。原生網格與 `render.toon` 的無燈光相容分支使用 `normalize(vec3(-0.4, 0.8, 0.5))` 和白色強度 0.33。 |
| `axiom_sun_count() -> u32` | 當前視圖打包的太陽數量，最多 4。沒有方向光時含一盞預設太陽。編輯器 Unlit 視圖的數量為 0。 |
| `axiom_sun(i: u32, p: vec3<f32>) -> AxiomLight` | 以 0 起算的太陽索引，按編寫順序。只有太陽 0 可取樣陰影。索引超界時所有欄位為 0。 |
| `axiom_light_count() -> u32` | 當前視圖打包的局部光數，0–32。包含選入預算的 point、spot、area 與 VFX 燈光。 |
| `axiom_additional_light(i: u32, p: vec3<f32>, n: vec3<f32>) -> AxiomLight` | 以 0 起算的局部光索引，`p` 為世界位置，`n` 為用於陰影偏移的單位法線。區域光使用發光面上距離最近的點。支援 point／spot 陰影。索引超界時所有欄位為 0。 |
| `axiom_local_light(p: vec3<f32>, n: vec3<f32>) -> vec3<f32>` | 加總所有局部光的線性漫射光，沿用內建 Lambert 與光源半徑 wrap。 |
| `axiom_local_lights_banded(p: vec3<f32>, n: vec3<f32>, bands: f32, softness: f32) -> vec3<f32>` | 對每盞局部光收到的總強度 `max(N·L,0) × 衰減 × 陰影` 套用同一個 toon ramp（threshold、wrap 均為 0），乘上光色後加總；距離衰減因此也會分段，光的邊緣呈一圈一圈的色帶。 |
| `axiom_toon_ramp(ndl: f32, bands: f32, softness: f32, threshold: f32, wrap: f32) -> f32` | N·L 為 −1–1，`bands` 為 1–8 的整數，`softness` 為 0–1，`threshold` 為 −0.9–0.9，`wrap` 為 0–1。回傳 0–1 分段漫射係數。 |
| `axiom_toon_terminator(ndl: f32, threshold: f32, wrap: f32) -> f32` | 參數同 ramp。回傳 0–`wrap` 的明暗交界色帶權重。 |
| `axiom_rim(n: vec3<f32>, view: vec3<f32>, power: f32) -> f32` | 法線與視線為單位向量，`power` 為正指數（內建 toon 用 0.5–16）。回傳 0–1 輪廓光權重。 |
| `axiom_face_normal(n: vec3<f32>, face_direction: vec3<f32>, blend: f32) -> vec3<f32>` | 兩個世界空間單位向量，以 0–1 混合後正規化。混合向量長度 ≤ 0.0001 時回傳 `n`。 |
| `axiom_toon_style() -> AxiomToonStyle` | 這個 primitive 的 `render.toon` 設定，讓自訂材質重寫 toon 外觀時仍以 `render.toon` 為唯一編寫來源。 |
| `axiom_local_lights_toon(p: vec3<f32>, n: vec3<f32>, view: vec3<f32>, toon: vec4<f32>, specular: vec4<f32>) -> AxiomToonLights` | 對所有局部光做 toon 加總（見上表）。`toon` 的格式同 `AxiomToonStyle.toon`，`specular` 為（指數、smoothstep 下緣、上緣、未用）。自訂程式不可寫迴圈，逐盞光源的組合要由這類引擎函式提供。 |
| `axiom_ambient_light(n: vec3<f32>) -> vec3<f32>` | 編寫了光照的世界回傳半球環境光（赤道、天空、地面三色依 `n.y` 混合）；沒有編寫光照時回傳內建 toon 使用的 0.67 灰。 |
| `axiom_finish(lit: vec3<f32>, p: vec3<f32>) -> vec3<f32>` | 與內建光照路徑相同的結尾：編寫了光照的世界依世界位置 `p` 套用距離霧與色調曲線，否則原樣回傳。自訂材質的輸出不會自動經過這一步。 |
| `axiom_environment(direction: vec3<f32>, roughness: f32, p: vec3<f32>) -> vec3<f32>` | 從 `direction`（不必是單位向量）射到世界位置 `p` 的環境光，線性 RGB。和內建材質的鏡面反射同一個來源：附近的反射探針（含混合與 `box_projection`），不足的部分用天空。`roughness` 0–1，越大越模糊。只是光，還沒乘上反射率。 |
| `axiom_lightmap_light(s: SurfaceInput) -> vec4<f32>` | RGB 是這一點的烘焙光照貼圖（各層乘上權重後的總和），A 是還要保留多少環境光：沒有光照貼圖時是 (0, 0, 0, 1)。方塊沒有光照貼圖。見下面「光照貼圖」。 |
| `axiom_screen_uv(p: vec3<f32>) -> vec2<f32>` | 世界位置 `p` 在這台攝影機畫面上的位置，0–1，左上角是 (0, 0)。 |
| `axiom_scene_behind(uv: vec2<f32>) -> AxiomBehind` | 這台攝影機在 `uv`（同上，超出 0–1 會夾住）看到的背後畫面。只能用在 `alpha` 是 `blend`、`additive` 或 `multiply` 的材質，否則寫入時被拒絕（`scene_behind_needs_blending`）。見下面「背後的畫面」。 |
| `axiom_sample_tex0`、`axiom_sample_tex1`、`axiom_sample_tex2`、`axiom_sample_tex3(uv: vec2<f32>) -> vec4<f32>` | 取樣對應的材質貼圖，使用正規化 UV，回傳線性 RGBA。未綁貼圖的槽使用白色。 |

`axiom_environment`、`axiom_lightmap_light` 與 `axiom_scene_behind` 只能在 `surface` 裡用，不能在 `vertex_offset` 裡用。

### 光照貼圖

```wgsl
fn surface(s: SurfaceInput) -> vec4<f32> {
    let baked = axiom_lightmap_light(s);
    let light = baked.rgb + axiom_ambient_light(s.normal) * baked.a + axiom_local_light(s.world_position, s.normal);
    return vec4<f32>(axiom_finish(s.base_color.rgb * light, s.world_position), s.base_color.a);
}
```

模型要有第二組 UV，世界要有編寫的燈光或環境，和內建材質相同。沒有呼叫這個函式的 shader 照舊不取樣，`observe` 的 `lightmaps.unused` 會列為 `custom_material`。

### 背後的畫面

水、玻璃、熱浪這類表面可以讀到自己背後的畫面與深度。下面是一片會折射、越深越混濁、會反射周圍的水：

```wgsl
fn surface(s: SurfaceInput) -> vec4<f32> {
    let wave = vec2<f32>(sin(s.world_position.x * 3.0 + s.time), sin(s.world_position.z * 4.0 - s.time)) * 0.04;
    let n = normalize(s.normal + vec3<f32>(wave.x, 0.0, wave.y));
    let uv = axiom_screen_uv(s.world_position);
    var behind = axiom_scene_behind(uv + wave * 0.5);
    // 偏移後看到的東西若在水面前方，就改看正後方。
    if dot(behind.position - s.world_position, s.view_direction) > 0.0 { behind = axiom_scene_behind(uv); }
    let depth = distance(behind.position, s.world_position);
    let water = mix(behind.color, s.base_color.rgb, 1.0 - exp(-depth * 0.8));
    let mirror = axiom_environment(reflect(-s.view_direction, n), 0.05, s.world_position);
    let fresnel = 0.02 + 0.98 * pow(1.0 - max(dot(n, s.view_direction), 0.0), 5.0);
    return vec4<f32>(mix(water, axiom_finish(mirror, s.world_position), fresnel), 1.0);
}
```

- `color` 和 `position` 是同一個像素的，不和旁邊的混合；要模糊（毛玻璃）就取幾個位置自己平均。
- 看得到的是所有不透明的東西與天空（含 SSAO）。半透明的表面彼此看不到，粒子、除錯線與後製也不在裡面。
- 畫面每台攝影機每幀複製一次，而且只在有這種表面要畫時才複製（方塊、`render.geometry` 與會動的模型不看是否在鏡頭裡，一律算要畫；沒有 `render.rooms` 時，剛好在畫面左右邊緣外的也算）；世界裡沒有這種材質時不佔記憶體。`observe` 的 `shader_gpu.scene_behind_bytes` 是它佔的位元組數。
- 反射探針拍攝時沒有背後的畫面，讀到的是那個方向的 `axiom_environment`，`position` 在 `far`。
- 這兩個函式要多用綁定組與貼圖槽。顯示卡放不下時 `shader_gpu.last.scene_inputs` 是 `false`：材質照樣能用，光照貼圖當作沒有，背後的畫面用周圍的光代替。視窗不能讀回、又沒有 HDR、FXAA、`render.postfx` 或縮放時，也一樣用周圍的光。

### 材質參數

每個 shader 有 16 個 float 槽。數值使用 `{"slot":4,"default":3,"min":1,"max":8}`，槽索引為 0–15，預設值與範圍必須有限。顏色使用 `{"slot":8,"kind":"color","default":[0.5,1,2,1]}`，連續佔用四槽，起點限 0、4、8、12。RGBA 各分量均為有限線性值 0–16，可表達 HDR。材質用相同名稱及四個數字的陣列覆寫。宣告不可佔用重疊的槽。未宣告的槽填 0，未覆寫的參數使用預設值。

Material Inspector 的 RGBA 欄位與 ACL `set resources[id=render.shaders] /materials/library-toon/parameters/lit_color [0.2,0.9,2,1]` 都走同一筆 `set_field`。舊的四槽標量材質可直接載入。`vertex_offset` 的 `params` 引數維持槽 0–3。

```powershell
.\target\debug\axiom.exe discover shader
.\target\debug\axiom.exe schema render.shaders
.\target\debug\axiom.exe --connect 127.0.0.1:4242 observe-delta --field /shader --field /activation
```

以下範例將檔案內容透過現有協定熱更新。先取得 revision，再 preview。將 `op` 改為 `apply` 後送出同一份編輯即可提交。

```powershell
$axiom = '.\target\debug\axiom.exe'
$connection = @('--connect', '127.0.0.1:4242')
$current = & $axiom @connection query | ConvertFrom-Json
$request = @{
    op = 'preview'
    expected_rev = $current.rev
    edits = @(@{
        kind = 'set_field'
        target = @{kind='resource'; id='render.shaders'}
        field = '/shaders/scan/wgsl'
        value = Get-Content content/shader-lab/scan.wgsl -Raw
    })
}
$request | ConvertTo-Json -Depth 12 -Compress | & $axiom @connection rpc
```

局部調參可以把 `field` 改成 `/materials/scanner/parameters/frequency`，將 `value` 設成數值。顏色範例使用 `/materials/library-toon/parameters/lit_color` 與四分量陣列。`preview` 檢查 WGSL、引用及參數範圍，錯誤回覆包含穩定路徑和可取得的行列。`apply` 成功後，原生視窗會準備 GPU pipeline 再啟用新 revision。相同 WGSL 的材質變更重用 pipeline。管線建立失敗時，`observe` 的 `requested_rev` 顯示新提交，`rev` 仍指向上一版可用狀態，並回報 `activation_failed`。可用 `undo` 追加修復 revision。

### 執行中改參數

動作 `render.material_values` 在遊戲執行中改材質的 `tint` 與 `parameters`，不產生 revision、不重編 pipeline，下一幀就套用在所有使用該材質的東西上。事件綁定、scenario、UI 按鈕與遠端指令都能呼叫：

```json
{"capability": "render", "action": "material_values", "args": {"materials": {
  "screen": {"parameters": {"power": 2.5}, "tint": [1, 0.8, 0.6, 1]},
  "sign": null
}}}
```

- 沒寫到的參數保持目前的值；`null` 回到編寫的值；`"clear": true` 讓沒列出的材質全部回到編寫的值。
- 值要在宣告的範圍內；材質或參數不存在時整筆拒絕，什麼都不改。`alpha`、貼圖與 shader 本身不能這樣改。
- 寫了值就一直用那個值，和編寫的值剛好相同也一樣，要跟回編寫的值就用 `null`。存進 checkpoint，熱更新後仍保留（材質或參數被刪掉，或值不在新的範圍內時，回到編寫的值）。`observe` 的 `material_values` 列出目前改了什麼。
- 看得到這個材質的 `on_change` 反射探針會重拍，所以不要每幀改探針附近的材質（範圍怎麼算、`vertex_offset` 的限制見 `docs/lighting.zh-TW.md`）。`on_load` 的探針拍到什麼就是什麼（包括外掛只改那一幀的值），下次換進來、`render.bake_probes` 或探針的 `source` 改變時才更新。
- 外掛要逐幀改（閃爍、呼吸燈）時，在 `RuntimeSystem::extract` 呼叫 `frame.set_material_parameter("screen", "power", &[v])` 或 `frame.set_material_tint(...)`：只影響那一幀，不是模擬狀態。
- 每幀只上傳和上一幀不同的材質（每個 112 位元組）；`shader_gpu.last.value_uploads` 是累計次數。

## 驗證與範圍

```powershell
. .\scripts\env.ps1
cargo fmt --all
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --workspace
pwsh -NoProfile -File .\scripts\shader-smoke-test.ps1   # 需要 PowerShell 7;腳本開頭 #Requires -Version 7.0
```

原生驗證以 PowerShell 7 執行。測試包含內容包載入、WGSL 診斷、運行中 shader 替換、故意觸發 GPU 管線錯誤後保留舊畫面，以及 GLB 蒙皮網格套用同一材質介面。會對截圖取樣像素驗證顏色，並重跑 FPS、ADV、RTS 與多相機場景。報告與截圖位於 `artifacts/shader-validation.json` 所列的目錄。

新增的 [Effects Atlas](effects-atlas.zh-TW.md) 提供程序化三角網格、可選 `vertex_offset` 函式、additive／multiply 混合、GPU 粒子，以及場景顏色／深度後處理。

GPU 粒子使用引擎內建 compute 管線；自訂材質介面仍不開放任意 compute 或資源 binding。材質節點圖與外部引擎 shader 原始碼匯入尚未支援。自訂程式仍有 16 KiB、16 個使用者函式與 2048 個運算式的上限，且禁止迴圈。透明與網格陰影的上述限制仍適用。
