# 計畫:Engine gaps Phase E3 —— UV1 烘焙 Lightmap(`render.lightmap`)

> 流程:rigorous-plan。前置:Phase A–E2(Antigravity 實作,E2 由 Claude 接手收尾)。
> 勘查來源:Antigravity 的 E3 Codebase Survey(2026-12-03),本計畫已逐條對照現行原始碼核實(見 Phase 1)。
> 需求來源:`D:\ref\AXIOM_ENGINE_GAPS.md` G-02(預留 UV1 給 Lightmap)、G-10(室內立體感:SSAO 或 UV1 Lightmap)。

## Phase 0 — 需求與成功樣貌

**需求**:讓 agent 能照 Unity 的「Baked Lightmap(Mixed: Baked Indirect)」做法,把 Blender Cycles 烘好的間接光貼圖(UV1)套到靜態場景上,使室內家具、牆角有正確的間接光與接觸陰影,同時保留動態直射光、局部光、反射探針高光與 SSAO。

**最終驗收 demo 腳本**
1. `axiom.exe schema typed:render.lightmap` 與 `discover unity_mapping`:看得到 `render.lightmaps`(圖集清單)與 `render.lightmap`(實體的 map/scale_offset/intensity),Unity 對照列從 `not_supported_yet` 變成已支援。
2. `content/lightmap-lab`:一間有家具的房間(GLB 帶 `TEXCOORD_1`),`.hdr` lightmap 圖集,一盞方向光加兩盞點光。
3. `axiom.exe snapshot --camera-script` 拍同一組 3 個鏡頭兩次:lightmap 開/關(`set_field intensity 0`)。開的那組牆角、家具底部有烘焙的間接光與接觸陰影,關的那組回到原本的環境光;兩組的直射光與高光相同。
4. `observe`:`lightmaps` 指標列出已載入的圖集、尺寸、GPU 位元組、等待中/失敗的路徑;沒有 UV1 卻掛了 lightmap 的實體出現在診斷裡。
5. 改寫磁碟上的 `.hdr`(換一張),`watch` 熱重載後畫面更新,不重啟。
6. `undo` 後 lightmap 消失;重開 DB 後 provenance 仍通過驗證。
7. 在 lust-knights-hq 的一間宿舍套用 Blender 烘焙結果,做 A/B 截圖(M5)。

**約束**
- 不加 Bevy;authoring(`axiom-core`)與 runtime(`axiom-runtime`)分離。
- `wgpu::Limits::default()`:自訂 surface mesh pipeline 已用滿 16/16 張 sampled texture,lightmap 不得加進 `@group(0)` 或 `@group(1)`。
- Parity 合約:編輯走通用元件/資源編輯(`add`/`set`/`set_field`),inspector 由 typed schema 產生;需補 parity 表列與測試。
- 效能規則:主執行緒不做長工作;圖片解碼走有界背景 job(沿用 E1 IBL 的解碼/快取/provenance);每幀不配置;預算明確;效能宣稱要有 A/B 量測(標明 debug/release)。
- 外部檔案沿用 E1 的 env path provenance(套件根目錄內、無 symlink、≤ 32 MiB、DB 重開與 undo 重新驗證)。

**Non-goals**
- 引擎內烘焙(path tracer、GPU baker)。烘焙由 Blender Cycles 等外部工具完成。
- Light Probe(動態物件的球諧間接光)、Directional lightmap、Shadowmask / Subtractive 模式。
- `render.mesh` 方塊(沒有 UV)與骨骼動畫角色的 lightmap。
- 自訂 surface shader 取用 lightmap(`SurfaceInput` 不擴充;掛了自訂材質的實體會忽略 lightmap 並發診斷)。
- 自動 UV1 展開。

**未知與假設**
- 假設 Blender glTF exporter 會把第二組 UV 匯出為 `TEXCOORD_1`(M5 實測;M1–M4 用引擎產生的 GLB,不依賴 Blender)。
- 假設烘焙內容是線性 HDR 的間接漫反射照度(Cycles 的 Diffuse / Indirect pass);`.png` 視為 sRGB 編碼後轉線性。

## Phase 1 — 勘查與風險

**已核實的勘查結論**(對照原始碼)
- GPU mesh vertex 已有 `uv1 @location(4)`;glTF importer 讀 `TEXCOORD_1`,缺少時退回 uv0(不記錄有無)。static mesh、`render.geometry`、骨骼網格都帶 uv1。
- `Draw` uniform 432 B、`DRAW_STRIDE` 512 → 尚有 80 B 空間,可放 per-draw 的 scale_offset / intensity / flags。
- `MESH_WGSL = lighting + shadow + shadow_local + ibl + mesh`;自訂材質(`shader.rs::material_module`)把它和 `mesh_surface.wgsl`(佔用 `@group(2)`)串在同一個 module。
- Spike S1(已完成):共用 mesh module 的 pipeline 中,只有 color/outline、wireframe、HDR 變體使用 `[camera, material]` 這個 layout,需要加第三個 group;shadow pipeline 只用 `vs_mesh_shadow`,自訂材質 pipeline 用 `fs_surface`,兩者都不需要。
- 間接光插入點:`mesh.wgsl` authored 分支的 `ibl_out.diffuse`(有 IBL 時)與 `diffuse * axiom_ambient(n) * ao`(無 IBL 時);legacy look 分支與 probe 捕捉分支另計。

**風險清單**
| # | 風險 | 若不成立 | 驗證 | 處置 |
|---|---|---|---|---|
| R1 | 自訂材質 module 與 lightmap 的 `@group(2)` 宣告衝突 | 致命(所有自訂 shader 編譯失敗) | M1 naga 測試 | 比照 `ibl_none.wgsl`:自訂材質用 `lightmap_none.wgsl` stub 組裝;M1 第一個測試 |
| R2 | 第三個 bind group 影響 HDR 背景 build(`hdr_inputs` 複製 layout) | 繞得過 | M1 HDR 截圖 | M1 驗收包含 HDR on 的截圖 |
| R3 | 多張大圖集撐爆 MX150 記憶體 | 繞得過 | M2 量測 | 預算:≤ 8 張、單張 ≤ 2048²、總計 ≤ 8M texels(Rgba16Float 64 MiB) |
| R4 | 靜態網格以 `shared:` 共用 buffer,per-entity lightmap 參數放錯地方會互相覆蓋 | 致命(畫面錯) | M1 兩個實體共用同一 GLB、不同 rect 的測試 | per-entity 參數只放 `Draw`;lightmap bind group 以 map id 快取 |
| R5 | Blender 匯出沒有 `TEXCOORD_1` 或 UV 翻轉 | 繞得過(工具鏈) | M5 實測 | importer 記錄 `has_uv1`;缺 UV1 發診斷 |
| R6 | 間接光重複計算(lightmap + IBL diffuse + ambient) | 畫面過亮 | M2 A/B | 規則:有 lightmap 時取代 ambient/IBL diffuse,保留 IBL specular |

## Phase 2 — 方案(ADR)

**決策 1:資料模型**
- 選項 A:每個實體 `render.lightmap {path, scale_offset, intensity}`。
- 選項 B:世界資源 `render.lightmaps {maps: id -> {path}}` + 實體 `render.lightmap {map, scale_offset:[sx,sy,ox,oy], intensity}`。
- 比較:Blender 烘焙通常一間房一張圖集、多個物件共用;B 讓 provenance 驗證、預算、上傳去重集中在資源,對應 Unity 的 `LightmapSettings.lightmaps` + `MeshRenderer.lightmapIndex/lightmapScaleOffset`,agent 好對照。A 少一層間接,但路徑散在各實體,預算和熱重載都難算。
- 決定:B。後果:多一個資源;`map` 用 `x-ref key:render.lightmaps/maps`,刪除圖集時參照檢查會擋。

**決策 2:GPU 綁定**
- 選項 A:加進 `@group(0)` 或 `@group(1)` —— 自訂材質超過 16 張貼圖上限,否決。
- 選項 B:標準 mesh pipeline 的 `@group(2)` 放「一張 lightmap + sampler」,bind group 以 map id 快取,未掛 lightmap 的 draw 綁一個 1×1 黑色預設 group;自訂材質用 `lightmap_none.wgsl` stub。
- 選項 C:`texture_2d_array` 固定尺寸 —— 圖集尺寸被迫一致,浪費記憶體。
- 決定:B。後果:standard mesh layout 變 3 個 group;同一 map 的 draw 共用 bind group,切換次數 ≤ 圖集數。

**決策 3:光照組合(Baked Indirect)**
- 有 lightmap 的表面:間接漫反射 = `lightmap * intensity * ao`,取代 `axiom_ambient` 與 `ibl_out.diffuse`;保留 `direct`、`axiom_lighting`(局部光)、`ibl_out.specular`/`reflection`、`emissive`;metallic 照 PBR 的 `(1 - metallic)` 縮放。
- 另一選項「Fully baked(含直射)」需要燈光的 baked 旗標避免重複計算 → non-goal。
- toon / unlit / legacy look 分支不套用 lightmap(診斷說明)。
- 反射探針 HDR 捕捉使用同一個 shader,捕捉結果自然包含 lightmap。

**決策 4:載入**:沿用 E1 的 `IMAGE_CACHE`、`open_verified_env_file`、`decode_radiance_hdr` / bounded PNG、`live_image_workers` 解碼上限;互動畫面在載入完成前退回一般環境光,headless `--screenshot`/`snapshot` 嚴格等待並在失敗時不寫 PNG。

## Phase 3 — Milestones

**M1 walking skeleton**
- 範圍:`render.lightmaps` + `render.lightmap` 型別、schema、驗證、provenance(resolve/write/reopen/undo);`lightmap.wgsl` / `lightmap_none.wgsl`;`@group(2)` layout 與預設 group;`Draw` 加 `lightmap` vec4(scale_offset)+ 旗標/強度;`mesh.wgsl` authored 分支的間接光替換;同步載入一張 `.hdr`;`content/lightmap-lab` 最小版(引擎產生的帶 UV1 平面與方塊 + 程式產生的漸層 `.hdr`)。
- 驗收:snapshot 看得到漸層出現在地板上;HDR on/off 都能截圖;所有自訂 shader 測試仍通過(R1);兩個實體共用同一 GLB、不同 rect 時各自正確(R4)。
- 風險:R1、R2、R4。

**M2 光照正確性與預算**
- 範圍:IBL/無 IBL 兩條分支、PBR metallic、AO map、SSAO 共存、toon/unlit/legacy/自訂材質的忽略與診斷;importer `has_uv1` 與缺 UV1 診斷;預算(R3);`observe` `lightmaps` 指標。
- 驗收:lightmap-lab A/B 截圖(開/關)直射光與高光一致、只有間接光變化;超預算的世界在 commit 時被拒,錯誤訊息具體。

**M3 載入、熱重載與保存**
- 範圍:背景解碼與快取、互動退回、headless 嚴格等待;`asset_reload` 監看 lightmap 檔;undo / DB 重開 / packaging 搬移。
- 驗收:換磁碟上的 `.hdr` 後 watch 更新畫面;壞檔時有 typed 診斷,畫面退回、主執行緒不卡(量測 frame time);`package` 後的遊戲資料夾可正常顯示。

**M4 AI / 編輯器可用性**
- 範圍:`discover unity_mapping` 更新、`docs/lightmaps.zh-TW.md`(含 Blender Cycles 烘焙流程與 UV1 注意事項)、typed schema 與 inspector 表單、`ops::default_value`、parity 表列與 parity 測試(通用元件編輯在 GUI 與 ACL 結果一致)。
- 驗收:只看 `discover` 與文件,照步驟以 ACL 在空世界掛上 lightmap 並截圖成功。

**M5 真實內容與量測**
- 範圍:Blender Cycles 烘焙腳本(`D:\ref\scripts`,外部工具鏈)、lust-knights-hq 一間宿舍 A/B;release build frame time A/B(lightmap 開/關)。
- 驗收:A/B 截圖肉眼檢查;量測紀錄(release,MX150)。

## Phase 4 — Pre-mortem

1. **整合炸在自訂 shader**:lightmap 宣告污染自訂材質 module → M1 第一個測試就是全部自訂 shader 的 naga + pipeline 驗證(R1)。
2. **HDR 背景 build 與 layout 不同步**:`hdr_inputs` 拿到舊的兩個 group 的 layout → M1 驗收強制 HDR on 截圖;layout 只在一處建立並傳遞。
3. **範圍爆在「順便做 Light Probe / Directional / 引擎內烘焙」**→ 已寫入 non-goals。
4. **最樂觀的是 M3**(熱重載與 provenance 在 E1 花了很多輪審查)→ 盡量重用 E1 的函式,不另寫一套;若 M3 超過一個 session,拆成 M3a(載入/退回)與 M3b(熱重載/保存)。
5. **Codex 審查不收斂**→ 依使用者決定的規則:只修本階段造成的回歸與 P0/P1,範圍外 P2 進 `docs/reviews/engine-gaps-backlog.md`。

## Phase 5 — 執行協定

1. 每個 milestone 用 `rigorous-change` 實作;驗收證據(截圖路徑、測試輸出、量測)寫在本檔「執行紀錄」。
2. 每個 milestone 結束:`cargo fmt --all`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`;渲染改動跑 GPU 截圖並親眼檢查;再送 Codex(唯讀)審查,依收斂規則處理。
3. 偏離計畫時先在本檔加補記再改。
4. 每個 milestone 收工寫 `WORKLOG.md`。

## 執行紀錄

**M1 walking skeleton(2026-12-06)**
- 實作:
  - `axiom-core/src/lightmap.rs`:型別、schema、驗證,以及 `unknown_lightmap` world validator。
  - 圖集路徑加入 `collect_world_env_paths_with_ptrs` 與 runtime 的 `ibl::resolve_package`,寫入驗證、DB 重開、undo、預熱、熱重載監看、headless 嚴格驗證都沿用 E1。
  - runtime 端:
    - `lightmap.rs`:每次 runtime build 解析一次。
    - `lightmap.wgsl` 與 `lightmap_none.wgsl`;`MESH_SURFACE_WGSL` 供自訂材質使用。
    - `mesh.wgsl` 的 authored 分支做 Baked Indirect 替換。
    - `mesh_render.rs`:`@group(2)` 圖集快取與黑色預設 group;lit、wireframe、outline、capture 每條路徑都綁定 group 2。
  - `content/lightmap-lab`:`lightmaps/generate.js` 產生 `.hdr` 圖集,以及 UV0 鋪 4 次、UV1 為單位正方形的 `panel.glb`。
- 驗收證據(debug、MX150 Vulkan、隔離 DB):
  - lightmap-lab LDR 截圖,以及 HDR + bloom + SSAO 截圖。
  - procedural 地板與共用 GLB 牆板左右各半、接縫連續(R4)。
  - shader-lab、style-lab、render-lab 回歸截圖正確(R1)。
  - CLI 錯誤可回復:未知 map、超出範圍、刪除被參照的圖集、9 張、套件外路徑。
  - `intensity 0` 提交後重開 DB 截圖,undo 後還原。
  - 壞檔讓 headless 截圖失敗且不寫 PNG。
- 補記(影響 M3):
  - E1 `IMAGE_CACHE` 只有 16 格且滿了整批清空。尚未上傳的圖集在「宣告圖片超過 16 張的 headless」或「`bake_probes` 清快取後的互動模式」可能不會載入。M3 改成 renderer 自己持有解碼結果,不再只靠共用快取。
  - 壞檔診斷目前沿用 `render_ibl_not_ready` 指向 `/resources/render.environment`;M3 改成指向 `/resources/render.lightmaps/maps/<id>/path`。
  - 互動模式下「未就緒退回 → 載入完成」的轉換尚未實測(M3 驗收)。
  - 場景反射探針的簽章包含每個 mesh 的 lightmap 擺放(path、scale_offset、intensity),但不含圖集內容。圖集第一次載入完成、或檔案內容更新時,`OnChange` 探針不會重烘(M3 與載入狀態一起處理)。
- Codex 審查:
  - R1:P1 探針簽章缺少 lightmap(已修)。
  - R2:P1 陣列形式繞過 provenance(已修,world validator 檢查 JSON 形狀),以及兩個由 R1 修正造成的 P2(已修)。
  - `..` 先被 canonicalize 吃掉的 resolver 行為是 E1 既有問題,已記入 backlog。

### M2 光照正確性與預算(2026-12-06,Claude,未 commit)

做了什麼:
- importer `PbrMaterial.has_uv1`:glTF 依有無 `TEXCOORD_1` 設定;程序幾何設為 true,且 UV1 一律寫入表面展開(`barycentric_uv` 時 UV0 才是重心座標)。
- 驗證:`lightmap_owner`(write validator,只拒絕這次寫入新增的違規實體:`render.lightmap` 必須在 `render.static_mesh` / `render.geometry` 實體上,含 prefab)。`lightmap_budget`(write validator,只在 `render.lightmaps` 變動時執行):單張每邊 ≤ 2048,相異圖集總 texel ≤ 8M。透過已驗證的 opener 讀 header(PNG 完整 IHDR;Radiance 必須是 `#?RADIANCE`/`#?RGBE` 加 `FORMAT=32-bit_rle_rgbe` 且解析度行有換行結尾),副檔名必須與內容相符。已超預算的舊 revision 可以做部分修復:不新增壞路徑、超出量不增加;被拒時指向這次新增的違規。
- Renderer:`prepare(.., authored_lighting)`;只有被繪製且會取樣的 primitive 才綁定圖集(依序排除 unlit、toon、缺 UV1、空 index range、隱藏)。超預算的保護:每邊上限、總量,以及 `lightmap_evictions` 先確認放得下才釋放;本幀需要的圖集先標記 `wanted`;被拒的替換會釋放舊 upload。
- `observe` `metrics.lightmaps`:`{atlases, texels, gpu_bytes, budget_texels, bound_entities, unused: {reason: {entities, example}}}`,reason 有 pending / over_budget / custom_material / legacy_look / unlit / toon / missing_uv1。計數器不配置記憶體。

驗收證據(debug,MX150,隔離 DB,scratchpad `e3\ab`):
- A/B:常數圖集 = ambient 0.35,與移除元件的世界比較。無 IBL:最大差 1/255(RGBE 量化 0.3496),佔 2.3% 像素。IBL(`sky_ibl: true`,均勻 0.35 天空):最大差 1/255。敏感度:左側 intensity 2 → 115771 像素差約 15/255。直射光、陰影、高光不變,只有間接光變。
- 超預算 commit 被拒:新 DB `--pack big`(4096×16)→ `lightmap_budget`;既有 DB 切換 package 同樣被拒,rev 維持 1。總量上限用真實檔案的單元測試驗證。
- observe:legacy → `legacy_look: 4`;diag → custom_material / missing_uv1 / toon 各 1,bound 1;commit 後磁碟上的圖集換成 4096×16 → `over_budget: 4`、atlases 0。
- `apply` 在 sun 上加 `render.lightmap` → `lightmap_owner`;加在 ball(geometry)上 preview 通過。
- 迴歸截圖:shader-lab、style-lab、render-lab、lightmap-lab 正常。

補記(計畫 → 實際 → 原因):
- 計畫寫「intensity 0 回到 ambient」→ 實際是 intensity 0 = 零間接光;A/B 的「關」= 移除元件。shader 以 lightmap 取代 ambient,0 就是 0。
- 計畫:預算由 runtime resolver 記錄尺寸 → R2 實作過,R3 撤回,改成每次寫入以 verified opener 重新讀 header。快取繞過了 verified opener(symlink TOCTOU),重烘焙後尺寸也會過期。代價已量測(8 張 1024² 圖集,warm cache):中位數 debug 6.7 ms / release 9.1 ms,最大 11 ms,約每張 1 ms;只在 `render.lightmaps` 變動時發生。移到背景 writer 列入 backlog。
- 計畫:owner 規則用 strict world validator → 改成 write validator 比較違規實體集合(strict 是整個世界的粒度,舊違規會掩蓋新違規)。
- 有 IBL 時 baked 分支的漫反射權重是 `diffuse = color*(1-metallic)`,沒有 IBL 的 `(1-F)` 項;與無 IBL 的 ambient 分支一致(Unity Baked Indirect 也不乘 Fresnel)。

Codex:R1 6×P1 + 5×P2,R2 2×P1 + 3×P2,R3 2×P0 + 1×P1 + 2×P2(全部來自 R2 的尺寸快取,已撤回),R4 2×P1 + 2×P2,R5 1×P1 + 2×P2,R6 0 P0 / 0 P1 / 3 P2(#2 已修;#1、#3 進 backlog)。延後項目見 `docs/reviews/engine-gaps-backlog.md`(R1 #6 #7 #8 #10、R2 #1、R6 #1 #3)。

### M3 載入、熱重載與保存(2026-12-06,Claude,未 commit)

做了什麼:
- 載入:renderer 主動要求圖集解碼(`IblGpu::request_atlas`,沿用 E1 的有界背景解碼、失敗追蹤、publish 後恢復),不再只靠世界建立時的預熱與 16 格共用快取。已上傳的圖集被快取逐出時保留上傳、不重解碼;有較新 publish(`LightmapAtlas.token`)或載入失敗(`env_path_needs_recovery`)時才重新要求。解碼失敗釋放上傳、畫面退回 ambient。
- 互動:新 reason `failed`;`observe` `metrics.lightmaps.unused.<reason>` 帶 `map`,`failed` 帶解碼錯誤文字。無 IBL 計畫的幀改用 `reset_keeping_images`,保留已宣告圖集的 pending/failed 狀態(以前每幀清掉,壞檔每幀重解碼)。
- headless 嚴格:revalidation 只保留圖集的解碼(`HeadlessImages.atlases`,本幀使用,不受快取逐出影響),驗證沿用同一次讀取。壞圖集錯誤碼 `render_lightmap_not_ready`,指向 `/resources/render.lightmaps/maps/<id>/path`(`RenderFrame.lightmap_ptrs`,每次 runtime build 算一次)。prepare 後仍有 failed/over_budget/pending 也拒絕截圖。
- 探針:場景簽章折入上一次 `prepare` 取樣的圖集 `(path, w, h, bytes_hash)`(`with_lightmap_atlases`);strict 幀改用 revalidated 圖集。圖集載入、換檔、退回都會讓 `OnChange` 探針重烘。
- 熱重載:watcher 與手動 `reload_assets` 遇到被刪或無法驗證的 env 圖時 `mark_env_image_unavailable`,known-corrupt 分支也改成記錄失敗。這也套用到天空與探針圖(以前刪檔後持續顯示舊解碼)。
- packaging:`resolved_files` 加入 `render.lightmaps`。以前 `package` 把圖集列為 unreferenced 並建議 `--exclude`。

驗收證據(debug,MX150,隔離 DB,scratchpad `e3\m3`、`e3\m3live`、`e3\m3manual`):
- headless 截斷圖集:`render_lightmap_not_ready` @ `/resources/render.lightmaps/maps/room/path`,訊息含 `truncated HDR scanline 85`,不寫 PNG。修好後截圖與原圖逐像素相同。
- `play --watch`,含一個 OnChange scene probe:start bound 4、bakes 1 → 換 4×4 圖集 texels 16、bakes 2 → 壞檔 atlases 0、`failed`(含錯誤)、bakes 3,畫面退回 ambient(截圖目視),log 只失敗一次 → 修好 bound 4,與 start 截圖只差 HUD → 刪檔 `failed`(lstat)→ 還原 bound → `render.bake_probes` 後仍 bound。
- 不開 watch:刪檔 + `reload_assets` → `failed`;還原 + reload → bound 4。
- `package`:修前 unreferenced 含 `lightmaps/room.hdr`;修後 referenced 3。打包後的 player smoke + 截圖 bound 4,與原截圖只差標題列。
- 重開 DB(只用 `--db`)bound 4;undo:移除 `floor/left` 的 lightmap → bound 3 → `undo 1` → bound 4,畫面同原圖(只差 HUD)。
- 主執行緒:壞檔期間 `last_slow` 只有 `render_present`(主要是 acquire wait),解碼在 `ibl_image` worker。沒有完整 frame time 分布量測(`observe` 只給 last_slow 與 slow_frames)。

補記(計畫 → 實際 → 原因):
- 計畫「renderer 自己持有解碼結果」→ 只有 strict 幀持有(revalidated 圖集);互動模式持有的是 GPU 上傳,CPU 像素不保留。上傳後就不需要像素,保留會多一份記憶體。
- 計畫只提 lightmap 的熱重載 → watcher 的 unavailable 標記也改變了天空與探針圖被刪時的行為(退回並報錯,不再沿用舊解碼)。這是 Codex R1 #3 的修法,影響 E1 行為。
- 探針簽章在互動模式有一幀延遲(用上一次 prepare 的圖集);strict 幀沒有延遲。

Codex:R1 1×P0 + 4×P1 + 2×P2(P0/P1 已修),R2 3×P1 + 3×P2(P1 已修),R3 1×P1 + 2×P2(P1 已修),R4 0 P0 / 0 P1 / 1×P2。延後項目見 `docs/reviews/engine-gaps-backlog.md`(E3 M3 R1 #6 #7、R2 #4 #5 #6、R3 #2 #3、R4 #1,以及 `render.mesh_library` 打包)。

### M4 AI / 編輯器可用性(2026-12-06,Claude,未 commit)

做了什麼:
- `discover lightmaps`(`lightmap::topic()`):Unity 對照、步驟(烘焙 → 套件宣告 → 初始化新 DB → 編寫燈光 → `add` → 共用圖集 → 驗證)、語意、observe、8 個 unused reason、預算、錯誤碼、熱重載、文件路徑。`discover unity_mapping` 的 Baked Lightmap 列改為支援,Light Probe 另列 `not_supported_yet` + workaround。
- `ops::default_value`:`render.lightmaps` = `{"maps":{}}`;`render.lightmap` = 依字母排序第一個有字串 `path` 的圖、`[1,1,0,0]`、1;沒有就 `no_default`。ACL `add` 不帶 JSON、`resource create`、Inspector Add component 都走這一個函式。
- `docs/lightmaps.zh-TW.md`(資料模型、已實測的代理流程、Blender 烘焙指引〔標明未驗證,M5 補〕、`scale_offset` 與 Unity 換算、觀察、預算 / 錯誤、熱重載 / 打包、不支援項)。parity 表新增一列。
- 測試:`lightmap::tests::default_names_the_first_declared_map_and_discovery_lists_the_workflow`、`tests/ops.rs::lightmap_add_defaults_to_the_first_declared_atlas`、`parity::lightmap_component_and_field_edits_match_acl`(拿掉預設值時 editor 路徑變 `no_default`,測試失敗)。
- typed schema / Inspector 表單在 M1 已有,這次沒有改;Inspector 只畫已存的欄位(backlog)。

驗收證據(debug,MX150,scratchpad `e3\m4\acc`):
- 新套件(manifest + world,宣告 `room`、ambient)→ `--pack` 初始化 → ACL `create empty id=floor / add floor render.geometry / add floor render.lightmap / create light directional / create camera` → 元件 `{map: room, [1,1,0,0], 1}` → `play --smoke-frames 30 --screenshot`:`lightmaps.bound_entities 1`、`unused {}`,截圖看得到圖集的雙色。A/B:`intensity 0` 背光面變全黑(pngdiff mean 2.56,只在球體)。
- 沒宣告圖時 `add` = `no_default`、指名 = `unknown_lightmap`(core 測試)。
- 打包:`export` 回套件後 `package` 被拒(絕對路徑 `escapes package root`);改回相對路徑後 `package` 成功(referenced 3)。

補記(計畫 → 實際 → 原因):
- 驗收過程發現 `play --pack` / `editor --pack` 會取代資料庫裡的世界,先前的 ACL 編輯消失。流程改成「`--pack` 只用於初始化,之後不帶」,寫進 topic 與文件。
- 計畫沒提打包編輯後的世界:`export` 寫出絕對路徑是 E1 既有行為,文件給 workaround,修法列 backlog。
- `create cube` 不能掛 lightmap(方塊網格),流程改用 `create empty` + `add render.geometry`(預設是球體)。

Codex:R1 0 P0 + 7×P1 + 5×P2(全修,皆為文件 / topic 正確性與一個預設值邊界),R2 0 P0 / 0 P1 / 3×P2 + 2×P3(4 項文字已修,R2 #2 Inspector 欄位列 backlog)。

### M5 真實內容與量測(2026-12-06,Claude,未 commit)

做了什麼:
- `D:\ref\scripts\bake_lightmap.py`(repo 外,Blender 5.2.2 無頭):JSON 設定驅動;匯入 GLB 並把世界矩陣烘進頂點、在盒子六個平面切開(盒內烘焙、盒外留作遮擋與反彈)、新增 UV map 2、照 Axiom 單位放 Cycles 燈(點光在 `d_ref` 校正、太陽 `π·I`)、兩次 Diffuse 烘焙相加(Indirect 全燈 + Direct 關燈)、自寫 RGBE `.hdr` 並讀回比對、匯出 GLB 並檢查 `TEXCOORD_1`;輸出先寫暫存檔、全部驗過才 `os.replace`。
- `D:\ref\lightmap_ab\dorm_f4`:`make_pack.js`(從遊戲世界產生 A/B 套件與烘焙設定,20 盞 HQ 燈)、`ab.sh screens|perf|pairs`(隔離資料庫)、`results/`(原始截圖、差圖、量測 JSON)。
- `docs/lightmaps.zh-TW.md` 的 Blender 章節改為已實測的流程與數字;`discover lightmaps` 第 1 步同步;backlog 新增 6 列。

驗收證據:
- 宿舍 F4(3299 面、31 材質、82 個匯入網格中 81 個留作遮擋)1024² / 512 samples CPU 5 分 20 秒;31/31 primitive 有 `TEXCOORD_1`;`.hdr` 讀回誤差 0.39%。
- A/B(debug,1920×1080,`ab.sh screens`):B `bound_entities 1`、`unused {}`;天花板變亮、家具底下與牆腳變暗;平均差 5.88/255(直接光主導,只有太陽與吊燈投影)。截圖已目視檢查。
- 切口法線(R4):直接用 bmesh 切會把切口新角點的自訂法線內插錯(合成測試 51°;宿舍區域 42 / 10,065 個角點 > 1°,最大 135°);改成切前存成角點屬性、切後設回,合成測試 0°、平滑球 0.35°,並重烘。
- 時間(release,MX150,1920×1080):5 回合交錯與 10 組配對,配對差中位數 world −0.36 ms、total −0.61 ms,B 較慢 4/10,漂移 15→43 ms;第二次 `ab.sh pairs`(修正太陽方向後、切口法線修正前的圖集)world 13→176 ms、配對中位數 +4.0 ms、B 較慢 8/10,兩次正負號相反:**量不出差異**,不宣稱。記憶體:GPU 8 MiB;CPU 影像快取也留約 8 MiB(backlog)。
- 腳本邊界(實測,exit 1):輸出 / 暫存路徑等於輸入(同路徑、硬連結、`room.tmp.glb`)、沒副檔名、輸出是資料夾、盒內沒幾何、已有兩組 UV。斜切父物件頂點誤差 0.0(R1 做法 0.41);自訂法線在 2× 縮放 / 鏡像下誤差 2e-5(R2 做法 0.32 / 0.86),`hq_arch` 不受影響(兩版皆 ≈0,所以圖集不必重烘)。另一個程序鎖住 `.hdr` 時重烘失敗,三個舊輸出的雜湊不變、沒有殘留。

補記(計畫 → 實際 → 原因):
- 計畫寫「用 Blender 存圖」;實測 `Image.save()` 把線性 HDR 套上 sRGB(0.2377 → 0.525),改為腳本自己寫 RGBE。第一次 A/B 結論因此作廢重做。
- 計畫只說「Diffuse Indirect」;Axiom 用圖集取代的是整個環境光項,所以要加上天空的直接光(第二次關燈烘焙)。
- 計畫沒考慮裁切:只刪盒外幾何會讓外面的光漏進來,改為切開保留遮擋物。
- 時間 A/B 量不出差異:MX150 上同一設定的漂移遠大於取樣成本,不做宣稱。
- 遊戲本身不會用到這張圖:總部建築是 `animation.player` 資產,不能掛 `render.lightmap`;A/B 用獨立套件。

Codex:R1 1×P0 + 8×P1 + 3×P2(全修),R2 1×P0 + 3×P1 + 4×P2 + 1×P3(全修;落差曲線與 emissive 為文件修正),R3 2×P0 + 3×P1 + 4×P2 + 2×P3(全修:`ab.sh` 模式先驗證、暫存路徑納入別名檢查、整組發佈與回復、自訂法線、`pairs` 斷行、截圖 JSON 分檔、summarizer 依編號配對且失敗即停、文件指令引號、離群值、交點順序、陰影敘述),R4 1×P0 + 3×P1 + 2×P2 + 1×P3(全修:既有 `.bak` / `.tmp` 拒絕、輸出鎖、還原逐步盡力並回報、切口法線、summarizer 需要兩組與有效計時、截圖 / 計時檢查尺寸、記憶體數字標明資料集),R5 0×P0 + 2×P1 + 3×P2(全修:每個輸出各自一把鎖;換檔中途被強制結束無法原子,改為文件寫明保證範圍、`.bak` 即上一份完整輸出並由下次執行提示;截圖統計相同不宣稱逐像素相同;擷取檢查綁定數;暫存清理逐檔不拋錯),R6 0×P0 + 1×P1 + 3×P2 + 1×P3(全修:所有寫入路徑同一個鎖命名空間、取得鎖失敗一律釋放、換檔階段記錄檔與依階段的還原說明、文件註明只檢查最後一幀綁定、計時資料集標明圖集版本),R7 0×P0 + 2×P1 + 4×P2 + 1×P3(R5–R7 的手動還原說明被證明容易誤用,改為自動還原:原子寫入的記錄檔記下每個輸出原本是否存在,出錯與被強制結束共用同一個可重跑的 `recover()`;鎖記錄擁有者 pid 與記錄檔,擁有者已死就先還原再接手;取得鎖後立即登記;每個網格合併前檢查 UV;summarizer 先驗證再輸出。六種中斷狀態(舊輸出 / 首次烘焙 / 還原後中斷 / cleanup 中斷 / 死掉的擁有者 / 活著的擁有者)以注入測試驗證),R8 0×P0 + 3×P1 + 4×P2(三個 P1 都是多個烘焙爭搶重疊輸出時的競態:改為整台機器一次一個烘焙,用作業系統檔案鎖〔行程死掉自動釋放,不再有過期鎖與接手〕加單一記錄檔,拿到鎖後先完成上一次中斷;記錄檔新增 staging 階段處理烘焙中途被結束的暫存檔;summarizer 只接受標準檔名。另一個行程持有鎖時被拒、強制結束持有者後立即可用,皆以實際行程驗證),R9 0×P0 + 2×P1 + 2×P2 + 1×P3(全修:輸出路徑轉成絕對路徑並拒絕隨磁碟目錄而變的 `D:pack/x`;鎖與記錄檔移到固定的 `%LOCALAPPDATA%/axiom/bake_lightmap`,腳本的任何複本或連結共用;用 `lexists` 保留懸空的符號連結;文件寫明強制結束後到下次執行前可能缺檔;summarizer 以字串比對執行編號),R10 0×P0 + 5×P1 + 2×P2(全修,皆為對抗性邊角:還原後在鎖內重新驗證路徑〔硬連結別名實測被拒〕、副檔名用 `splitext` 檢查〔`.glb` 被拒〕、記錄檔記下輸出目錄身分〔junction 改指 v2 時拒絕且 v2 不變,改回後自動完成〕、拒絕巢狀輸出、狀態目錄改用系統 API、summarizer 檢查綁定、輸出目錄烘焙前建立)。R10 之後停止自動審查迴圈;使用者決定不跑 R11,M5 於 2026-12-06 結案。
