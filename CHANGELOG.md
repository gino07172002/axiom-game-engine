# 外掛 SDK 變更紀錄

外掛 crate 以 git tag 依賴引擎(`axiom`、`axiom-player`、`axiom-runtime`、`axiom-core`,需要時加 `axiom-action`、`axiom-combat`)。升級時只改 `Cargo.toml` 裡的 tag。這份紀錄列出每個 tag 對外掛可見的介面變更;標成 **破壞性** 的項目需要修改外掛程式碼或內容。用法說明見 `docs/user-guide.zh-TW.md`「原生外掛」與 `docs/shaders.zh-TW.md`。

```toml
[dependencies]
axiom = { git = "https://github.com/gino07172002/axiom-game-engine.git", tag = "plugin-sdk-m5.1" }
axiom-runtime = { git = "https://github.com/gino07172002/axiom-game-engine.git", tag = "plugin-sdk-m5.1" }
# axiom-player、axiom-core… 使用同一個 tag
```

## 未發行(Axiom UI 遷移 M1)

- 行為:Play、發行版玩家程式與編輯器先開啟視窗,並在背景建立世界。載入畫面顯示世界標題與進度。套件內容與資料庫目前版本相同時,不新增修訂版。
- **新增**:模組 `axiom_runtime::ui_host`(`UiHost`):以 Axiom UI(`D:\Axiom_UI`,git 依賴固定在 `13301c8`)繪製、疊在每一幀最上層的介面,並集中決定哪些滑鼠輸入給它。開發用的 Play 視窗(非編輯器、非發行版玩家程式、非 headless 擷取)左上角多了一個 FPS 讀數,點一下切換是否顯示幀時間。
- **新增**:模組 `axiom_runtime::plugin_hud` 與 `RuntimeSystem::hud`(預設 `None`)。系統實作 `Hud`,以 AUL 文件加上每幀寫入的值描述 HUD,由宿主用 Axiom UI 繪製;外掛不需要依賴任何 UI 套件。編輯器的 Game 分頁也用它顯示。範例:`crates/plugins/action/src/hud.rs`。
- **新增**:`Hud::paint` 與模組 `axiom_runtime::marks`(`Painter`、`TextStyle`):系統每幀直接畫會移動的標記(名牌、血條、準星),畫在所有 HUD 文件之下,不接收輸入。只畫標記的 HUD 不用寫 `document` 與 `update`(都有預設)。範例:`crates/axiom-runtime/src/nameplate.rs`。
- **新增**(`Hud`,都有預設):`menu`(HUD 自己負責開始、暫停、結束,宿主不畫開發列)、`areas`/`area`(指定的元件把滑鼠直接交給 HUD:拖曳、點擊、雙擊、滾輪)、`frame`(每幀一次的動作)。`HudView::console`;`HudValues::{slider, fresh, reveal}`;`Painter::pointer`。範例:`crates/plugins/showcase/src/hud.rs`、`crates/plugins/rts/src/hud.rs`。
- **新增**:`axiom_runtime::ui::Action::Pause`。用 `match` 列舉 `Action` 而沒有 `_` 分支的外掛要補上。
- 行為:編輯器的選單列與下拉選單可以用鍵盤操作(Tab 到選單列,方向鍵、Home、End 移動,Enter 執行,Esc 關閉);比視窗高的選單可以用滾輪捲動;停用的項目把滑鼠停在上面會說明原因。
- 行為:編輯器面板的文字欄會顯示輸入法組字中的字,候選字視窗在游標旁。
- `HudFrame::rect` 給的是元件現在在畫面上的位置(算進捲動)。
- 行為:編輯器的 Input Map 與 World 分頁改用 Axiom UI。World 的 HDR、Bloom、SSAO 數值除了滑桿,也可以直接打字。
- 行為:編輯器的 Resource 面板改用 Axiom UI。陣列每一項右端有選單(上移、下移、在前面插入複本、刪除);用 Tab 連續改幾格只算一次寫入。
- 行為:編輯器的 Material 面板(含 shader 原始碼)改用 Axiom UI。數值可以直接打字或拖曳;shader 的顏色參數有色塊可以挑色(挑色只有 0 到 1,更亮的值用打字,上限 16);改回原值的參數不再寫進材質;原始碼有語法顏色,錯誤的那一行畫底線。
- 行為:編輯器 Graphs 分頁右欄(狀態、轉移、規則、動畫控制器)改用 Axiom UI。條件可以包條件、動作清單可以移動與複製;動畫圖層的權重參數、速度、循環與遮罩骨頭現在可以直接編輯,不必寫 JSON;圖層可以改名和換順序。沒有選取時列出圖的檢查問題,點一下選到它。
- 行為:編輯器 UI Editor 分頁右欄(選取的面板、widget、特效)改用 Axiom UI。按鈕的指令可以在表單裡整個編輯(原本只能換事件、語系與頁面,其他要寫 JSON);還沒填完的指令先留著並說明缺什麼,不會寫入。特效可以加條件。
- 行為:開發 Play 視窗的開發列、精簡按鈕、輸入情境列、暫停提示與編輯器 Play Maximized 的控制按鈕改用 Axiom UI。`ui::UiState` 多了 `bars`(預設 `false`:`draw_ui` 照舊用 egui 畫這些)。
- 行為:編輯器 UI Editor 的畫布與名牌列、Play 的除錯疊層改用 Axiom UI。畫布和遊戲用同一份排版;除錯疊層現在在遊戲的 HUD 下面。
- 行為:Play 的開發者主控台改用 Axiom UI:有關閉鈕,執行結果最新的在上面;在編輯器的 Game 分頁裡玩時也能打字。
- **破壞性**:遊戲的介面只由 Axiom UI 畫,不再有 egui 的版本。移除 `WorldRuntime::{draw_ui, ui_layout_observation}`、`ui::{configure, base_fonts, draw_generic}`、`bound_ui::{draw, UiLayout, layout_observation}`、`branding::egui_icon`、`input::draw`,以及 `UiState` 裡畫面用的欄位(包含 `bars`、`content_hud`、`plugin_hud`、`targets`、`textures`);`Renderer::render` 少了 `game` 參數;`bound_ui::PreparedImage` 改成 `size` 加 `rgba`(直接 alpha),`PreparedFont` 的 `name` 改成文字。要在測試裡看版面或按按鈕,用 `content_hud::ContentHud`:`prepare`、`mark_drawn`,再用 `controls`、`pointer`、`key`、`commands`、`ui_layout`;範例:`crates/axiom-runtime/tests/hud/mod.rs`。
- 行為:HUD、系統的 HUD 或宿主的列畫不出來時(例如 widget ID 以 `axiom.session.` 開頭),以前換成 egui 畫,現在那一部分不顯示,遊戲繼續;原因寫到主控台、Problems、stderr 與 `observe` 的 `interface_error`,換世界時再試一次。命令列截圖(`--screenshot`、鏡頭腳本)缺了這一部分就失敗。
- 行為:視窗的 surface 沒有 8-bit RGBA 或 BGRA 格式時,開窗直接報錯(以前會少掉介面)。
- 修正:`verify` 的缺字檢查(`missing_glyph`)改查 HUD 真正使用的字型:內容自己的與系統的。以前查的是 egui 內建字型加微軟正黑體,結果可能和畫面不同。
- **破壞性**:引擎不再依賴 egui。移除 `Renderer::render` 與公開欄位 `Renderer::egui`;編輯器的外觀與操作不變。剪貼簿改為直接用 `arboard`。
- **破壞性**:移除 `bound_ui::draw_canvas` 與 `nameplate` 的 `Look`、`look`、`measure`、`paint`(只有編輯器用過)。要在畫面上畫名牌,加 `ui.nameplate` 元件即可。
- **新增**:ACL `ui widget WIDGET JSON` 與 `ops::put_ui_widget`,整個取代一個 widget(可以拿掉欄位)。
- 行為:沒有改過的欄位不會寫進內容;改回「不寫也一樣」的值時,那個欄位會從內容拿掉(狀態、轉移、圖層、參數、widget、特效)。
- 行為:編輯器的 Preferences、吸附間距視窗與 VFX 分頁的數值改用 Axiom UI。VFX 選中的 key 與色標在右邊的表單編輯;顏色的四條滑桿改成四個可拖曳的數字。
- 行為:面板很窄時,表單的名稱欄會縮短,放不下的數字滑過去看得到完整值。
- 行為:編輯器的 Prefab 面板改用 Axiom UI。欄位是一行一個的清單,數字按住左右拖曳(Shift 慢、Ctrl 快),Esc 取消;Tab 與 Shift+Tab 換欄;物件欄直接在清單裡搜尋,也可以從 Hierarchy 拖進來。
- 修正:GPU 閒置十幾秒後(例如視窗縮到最小再還原),新出現的面板或貼圖可能一直是空白(在 NVIDIA MX150、Vulkan 上重現)。
- 修正:在編輯器面板的欄位按 Enter 或 Esc 之後,快捷鍵不用先點別處就能用。
- 修正:編輯器寫入得比預覽快時,剛存好的 Inspector 編輯不再顯示成未存的草稿。
- 依賴:`axiom-runtime` 現在會編譯 Axiom UI(含 `cosmic-text`;`desktop` feature 關閉,不含 `rfd`、`arboard`)。
- **破壞性**:移除 `RuntimeSystem::legacy_hud`、模組 `axiom_runtime::legacy_hud`(`LegacyHud`)與 `UiState::numeric_drafts`。遷移:把 egui 的 HUD 改寫成 `Hud`(固定的部分用 AUL 文件,跟著世界移動的部分用 `Hud::paint`),由 `RuntimeSystem::hud` 回傳,並刪掉對 `egui` 的依賴。官方外掛都已改寫,可當範例。
- 行為:編輯器的 Game 分頁拿到鍵盤後,Tab 與 Enter 可以操作 HUD 的按鈕,與發行版玩家程式相同。
- 行為:有編寫燈光的世界,太陽陰影的偏移從固定 0.34 m 改成跟著陰影貼圖一格的大小(`shadow_extent` 13 m 時約 3 cm)。薄牆不再漏光,腳底和桌腳有接觸陰影,角色臉上會出現頭髮的影子(含 `render.toon`)。沒有編寫燈光的世界不變。見 `docs/lighting.zh-TW.md` 的「陰影」。
- 行為:`refresh: on_change` 的反射探針只在拍得到的東西改變時重拍,攝影機移動不再觸發;一直重拍時 `observe` 的 `ibl.warning` 會說明。見 `docs/lighting.zh-TW.md` 的「反射探針」。
- 效能:只有反射探針用得到的 `render.static_mesh` 不再每幀送進畫面與陰影,只在探針拍攝時畫。**破壞性**(只影響自己建立 `MeshFrame` 的程式):多了欄位 `probe_bounds`,填 `None` 就是原本的行為。
- 修正:`shadow_follow_camera` 開啟時,`render.static_mesh` 以世界原點(不是攝影機附近)判斷要不要投影,離原點遠的地方,看不到的牆不投影。現在以陰影貼圖實際涵蓋的範圍判斷,低太陽時遠處沿著光線方向的物體也會投影。
- 修正:`render.static_mesh` 改以實際顯示的視角剔除:`camera.override` 的視角、編輯器的 Scene 視角與攝影機預覽看得到的模型不再消失,編輯器也點得到遊戲攝影機看不到的模型。又寬又扁的攝影機 `viewport`(例如上下分割畫面)兩側的模型也不再消失。
- 修正:長方形面光源從角落照得到的地方,不再因為燈的中心太遠而整盞被剔除。
- 行為:`shadow_follow_camera` 開啟時,`RuntimeSystem::extract` 看到的 `RenderFrame::shadow_center` 已經有值(以前是 `None`,全部系統跑完才算)。系統照樣可以直接指定別的中心;只在它是 `None` 時才指定的外掛要改成一律指定。
- `render.mesh_library` 的上限從 128 個模型提高到 512 個。
- **破壞性**(只影響自己組 IBL 的程式):移除 `ibl::with_lightmap_atlases`、`lightmap::atlas_signature`、`MeshRenderer::lightmap_signature`,改用 `IblPlan::build_with_atlases` 與 `MeshRenderer::lightmap_content`;`IblPlan` 多了欄位 `content`。
- **新增**:玩家設定 `display.render_scale`(3D 畫面的解析度比例,0.5–1,介面維持視窗解析度)與 `display.max_fps`(每秒幀數上限)。**破壞性**(只影響用欄位建立 `PlayerSettings` 或 `match` 列舉 `gpu_timing::Section` 的程式):`PlayerSettings` 多了 `render_scale`、`max_fps`,`Section` 多了 `Upscale`。見 `docs/ui-styling.zh-TW.md`「玩家設定」。
- **新增**:玩家設定 `quality.ssao`(off / low / medium / high,預設 high = 和以前一樣);medium 與 low 只算四分之一的像素。`PlayerSettings` 多了 `ssao`。見 `docs/post-processing.zh-TW.md`。
- 效能:不透明的模型由近到遠畫,照不到的局部燈光先跳過。畫面不變;兩個面剛好同深度時,改由離鏡頭近的模型(以範圍框算)勝出,以前是世界裡排前面的。量測見 `docs/perf-baseline.zh-TW.md`。
- **新增**:`render.light.clip`(`{half, offset?}`):燈光只照得到盒子裡面,不再穿牆。自訂材質的 `axiom_additional_light` 在盒子外的 `attenuation` 是 0。**破壞性**(只影響用欄位建立的程式):`RenderLight` 多了 `clip`,`GpuLocalLight`(WGSL `LocalLight`)多了 `clip_middle`、`clip_half`。見 `docs/lighting.zh-TW.md`。
- **新增**:資源 `render.rooms`(房間與開口):從攝影機所在的房間透過開口看不到的 `render.static_mesh` 不再送進畫面。沒有這個資源的世界不變。**破壞性**(只影響自己建立 `MeshFrame` 的程式):`probe_bounds` 改名 `pass_bounds`;`RenderFrame` 多了 `rooms`,填 `None`。見 `docs/lighting.zh-TW.md`「房間」。
- 行為:模型貼圖有完整的 mipmap 與 8 倍各向異性過濾,遠處與斜看的表面不再閃爍,畫面會比以前柔和。內容相同的貼圖在 GPU 上只有一份,`observe` 多了 `mesh_textures`。見 `docs/materials.zh-TW.md`。
- **破壞性**:`axiom_animation::Texture::rgba` 從 `Vec<u8>` 改成 `Arc<Vec<u8>>`,請用新的 `Texture::new(width, height, rgba)` 建立(相同的圖會共用像素)。
- 行為:主畫面的半透明模型零件與方塊由遠到近畫,不再照世界的順序;反射探針原本就會排,現在兩邊用同一套規則。自己在 `extract` 排序的外掛可以拿掉那一段。
- 同時顯示的模型零件上限從 8,192 提高到 65,536,`hidden` 藏起來的零件不再計入。
- **破壞性**(只影響自己組渲染的程式):`MeshRenderer::new` 多了 `queue`,`MeshRenderer::draw` 少了 `blend`(只畫不透明的部分),移除 `MeshRenderer::has_blended`。
- **新增**:`snapshot` 腳本的 `wait: "settled"`(畫面穩定就拍)。**破壞性**(只影響用欄位建立的程式):`CameraScript` 與 `CameraShot` 多了 `wait`,`ShotResult` 多了 `settled`。見 `docs/user-guide.zh-TW.md`。
- **新增**:`observe` 多了 `draw`:上一幀的繪製次數 `calls`、其中畫進影子貼圖的 `shadow_calls`、三角形數 `triangles`(含影子與後製)。
- 效能:鏡頭外、只為投影子而留著的 `render.static_mesh` 不再畫進主畫面(`MeshFrame::pass_bounds`)。材質有 `vertex_offset` 的不受影響(`shader::Prepared` 多了 `displacing`)。
- **新增**:`play --no-fps` 不顯示左上角的 FPS 讀數(`RunOptions::hide_fps`)。
- 遠端控制:第一個畫面完成後,`observe` 才有 `"ready": true`;在那之前沒有等到回覆的請求得到 `runtime_loading`(以前是 `runtime_timeout`)。
- 修正:兩幀之間按下又放開的鍵與滑鼠左鍵不再漏掉,當成按住一個固定步(幀數低、或用 `display.max_fps` 限制幀數時常見)。
- 修正:父節點三軸縮放不同時,燈的 `SceneLight::right` 與 `direction` 維持直角。
- 行為:系統的 HUD 畫不出來時(例如 GPU 不支援),宿主改畫通用的開始／暫停列,不再有 egui 版的 HUD。
- **新增**:光照貼圖分層。`render.lightmap` 多了 `weight`、`layers`(再加 3 層)與 `ambient`,`render.lightmaps` 多了具名的 `weights`;動作 `render.lightmap_weights` 在執行中切換並淡入淡出(開關燈、日夜)。權重 0 的圖不佔顯存,預算只算同時需要的圖;最多 32 張圖(以前 8 張)。`observe` 多了 `lightmap_weights`,檢查點會存。沒有用到這些欄位的內容不變。見 `docs/lightmaps.zh-TW.md`。
- **破壞性**(只影響在 `extract` 改光照貼圖或自己組渲染的程式):`MeshLightmap` 的 `map`、`path`、`scale_offset`、`intensity` 移到 `layers` 的每一層;`RenderFrame::lightmap_ptrs` 改成 `RenderFrame::lightmaps`;`MeshRenderer::prepare` 多了 `lightmaps`。
- **新增**:`RuntimeState::queue_setting(key, value)`:外掛更改玩家設定(畫質預設、選項選單),鍵與範圍和 `setting` 指令相同,在步末或頂層指令結束時套用,遊戲視窗與編輯器會存檔。見 `docs/user-guide.zh-TW.md`。
- 效能:像素只計算自己那一格空間的局部光,面光源只算正面(`docs/lighting.zh-TW.md` 的「燈光方格」)。畫面不變。
- **破壞性**(只影響直接使用這三項的 Rust 程式):`Gameplay::settings`、`Gameplay::slider_value` 與 `content_hud::snapshot` 不再公開;玩家設定因人而異,系統讀了會讓重播結果不同。
- 修正:編輯器開始試玩、遊戲重新開始時,會用預設值蓋掉玩家存好的設定。headless 執行(`--smoke-frames` 等)不再改寫玩家的設定檔。
- 效能:影子圖裡,同一個模型、同一組材質與貼花的實體一次畫完,相鄰的部件也合併。`observe` 的 `draw.shadow_calls` 因此變少;`triangles` 不變。
- **新增**:世界裡最多 256 個反射探針(以前 32 個),同時用 8 個:先看 `priority`,再看離攝影機多近,走動時自動換。`observe` 的 `ibl` 多了 `probes` 與 `in_use`(超過 8 個時)。動作 `render.bake_probes` 多了選填的 `probe`,只重拍一個。見 `docs/lighting.zh-TW.md`。
- **新增**:動作 `render.material_values`:執行中改 `render.shaders` 材質的 `tint` 與參數,存進 checkpoint;外掛可在 `extract` 用 `RenderFrame::set_material_parameter`、`set_material_tint` 改單一幀。見 `docs/shaders.zh-TW.md`。
- **新增**:自訂材質的 WGSL 函式 `axiom_environment`(探針與天空的反射)、`axiom_lightmap_light`(烘焙光照貼圖)、`axiom_screen_uv` 與 `axiom_scene_behind`(水與玻璃背後的畫面與深度)。這幾個名稱與 `axiom_sky_environment` 不能再當內容自己的函式名。
- **新增**:`RuntimeSystem::before_frame`:外掛每個畫面呼叫一次的可變掛點,不影響模擬與重播。自己寫主迴圈的程式要在 `render_frame` 之前呼叫 `WorldRuntime::before_frame(seconds)`。見 `docs/user-guide.zh-TW.md`。
- **新增**:外掛 HUD 可以顯示 `ui.document.images` 的圖片:`HudValues::image(path, id)` 配合文件的 `Image texture=@path`,以及 `Painter::image`。見 `docs/user-guide.zh-TW.md`。
- **新增**:元件 `animation.attachment` 與動作 `animation.attach`:把任何實體掛在骨頭上(手上的東西、帽子),和骨頭同一步到位,執行中可以換手、放開,檢查點會存。ACL `rig SEL attach`。見 `docs/skeletal-animation.zh-TW.md`。
- **新增**:動作 `animation.ik` 多了 `ramp_seconds`(權重平滑過去),而且可以只給 `weight` 或 `pole`;動作 `animation.grounding` 在執行中開關 `animation.ground_ik`。**破壞性**(只影響用欄位建立的程式):`IkArgs` 多了 `ramp_seconds`。
- **新增**:`animation.spring` 的碰撞體可以是別的實體的骨骼(`entity`),也可以是平面(`normal`)。**破壞性**(只影響直接用 `axiom_animation::rig` 的程式):`SpringCollider` 多了 `entity`、`normal`;`CompiledSpring::apply_with_claims` 與 `debug_shapes` 多了 `others`,後者的碰撞體改以 `Shape` 給出。
- 作用中的場景的局部燈光上限從 128 盞提高到 512 盞,全世界從 256 盞提高到 1024 盞(關著的也算)。每一幀仍然畫 32 盞。
- **破壞性**(只影響自己組渲染的程式):`RenderFrame` 多了 `materials`(填 `Default::default()`)與 `probe_bakes`;`MeshRenderer::prepare` 多了 `reads_lightmap`(填 `&|_| false`),`MeshRenderer::layouts` 多回傳一個 layout,移除 `ShaderGpu::bind_for`。
- **新增**:多樓層導航。`nav.agent` 使用 `nav.walkable_surfaces` 的樓層與樓梯,上下樓、跨樓層跟隨目標;元件 `nav.link`(門、梯子、跳板)與動作 `nav.open`(開關連線或樓梯)。同時有 `nav.agent` 和 `nav.walkable_surfaces` 的世界,代理現在只走列出的樓層,地面層也要列;沒有這個資源的世界行為不變。**破壞性**(直接呼叫的程式):`axiom_core::navigation` 的 `NavGrid::nearest_walkable`、`line_of_sight`、`walkable_cell` 改到 `NavGrid::walker(..)`,`straighten` 的參數改了,`NavSystem::preview_path` 回傳 `Vec3`。見 `docs/navigation.zh-TW.md`。
- **新增**:元件 `character.controller` 與系統 `character.move`(capability `character`):通用步行控制器。撞牆、沿牆滑、樓梯、斜坡、蹲、跳、被門推開、跟著電梯走;第一人稱、第三人稱(搭配 `camera.follow`)或沒有相機。動作 `character.place`、`character.control`、`character.inspect`。見 `docs/character.zh-TW.md`。
- **新增**:`camera.follow` 的 `collision.ignore`、`collision.ignore_tags`(這台相機不理會的實體與 tag)與 `near_fade`(跟隨目標離鏡頭太近的部分不畫)。見 `docs/camera-follow.zh-TW.md`。
- 行為:被系統移動的實體(門、推車)帶 `camera.blocker` 時會擋跟隨相機,用它當下的位置;只有 `physics.collider`、沒有 mesh 的門也可以標。沒有標記的照舊不擋。
- 行為:被 tween 移動的階層裡可以有 `physics.collider` 與 `camera.blocker`(以前是 `tween_conflict`);`nav.blocker` 仍然不行。`navigation::moved_by_system` 對 tween 的 transform 軌也回傳 true。
- **破壞性**(只影響直接呼叫或用欄位建立的程式):移除 `axiom_core::camera::mesh_blocks`;`FollowCollision` 多了 `ignore`、`ignore_tags`,`CameraFollow` 多了 `near_fade`,`RenderFrame` 多了 `near_fades`(填 `vec![]` 就是原本的行為),`AnimationCues` 多了 `held`。
- 行為:模型貼圖在背景壓縮成四分之一的記憶體(BC7,法線 BC5),結果存在 `<資料庫檔名>.textures/`;壓好之前先用原圖。顯示卡沒有這些格式時不變。`observe` 的 `mesh_textures` 多了 `compressed`、`waiting` 等欄位,`snapshot` 的 `wait: "settled"` 會等它。見 `docs/materials.zh-TW.md`。
- 行為:光照貼圖在 GPU 上改用 RGB9E5,記憶體減半;同時需要的圖上限從 8M 提高到 16M 像素(`MAX_LIGHTMAP_TEXELS`),仍是 64 MiB。見 `docs/lightmaps.zh-TW.md`。
- **新增**:玩家設定 `quality.compress_textures`(預設 true)。**破壞性**(只影響用欄位建立 `PlayerSettings` 的程式):多了 `compress_textures`。
- **新增**:crate `axiom-texture`(BC7 / BC5 編碼器,沒有依賴)。直接讀 `mesh.wgsl` 的 `normal_map` 的著色器要自己處理藍色為 0 的壓縮法線。
- **新增**:`interact.target` 的 `aim`:目標要在互動者的畫面正中央,而且中間沒有東西擋住,才能互動。每個世界的互動目標上限從 256 個提高到 1,024 個。**破壞性**(只影響用欄位建立 `InteractTarget` 的程式):多了 `aim`。見 `docs/interaction.zh-TW.md`「準心」。
- **新增**:`render.static_mesh` 的 `cast_shadow` 可以寫 `"only"`:只投影、自己不出現在畫面。**破壞性**(只影響用欄位建立的程式):`StaticMesh::cast_shadow` 從 `bool` 改成 `CastShadow`,`MeshFrame` 多了 `shown`,填 `true` 就是原本的行為。
- **新增**:`snapshot` 與 `play` 的 `--no-chrome`(`RunOptions::hide_chrome`、`UiState::no_chrome`):不畫開發工具列與暫停提示。
- 修正:`snapshot --width --height` 在系統縮放大於 100% 時可能拍出別的大小。現在就是指定的大小,系統給不了時會失敗並說明。
- **新增**:`gpu_timing` 的 `clock`:量測期間 GPU 的時脈範圍、降頻原因,以及是否穩定(NVIDIA)。
- 修正:型別化 schema 把某些巢狀欄位(例如 `camera.follow` 的 `collision`)寫成字串或整數,現在是物件。
- 效能:主畫面裡,只有位置不同的模型(同一個模型、材質、光照貼圖位置與外觀)一次畫完,最遠到其中最近一個的兩倍距離。`observe` 的 `draw.calls` 因此變少,`triangles` 不變。兩個面剛好同深度時,勝出的可能和以前不同。量測見 `docs/perf-baseline.zh-TW.md`。
- **破壞性**(只影響直接用 `lighting::MESH_WGSL` 或 `MESH_SURFACE_WGSL` 建管線的程式):`Draw` 少了 `model` 與 `normal`,`vertex_main` 與 `vs_outline` 改從第二個頂點緩衝讀每個實例的位置(`AxiomPlace`,location 5–11)。材質的 WGSL 掛點不受影響。
- **新增**:`render.light.specular`(0..1,預設 0,只限 point / spot / area):局部燈在光滑表面上的高光,面光源照出燈的形狀。**破壞性**(只影響用欄位建立 `RenderLight` 的程式):多了 `specular`,填 `None` 就是原本的畫面。見 `docs/lighting.zh-TW.md`「局部燈的高光」。
- 行為:天空是全景圖(`sky` 的 `mode: equirectangular`)時,背景直接取原圖,不再是每面 128 像素的立方體貼圖,雲與遠山變清楚,很亮的太陽也會更集中、更亮。反射與環境光不變。原圖留在顯示記憶體裡(4096×2048 是 64 MB,2048×1024 是 16 MB),`observe` 的 `ibl.sky_picture_bytes` 有實際的數字。
- 效能:世界的模型載入快很多。同一張內嵌貼圖只解碼一次(以前每個模型各解一次),檔案只讀一次,`render.mesh_library` 與 `animation.library` 用最多 4 條執行緒載入。不參照外部檔案的 `.glb` 不再因為同資料夾的其他檔案改變而重新載入。299 個 GLB 的量測見 `docs/perf-baseline.zh-TW.md`。
- **新增**:`axiom_animation::import::{read_asset, load_bytes, signature}`。`Asset::key` 的算法改了(同一個檔案的值和以前不同);它只在行程內有意義。**破壞性**(只影響用欄位建立的程式):`Texture` 多了私有欄位,用 `Texture::new` 建立。
- **新增**:命令 `axiom --pack PACK lightmap-bake --job bake.json --out NEW_PACK`,在 CPU 上把燈光、反彈光與環境光烘進光照貼圖(`docs/lightmaps.zh-TW.md` 的「用引擎烘焙」)。crate `axiom-bake` 只有 CLI 用,執行期與玩家程式不含它。
- **新增**:`lightmap-bake` 預設去掉反彈光的雜訊(`denoise`),`--cache DIR` 只重算有改動的層。
- **新增**:`axiom_animation::import::gltf::{buffers, generate_normals, generate_tangents}` 公開,給寫 glTF 的工具用。
- **新增**:`lighting::GpuLocalLight::of` 與 `GpuLocalLight::sample`(點光、聚光、面光在一點的亮度,公式與內建著色器相同,不含影子);`WorldRuntime::render_frame_of_all`(不剔除的 `render_frame`)。
- 行為:編輯器的分頁版面改用 Axiom UI 繪製(不再依賴 `egui_dock`)。存過的版面照樣可用。分頁拖到自己那一格的中間會變成浮動視窗;放不下的分頁在每格右上的「…」選單裡。
- 編輯器對話框與視窗的外框改用 Axiom UI;Preferences 與 Keyboard Shortcuts 用標題拖動,不能再摺疊。
- Scene 與 Game 視圖上的標記(gizmo、線框、提示文字、FPS)改用 Axiom UI 繪製;操作不變。
- 修正:資料庫裡存的世界這一版讀不懂(元件換了格式、少了外掛)時,發行版玩家程式與 `play`/`editor --pack` 不再打不開,直接改用內容包的世界(修訂版的 `reason` 是 `replace`)並在 stderr 說明原因。舊的修訂版、提案、玩家設定與存檔都不動;讀不懂的修訂版不能用 `undo` 回去。沒有 `--pack` 時照舊拒絕。**新增** `Store::open_replacing`。
- `render.set_environment` 的 `duration` 現在也對 `gradient` 與 `procedural` 天空之間、兩個 `procedural` 之間、不同模式的環境光、曝光與泛光有效(以前立刻跳過去)。限制見 `docs/lighting.zh-TW.md`。修正:漸變途中再下一個 `render.set_environment`,沒寫到的欄位不再停在半路的值。**破壞性**(只影響用欄位建立或自己組渲染的程式):`RenderFrame` 多了 `environment_fade`,`PackedLighting` 多了 `sky_from`,WGSL 的 `Globals` 最後多了 `sky_from`。
- **新增** 元件 `render.planar_reflection`:平面鏡、亮面地板與水面的真實倒影(`size`、`tint`、`intensity`、`fresnel`、`ripple`、`resolution`、`max_distance`)。每幀最多畫一面,預設半解析度;用法、成本與限制見 `docs/lighting.zh-TW.md`。**破壞性**(只影響用欄位建立這些結構的程式):`RenderFrame` 多了 `mirrors`,`CompiledEntity` 多了 `planar_reflection`。
- **新增**(內容):檔案音效片段的 `file.quality`:`compact`(預設,跟以前一樣)、`full`(檔案自己的取樣率與立體聲)、`stream`(同上,邊播邊解碼,最長 30 分鐘,背景音樂用)。混音輸出從 22,050 Hz 改成 48,000 Hz。說明見 `docs/audio.zh-TW.md`。
- **破壞性**(Rust):`audio_mix::ClipTable` 的內容是 `ClipData`(原本是 `Arc<[i16]>`);`VoiceParams` 多了 `flat`;`audio_file::decode` 多一個 `full` 參數;`ops::add_audio_file_clip` 多一個 `quality` 參數;`spatial_audio::FileInfo` 多了 `quality`。
- **新增**(內容):元件 `audio.zone`(房間的回音 `reverb`、牆隔音 `walls`)與 `audio.source.occlusion`(隔著牆或關著的門時變小、變悶)。都是選填,沒寫的世界聲音不變。`audio.inspect` 多了 `muffle`、`blocked`,`observe` 的 `audio` 多了 `room`、`zones`。見 `docs/audio.zh-TW.md`。
- **破壞性**(Rust):`audio_mix::VoiceParams` 多了 `cutoff`;`axiom_core::audio::validate_world` 多一個 `zones` 參數;`audio::AudioSource` 多了 `occlusion`,`CompiledEntity` 多了 `audio_zone`。`audio.spatial` 的存檔狀態是第 2 版(第 1 版照樣讀得進來)。

## 未發行(引擎／玩法解耦 M6)

- **建置變更**:單玩法玩家程式從範例 `axiom-player-official --example rts_player` 改為獨立套件 `axiom-player-rts`(`cargo build -p axiom-player-rts`,執行檔 `axiom-player-rts.exe`)。它的依賴閉包只有通用引擎加 stats、combat、rts,不含其他玩法;`axiom-player-official` 不再有 dev-dependencies。
- **工具**:`scripts/dep-closure.cjs` 的 `--forbid` 支援結尾 `*` 的前綴(`axiom-plugin-*`);之前這種寫法不會比對到任何套件。CI 新增依賴邊界檢查與外部外掛 fixture 測試。
- 外掛 API 沒有變更。
- Codex 審查後的修正(行為變更,外掛可能看得到):
  - `RuntimeState::resolve`:已釋放的 slot 一律不解析(即使拿的是 `ids[slot]` 上顯示的 handle);hot reload 後換了 slot 的實體,舊 handle 仍可解析。
  - `axiom-plugin-stats`:每個世界都建立 `health` extension(之後 spawn 的實體才有地方放生命值)。存檔前會檢查數值範圍,以及生命值只出現在內容有 `core.health` 的實體上;讀取端不能讀的存檔一律不寫。stats 存檔前也會檢查欄位列數等於實體數。新增常數 `axiom_core::health::OWNER`(`"axiom.stats"`)。直接呼叫 `axiom_plugin_stats::register` 的宿主,存檔的 owner 也是 `axiom.stats`;它較早寫出、owner 為空字串的 `health` 存檔,在安裝了 stats 的宿主上照樣讀得進來。
  - **新增**:`ExtensionSpec::missing(hook)`(`ExtensionCheck`)。存檔裡沒有某個 `Saved` extension 的項目時(存檔時沒裝它的外掛,或它當時還是 `Transient`),讀檔會對剛建好的狀態呼叫這個 hook:沒有東西會遺失就回傳 `Ok`,否則回傳錯誤。沒有設定 hook 的 extension 遇到這種存檔一律拒絕。`ExtensionLoad` 收到的版本仍一定在 `1..=` 目前版本之間,既有的 loader 不用改。stats 外掛已設定這個 hook。
  - 讀檔:沒有生命值的內容在官方 player 存的檔,中性 player 也能讀(health envelope 必須是 `axiom.stats` 版本 1、每個 authored 實體一個 null);其他 owner、版本或內容一律拒絕。這個分支最早的存檔把 `health` 寫成裸陣列,讀成 `axiom.stats` 版本 1。`HealthColumn::damage` 限制在 `0..=max`。
  - Extension 建構子(`ExtensionSpec::create`)在讀檔與 hot reload 時看到的已是最終 handle,保留的 handle 之後仍可解析。
  - 打包:只讓某個 system 成為事件 consumer(`event_consumers`)的外掛,在 pack 匯入事件到該 consumer 時也會寫進 `game.json`。世界執行 FSM,而且 `fsm.machines` 定義了用到 `health_below` 或 `attack` 的機器時(以編譯後的轉移為準),`axiom.stats` 會寫進 `game.json`,即使沒有實體有生命值。每台定義的機器都算,因為 prefab 或原生系統可能建立它的 agent;不用的機器請從定義中刪除。定義無效時打包會回報錯誤。
  - 打包:pack 匯出或匯入某個 native event 時,宣告該事件契約的外掛也會寫進 `game.json`。
  - **新增**:`axiom_runtime::run_lazy(options, registry, initial)`:資料庫沒有任何 revision 時,才在開啟資料庫的 transaction 裡呼叫 `initial` 建立第一個世界(不能和 `replace_world` 一起用)。
  - CLI 新增 `--seed-pack DIR`(資料庫還沒有任何 revision 時才讀,由資料庫開啟時的 transaction 決定,與 headless 指令相同;既有資料庫不讀這個目錄,空檔案會被初始化);`Play Axiom.cmd`、`Edit Axiom.cmd`、`scripts/play.ps1` 改用它。兩個 `.cmd` 在舊版 `axiom.exe` 不認得這個選項時(用法錯誤,exit 2)改用不帶它的指令。

- Codex 第七輪審查後的修正(行為變更):
  - `snapshot` 沒有 `--pack` 時不再取代資料庫裡的世界(之前會以中性空世界新增一個 revision);和 `play` 一樣讀 `--seed-pack`。
  - `RuntimeState::with_extension` 執行期間,`spawn`/`despawn`/`apply_structure` 一律回傳錯誤(否則借出的 extension 收不到 slot hook)。
  - 同一個 `apply_structure` 批次裡,型別化的實體引用可以指向批次中較晚 spawn 的實體。
  - combat 在 resolve 前丟掉快照後已 despawn 或 ID 被重用的 body,不會對它們結算或發出事件。`combat.resolve` 不再排在 `action.simulate` 之後(傷害本來就在 `resolve_tick` 結算),RTS 專用宿主可以用共用 combat。**新增**:`axiom_combat::session::Combat::retain_current`。
  - 打包:只透過 `runtime.bindings` 等 resources 呼叫的 `{capability, action}` 所屬的外掛也寫進 `game.json`。
  - 外掛不能註冊 `plugins` discovery topic(`try_add` 回傳錯誤,之前會 panic)。
  - FSM:用到 `health_below` 或 `attack` 的機器需要 `health` extension(stats 外掛),只註冊 `core.health` schema 不夠。
  - RTS:已 despawn 的生產單位在模擬中視為死亡,hot reload 不會重新 spawn。
  - `interact.use` 在 interactor 被 despawn 或 slot 重用後,先重新掃描再動作。

- Codex 第八輪審查後的修正(行為變更):
  - `ExtensionSpec::spawned` hook 改在整個 `apply_structure` 批次都放好之後才執行(依序對每個 spawn 的 slot 呼叫一次),hook 裡看得到同批次較晚 spawn 的實體。批次中的實體引用(包含 schema 預設值)不論順序都會解析。
  - 打包只把 `"kind": "call"` 的物件當成 action 呼叫;UI 的呼叫以展開 template 之後的內容計算。
  - FSM 的生命值功能要求 `health` extension 是 `HealthColumn`(stats 外掛),其他以同一個 key 註冊的 extension 不算。
  - **新增**:`axiom_rts::simulation::Simulation::remove(id)`:把實體已被 despawn 的單位或建築移出遊戲(生命值歸零、清路徑、移出選取、清空生產佇列;不算擊殺)。RTS 外掛對被別的系統 despawn 的單位使用它,也不再為它們送出 combat body。

- Codex 第九輪審查後的修正:
  - `HealthColumn::put` 寫到結尾之後的 slot 時以空 slot 補齊(之前會被忽略)。
  - `RuntimeState::with_extension`:回呼把整個狀態換成另一個已含此 extension 的狀態(例如還原快照)時,保留該狀態的版本,借出的版本被丟棄。
  - `Simulation::remove` 把工人攜帶的礦物記為損失;RTS 規劃時使用的 combat scene 不含 entity 已改變的 body。
  - 打包:behavior、narrative、UI 的呼叫只從型別化的內容讀取,這些 resource 的其他資料不會被當成呼叫。

- Codex 第十輪審查後的修正:批次延後的 `spawned` hook 不會對已被前面 hook despawn 的實體執行;`with_extension` 的回呼換掉整個狀態時(不論新狀態有沒有這個 extension),借出的值都不放回;打包時,作為另一個呼叫參數的 `kind: call` 命令也算是被呼叫的 action。

- Codex 第十一輪審查後的修正:`with_extension` 借出期間,extension 的位置留著一個「借出中」標記(屬於狀態本身),歸還時只放回標記所在處;借出期間拍的快照帶著標記,在別處還原後 spawn、despawn 與 checkpoint 都會明確拒絕,不會少掉這個 extension。`Extensions::contains`/`keys` 略過標記,新增 `Extensions::lent()`。批次延後的 `spawned` hook 在某個 hook 換掉整個狀態後全部停止。打包時,呼叫物件裡的 `$resource` 參照會先合併再判斷。

- Codex 第十二輪審查後的修正:借出標記帶著該次借出的 token,只有同一次借出會放回;在另一次借出時還原的快照保持「extension 借出中」,`WorldRuntime::step` 不再執行並回報 `extension_lent` fault(與 spawn、despawn、checkpoint 一樣明確拒絕)。**行為變更**:slot hook 換掉整個狀態時,`apply_structure` 回傳錯誤(該批次不在新狀態裡,handle 無效),despawn hook 也一樣,不再 panic。打包時,`$resource` 參照的 resource 內容也會掃描(每個 resource 只掃一次,不複製)。

- Codex 第十三輪審查後的修正:每個 `RuntimeState` 有行程內唯一的 identity,clone 時換新,因此任何 callback 把整個狀態換成快照都偵測得到。slot hook 這樣做時,`apply_structure` 回傳錯誤,不再把 slot 放進還原後狀態的 free list;`with_extension` 的回呼這樣做而留下借出標記時,狀態立即 fault,同一個 tick 剩下的 system callback 都不執行(新增 `RuntimeState::incomplete`)。**行為變更**:despawn hook 裡的 spawn/despawn 一律拒絕(該批次已驗證過它的 slot);有借出中 extension 的狀態不能熱更新。打包時,被參照物件覆寫的 resource 欄位不掃描,深度上限之外的參照不會讓之後的直接參照漏掃。

- Codex 第十四輪審查後的修正:
  - **破壞性**:`RuntimeState` 不再實作 `Clone`。只有引擎自己會複製狀態(`RuntimeState::duplicate`,crate 內部),所以持有 `&mut RuntimeState` 的 system 或 hook 拿不到快照,也就無法把快照換回去。要做全有或全無的結構變更,改用一個 `apply_structure` 批次。基準測試量複製成本改用 `WorldRuntime::copy_state`,它回傳不能換回去的 `StateCopy`。
  - RTS 外掛同一 tick 產出的多個單位改用一個結構批次 spawn,不再複製整個狀態。
  - tick 開始時記下狀態的 identity。每個 callback(extension 與 system 的 `begin_tick`、`step`、`resolve_tick`、`commit_tick`、`finish_step`,以及 binding 與 call 派送)之後都會檢查;狀態被換掉,就設 `state_replaced` fault 並結束這個 tick。命令處理器換掉狀態時,命令回傳錯誤並設 fault。事件消費者換掉暫存副本時,整批事件失敗。建世界與 adopt 時的 `begin_tick` 換掉狀態,回傳錯誤。
  - `with_extension` 的回呼換上帶有任何借出標記的狀態時,立即 fault。`adopt` 本身拒絕帶借出 extension 的狀態,背景熱更新與 asset 重新載入也包含在內。
  - 打包時,被參照的 resource 先排入佇列,再從各自的根掃描:參照的位置與深度都不影響結果。每組覆寫欄位各掃一次。
- Codex 第十五輪審查後的修正:
  - **破壞性**:`WorldRuntime` 的 `state` 欄位不再公開。讀取改用 `WorldRuntime::state()`;修改用 `WorldRuntime::edit_state(arg, fn)`(函式指標加 `'static` 參數,不能捕捉另一個狀態),或包裝方法 `spawn`、`despawn`、`apply_structure`、`set_position`、`extension_mut`、`with_extension`(後者只交出 extension 的值)。`RuntimeState` 沒有公開建構子,也不是 `Clone`,所以引擎外拿不到第二個 `&mut RuntimeState` 或自有的狀態,無法把一個 runtime 的狀態換成另一個的。`RuntimeState` 文件上的 `compile_fail` 範例(`mem::swap` 欄位、在 `edit_state` 裡捕捉另一個 runtime、`clone`)由 doctest 確認無法編譯。
  - 第十一到十四輪為了偵測「callback 換掉整個狀態」加的機制(狀態 identity、`state_replaced` fault、`incomplete`、`halted`、命令與事件消費者的替換檢查、`adopt`/checkpoint/step 的借出檢查)隨之移除:它們只防範已無法寫出的程式碼。保留:借出期間拒絕結構變更、despawn hook 裡拒絕結構變更、spawn hook 的過期 handle 檢查。
  - RTS 外掛:同一批次的 spawn hook despawn 掉另一個新單位時,RTS 不再保留它的 handle,也不發布它的 `rts.produced`。
  - 打包:走訪呼叫參數改用明確的堆疊,不設深度上限;任何深度的 `$resource` 參照都會被掃到。
- Codex 第十六輪審查後的修正:`with_extension` 的回呼 panic、而呼叫端接住 unwind 時,extension 仍會放回原位(借出改由 drop 時歸還)。原本 extension 會遺失,存檔會少掉生命值、熱更新會把生命值重設成作者設定值。
- Codex 第十七輪審查後的修正:結構批次的 hook panic、呼叫端接住 unwind 時,批次可能只套用一半。這時狀態會標記為 poisoned(新增 `RuntimeState::poisoned`,類似 `Mutex` 的 poison):之後的結構變更、tick、存檔與同一世界的熱更新一律拒絕。`restore_checkpoint` 或切換內容會換掉這個狀態。事件消費者接住這種 panic 並回傳 `Ok` 時,暫存副本會像投遞失敗一樣丟棄。
- Codex 第十八輪審查後的修正:poisoned 改成一致的關卡。tick 的每個階段之後都會檢查(同一 tick 剩下的 step、resolve、commit、投遞與派送都不執行);下一個事件消費者不會拿到 poisoned 的副本;`RuntimeState::validate` 拒絕 poisoned 的狀態,所以建置、熱更新與 `restore_checkpoint` 都不會安裝它,`assert_valid` 與 scenario 也會失敗;命令與 call 一律拒絕;外層批次在巢狀批次 unwind 後回傳錯誤。
- Codex 第十九輪審查後的修正:命令把狀態變成 poisoned 時,只有原本會回報成功的結果改成錯誤;批次本來就回報的部分套用錯誤(含 `applied_count`)保持不變,重試回條仍記錄已套用的前段。**SDK 約定**:callback 在引擎呼叫外接住 panic(`catch_unwind(AssertUnwindSafe(..))` 包住 `spawn` 等)後繼續使用狀態,不在支援範圍。引擎只保證 poisoned 的狀態不會被存檔、安裝、再執行 tick 或接受命令,不保證同一操作中其他 callback 看不到只套用一半的狀態。
- Codex 第二十輪審查後的修正:poisoned 的狀態也拒絕 `queue_call` 與 `screen_pointer`(pointer 處理器會發出遊戲命令),不會再回報「已排入」卻永遠不執行的工作。

## 未發行(引擎／玩法解耦 M5)

- **破壞性**:`RuntimeSystem::draw_ui` 已移除,改為 `RuntimeSystem::legacy_hud(&self) -> Option<&dyn axiom_runtime::legacy_hud::LegacyHud>`,通用模擬 trait 不再出現 egui 型別。遷移:把原本的 `fn draw_ui(&self, ctx, state, ui)` 原封不動搬進 `impl axiom_runtime::legacy_hud::LegacyHud for MySystem { … }`,再在 `impl RuntimeSystem` 裡加上 `fn legacy_hud(&self) -> Option<&dyn axiom_runtime::legacy_hud::LegacyHud> { Some(self) }`。宿主的 `WorldRuntime::draw_ui` 不變。
- **建置變更**:`axiom-player` 現在只有 lib(`main_with` 不變),不再依賴 `axiom-official`。內建的 `axiom-player.exe` 改由套件 `axiom-player-official` 產生:`cargo build -p axiom -p axiom-player-official`。用 `axiom-player` lib 自組玩家程式的遊戲不受影響。
- **新增**:`axiom-player-neutral.exe`(`standard_registry()`,不含玩法外掛),供純資料遊戲使用(`package --player`)。範例 `cargo build -p axiom-player-official --example rts_player` 示範只裝 RTS 所需外掛的單玩法玩家程式。

## 未發行(引擎／玩法解耦 M4)

- **新增**:`RuntimeState::despawn(handle)`、`apply_structure(&[StructuralOp])`(spawn/despawn 原子批次:整批驗證通過才套用,先 despawn 後 spawn)、`live_entities`、`is_retired`、`structure`。只能 despawn runtime spawn 的 entity;authored entity 請停用,有子節點的不會 cascade。被釋放的 slot 會被下一次 spawn 重用並配新的 generation,舊 handle 解析不到新 entity。`resolve` 改為 O(1)。
- **行為變更**:`spawn` 可能重用較低的 slot,不再保證「新 entity 的 slot = 目前 entity 數」。若外掛自己記錄 slot,請改用 handle(`resolve`)、`world::SlotTracker`,或 extension 的 `spawned`/`despawned` hook。官方外掛都以 ID 查詢,不受影響。
- **新增**:`world::SlotTracker`/`SlotChange`,讓 system 追蹤 spawn、despawn 與 slot 重用,沒有變化時 O(1);`ExtensionSpec::spawned`/`despawned` hook;`TagIndex::assign`/`clear`;`ComponentTable::remove_slot`。
- **破壞性**:`ExtensionCheckpoint::Saved` 新增 `version: u32`,`ExtensionLoad` 改為 `fn(&mut RuntimeState, u32, &Value)`(第二個參數是存檔時的版本)。新增 `ExtensionCheckpoint::Transient`(不存檔,還原時沿用從內容建立的狀態)。`ExtensionSpec` 不再是 `Copy`,新增 `owner`,由 `try_add` 填入。遷移:`Saved { save, load }` 改為 `Saved { version: 1, save, load }`,`load` 加上 `_version: u32` 參數。
- **存檔格式**:`Checkpoint.extensions.<key>` 改為 envelope `{owner, version, state}`(`checkpoint::ExtensionEnvelope`);新增 `Checkpoint.system_versions`。`RuntimeSystem` 新增 `state_version`(預設 1)與 `migrate_state`(預設拒絕)。舊存檔沒有 `system_versions` 時視為版本 1。比目前更新的版本、owner 不符、外掛未安裝的狀態,一律拒絕載入。`save_version` 仍是 1。
- **行為變更**:runtime 有 spawn 過 entity 時,`restore_checkpoint` 不再拒絕,改成丟掉這些 entity(存檔本來就不含它們)。含 runtime spawn entity 的 `checkpoint` 仍然明確拒絕。

## 未發行(引擎／玩法解耦 M3)

- **破壞性**:`RuntimeSystem::combat_bodies`、`combat_obstacles`、`combat_commit` 與 `RuntimeState::combat` 已移除,改用通用 hook 與具名 extension。遷移方式:
  - body snapshot:`combat_bodies` 改為在 `begin_tick(&mut self, state)` 呼叫 `axiom_plugin_combat::snapshot(state, bodies)`。
  - 靜態障礙物:`combat_obstacles` 改為在 `world_ready(&mut self, state)` 寫入 `axiom_plugin_combat::combat_mut(state)` 的 `scene.config.obstacles`。
  - 結果:`combat_commit` 改為 `commit_tick(&mut self, state)`,用 `axiom_plugin_combat::combat(state)` 讀取 receipts。
  - `state.combat` 改為 `axiom_plugin_combat::combat(state)`、`combat_mut(state)`。不想依賴外掛 crate 的外掛,可直接用 `state.extension::<axiom_combat::session::Combat>(axiom_combat::session::KEY)`。
- **破壞性**:`axiom_runtime::{fps, rts, action, combat}` 模組已搬出 runtime,改為外掛 crate `axiom-plugin-fps`(`FpsPlugin`,id `axiom.fps`)、`axiom-plugin-rts`(`RtsPlugin`,`axiom.rts`)、`axiom-plugin-action`(`ActionPlugin`,`axiom.action`)、`axiom-plugin-combat`(`CombatPlugin`,`axiom.combat`)。系統型別(`FpsSystem`、`RtsSystem`、`ActionSystem`、`CombatSystem`)改從這些 crate 匯入。`axiom-runtime` 不再依賴 `axiom-fps`/`axiom-rts`/`axiom-action`/`axiom-combat`。`register_transitional_gameplay` 已移除;`axiom_official::official_registry()` 依序登錄 fps、rts、action、combat、rhythm、showcase,內容與輸出和 M2 相同。
- **新增**:`axiom_combat::session`(`Combat`、`KEY`、`EventBus`、`BodySlot`、`MAX_OUTBOX`),是 combat extension 的共享狀態型別,放在純 crate 裡,讓 Action、RTS 等外掛不必依賴另一個外掛 crate。
- **變更**:`axiom_runtime::nameplate::active_view` 改為 `pub`(nameplate 與 RTS HUD 兩個用途)。
- **破壞性**:Health 改由可選外掛擁有(ADR-SEP-04)。`core.health` 這個內容名稱不變,但 `Registry::core()` 不再註冊它,改由新外掛 `axiom-plugin-stats`(`StatsPlugin`,id `axiom.stats`)以 `axiom_core::health::register` 註冊;`axiom_official::official_registry()` 第一個加入它。`RuntimeState::health` 欄位、`RuntimeState::set_health` 與 `CompiledEntity::health` 已移除。遷移:
  - 讀寫目前血量:`state.extension::<axiom_core::health::HealthColumn>(axiom_core::health::KEY)`(`get`、`value`、`set`、`damage`),或用 `axiom_core::health::{alive, defeated, value}`。
  - 讀內容裡的血量:`axiom_core::health::Health::of(&entity.components)`。
  - 只用 `standard_registry()` 又需要 `core.health` 的 host,加上 `StatsPlugin`。FPS、RTS、Action 外掛現在 `requires` `axiom.stats`。
  - FSM 用到 `health_below` 或 `attack`,而沒有任何外掛擁有 `core.health` 時,world 會被拒絕載入(以前是條件永遠不成立)。
- **破壞性**:`ExtensionCreate` 改收 `&RuntimeState`(已編譯的 world,含 prefab 合併後的 components),不再收 `&World`;需要原本 world 的用 `state.compiled.source`。`ExtensionCheckpoint` 新增 `Saved { save, load }`,狀態存在 checkpoint 的 `extensions.<key>`。
- **相容**:checkpoint 仍是 `save_version` 1。新存檔把血量寫在 `extensions.health`,不再寫在各 entity 的 `health`;舊存檔的 entity `health` 照樣讀得回來。scenario 的 `state_hash` 對血量用同樣的序列化,舊 recording 的 hash 不變。
- **新增**:`axiom_runtime::extension`。外掛以 `RuntimeRegistry::extension(key, ExtensionSpec)` 宣告自己的共享模擬狀態,包含建構、checkpoint 政策,以及 `begin_tick`、`ready`、`transfer`、`observe` hook。系統以 `RuntimeState::extension`、`extension_mut`、`with_extension` 依 key 存取。`RuntimeSystem` 新增 `world_ready`、`begin_tick`、`resolve_tick`、`commit_tick`,都有預設實作。執行順序見 `extension` 模組文件。

## 未發行(引擎／玩法解耦 M2)

- **破壞性**:`axiom_runtime::installed_registry()` 已移除,改用新 crate `axiom-official` 的 `official_registry()`(或同義的 `installed_registry()`)。這個組合是 `standard_registry()` 加上官方外掛(M3 起 FPS/RTS/Action/Combat 也是外掛)。只需要通用引擎的外掛與工具改用 `axiom_runtime::standard_registry()`。
- **破壞性**:Rhythm 與 Showcase 已搬出 runtime,改成外掛 crate `axiom-plugin-rhythm`(`RhythmPlugin`,id `axiom.rhythm`)與 `axiom-plugin-showcase`(`ShowcasePlugin`,id `axiom.showcase`)。`axiom_runtime::showcase` 與 `axiom_runtime::rhythm` 模組不再存在。
- **破壞性**:`axiom_runtime::{animation_demo, benchmark, rts_stress}` 搬到新 crate `axiom-devtools`。`process_memory` 改放在 `axiom_runtime::measure::process_memory`。
- **中性 CLI**:沒給 `--pack` 時,新資料庫一律從中性空世界(`content/empty`)開始,不再隱含載入 FPS。要玩 FPS 請明確傳 `--pack content/fps`。`Play Axiom.cmd`、`Edit Axiom.cmd` 和 `scripts/play.ps1` 只在資料庫還不存在時才傳入這個參數。
- **`game.json`**:`package` 只列出內容實際用到的外掛,包括它們遞移依賴的外掛;沒有在 `plugins` topic 描述的外掛則保守地全部列入。另外新增 `plugin_versions` 欄位。玩家程式要求每個外掛 major 版本相同,且版本不低於打包時的版本。舊的 `game.json` 沒有這個欄位,仍然可以開啟:這時只比對外掛 id,內容的 capability 則在載入時檢查,缺少時回報 `missing_capability`。

## 未發行(引擎／玩法解耦 M1,`docs/plans/engine-separation/`)

- **組合根**:`axiom_runtime::base_registry()`(只有核心)、`standard_registry()`(核心 + 所有通用 engine module,不含 FPS/RTS/Action/Combat/Rhythm/Showcase)。`installed_registry()` 是過渡期的 legacy 組合(M2 已移到 `axiom-official`)。新的遊戲應從 `standard_registry()` 開始,只加自己需要的外掛。
- **外掛描述**:`Plugin::version()`(`MAJOR.MINOR.PATCH`,預設 `0.0.0`)、`Plugin::requires()`(`PluginRequirement { plugin, min_version }`,要求 major 相同且版本不低於 `min_version`)。兩者都有預設實作,既有外掛不需修改。
- **原子註冊**:新增 `RuntimeRegistry::try_add(&mut self, plugin)`,失敗時 registry 完全不變。`try_with` 與 `with` 改為建立在它之上。**行為變更**:以前只檢查 system factory 和 action schema 的覆寫,現在外掛只能「新增」,任何修改或刪除已安裝項目的動作都會被拒絕,包括 capability 版本、component/resource/action descriptor(含 validator 與 normalizer)、system descriptor、topic、native event、migration、mover,以及移除或重排 validator 等 hook。如果外掛原本會覆寫既有的 topic 或 descriptor,升級後會在啟動時收到明確錯誤。
- **探索**:`axiom discover plugins` 列出已安裝外掛的 version、requires,以及它新增的 capability/component/resource/action/system/topic/event/hook。
- **診斷**:package lock 匯出的 native event 如果沒有任何已安裝外掛宣告,回報 `missing_capability`。以前回報的是 `invalid_value`(「native event version, publisher or payload mismatch」)。

## plugin-sdk-m5.1

- 新增這份變更紀錄。介面與 `plugin-sdk-m5` 相同。

## plugin-sdk-m5

第一個供外掛依賴的 tag。

- **註冊與打包**:`Plugin` trait 與外掛 id、`RuntimeRegistry::with`、`axiom::main_with`、`axiom_player::main_with`。`package --player` 會把外掛 id 寫進 `game.json`,玩家程式缺少外掛時拒絕啟動。
- **runtime 服務**(`RuntimeState`,`axiom discover plugin_services`):
  - 動畫:`play_animation`、`animation_clips`、`animation_finished`、`cancel_animation_play`、`pending_animation_plays`。
  - 音效:`audio_cues`、`emit_audio`、`emit_audio_at`。
  - 呼叫與狀態:`queue_call`、`set_active_scenes`、`set_entity_enabled`、`set_control_suppressed`/`control_suppressed`(`ControlFlags`)、`entities_tagged`、`tagged_parts`、`random_u64`、`random_f32`。
- **自訂控制器**:`axiom_action::validate_session_world`、`Simulation::with_session`。外掛可以用自己的 session 資源,並共用 Action 的 actor/ability schema。
- **checkpoint**:`RuntimeSystem::checkpoint_supported`、`checkpoint_ready`、`save_state`、`load_state`。宿主會保存場景/實體啟用狀態、控制抑制、待套用的動畫播放、binding 游標、跨包事件與 gameplay trace。以下情況存檔會明確失敗:有待處理的外掛呼叫或 gameplay 呼叫、有執行期產生的實體。
- **材質 ABI**(`render.shaders`):
  - 光照函式庫:`axiom_main_light`、`axiom_sun`、`axiom_additional_light`、`axiom_local_lights_banded`、`axiom_local_lights_toon`、`axiom_ambient_light`、`axiom_finish`。
  - toon 函式:`axiom_toon_ramp`、`axiom_toon_terminator`、`axiom_rim`、`axiom_face_normal`、`axiom_toon_style`。
  - 16 個參數槽與 HDR 顏色參數;逐 primitive 材質槽 `render.material_slots`。
- **內容功能**:條件式量條、量條 `flash`、畫面淡入淡出、choreography 舞台控制、可暫停的 emitter、高度感知的 Action 障礙物與樓層、aim-only IK、地面 IK、環繞鏡頭。容量上限:事件 256、規則 512、widget 96、舞台 128。
