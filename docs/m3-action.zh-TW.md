# M3 Action / Ember Court

雙擊 `Play Action.cmd`，或用獨立資料庫開啟內容包。首次啟動後，續玩同一資料庫可省略 `--pack`，保留已提交的內容編輯。

```powershell
. .\scripts\env.ps1
cargo build -p axiom
.\target\debug\axiom.exe --db data/action.sqlite --pack content/action play --start
.\target\debug\axiom.exe --db data/action-edit.sqlite --pack content/action editor
```

WASD 移動，滑鼠或 Q／E 環繞第三人稱相機，F 鎖定最近的可見敵人，再按一次解除。左鍵攻擊，於前一段後搖按下一次接第二、第三段。Space 翻滾，有方向輸入時朝輸入方向翻滾。Esc 暫停後可用按鈕操作、重開或進入控制台。敵人揮擊前的橘色弧線為預警，主角的青色弧線標示攻擊距離與有效判定。擊倒三位守衛完成關卡。

## 資料與執行

`axiom-action` 定義 `action.actor`、`action.session`、`action.abilities` 及純模擬。runtime 的 `action.simulate` 註冊輸入、相機、動畫、呈現及 `RuntimeCommand::Call`。AI、HUD 和 scenario 共用 attack／dodge／lock 命令。

每秒 120 個固定 tick。Ability IR 的窗口採半開區間 `[start,end)`，提供 clip、duration、cost、cooldown、active、invulnerable、chain、chain_window、dodge_window、damage、range、arc_degrees、travel_speed 和有 tick 的音效事件。輸入緩衝預設 16 ticks，體力成功起招時扣除。資源不足或冷卻未到的命令會失敗並保留當前技能。

同一技能啟動期間對每個目標最多嘗試一次。無敵窗會消耗該次判定，角色離開無敵後不會被同一刀的殘留有效窗再次命中。傷害判定先採樣同一 tick 的全部攻擊，再寫入傷害，可同時互相命中。有效判定是平面距離與扇形，會檢查矩形遮擋。角色碰撞使用圓形足跡，翻滾移動有子步進，避免穿過薄阻擋。

`action.session.obstacles` 的每個阻擋矩形可選填 `min_y`、`max_y`（世界座標，公尺）及 `scene`（場景 ID）。未填的高度端點視為無界。兩端皆填時必須是有限值，且 `min_y < max_y`。填入場景 ID 時，該場景啟用才套用阻擋。既有的 `{min:[x,z],max:[x,z]}` 格式仍可直接使用，`action.session.bounds` 沿用平面格式。

```json
{"min":[-1,2],"max":[1,2.2],"min_y":3,"max_y":5.5,"scene":"upper_deck"}
```

`nav.walkable_surfaces.floors` 定義樓板，`ramps` 定義斜坡或樓梯。主角依前一次腳底高度取樣，沿坡在重疊樓板間切換，並以腳底至上方 1.75 公尺檢查阻擋。取樣找不到適用表面時沿用目前高度。放置主角時，引擎會嘗試將腳印移至鄰近可通行的位置。相機跟隨高度並在阻擋前收近。啟用這些空間資料時，`observe` 的 `/action/hero_y` 會回報主角的腳底高度。

移動與攻擊視線都在 XZ 平面上判定，並使用與該角色腳底至上方 1.75 公尺重疊的障礙物。敵人的腳底固定在 Y = 0，攻擊視線依發動攻擊的角色選擇障礙物。

場景切換一律生效(網格可見性、地表、碰撞、相機同步),**不會因主角位置被拒絕**。切換在下一個固定步反映到 Action:只有改變了限定場景的障礙物或地表時才重新放置主角;純裝飾性的切換、已倒下或被停用的主角都不會被移動。主角原地受阻時,引擎最多檢查 64 個障礙物出口候選點,另做最多四輪連續推出,移到最近的安全點;仍找不到時主角留在原地,`observe` 顯示 `/action/placement_blocked: true` 與 `/action/placement_scene_ids`(當時啟用的場景 ID),直到之後某次放置成功為止。指令、敘事選項、規則與熱重載都照常完成。熱重載依場景 ID 保留明確的場景啟用清單並立即套用到網格可見性;若編輯讓清單違反 `exclusive_group`(同組兩個場景同時啟用),改用作者設定的啟用狀態。

共用戰鬥 `combat.resolve` 目前只採用無高度與場景限制的平面障礙物。

GLB 角色包含實際的 idle／run／slash1／slash2／slash3／dodge／enemy／death clips。動畫 cue 使用相同 tick，固定步進結束時消費並求值。動畫播放速率配合技能 duration。一般資料編輯保留進度，技能、角色定義或 session 變動會重新開始戰鬥。所有音效按穩定 ID 引用 `audio.library`，在固定 tick 產生事件，原生 host 以有界背景佇列播放預先生成的 PCM。

## AI 修改與驗收

```powershell
.\target\debug\axiom.exe discover action
.\target\debug\axiom.exe --connect 127.0.0.1:4242 observe-delta --field /action/hero --field /action/stats --field /audio
.\target\debug\axiom.exe --db data/action-qa.sqlite --pack content/action scenario examples/action-functional.scenario.json
```

使用穩定 resource ID 投影和編輯，例如 `target={"kind":"resource","id":"action.abilities"}`，欄位 `/abilities/slash2/dodge_window` 或 `/abilities/roll/invulnerable`。配合 expected_rev、preview 和 execute receipt 可檢查差異與冪等重試。無效窗口在提交前拒絕，缺失 clip 在資產準備階段回報診斷，保留上一個可執行的 revision。

在編輯器下方 Assets 點選 `action.abilities`，Inspector 的 JSON pointer 輸入 `/abilities/slash2/dodge_window` 後按 Load fields，即可只編輯該窗口。Preview 檢查差異，Apply 提交，再按 F5 驗證。也可以用 `editor --select action.abilities` 直接檢查技能資源。資源草稿與物件草稿使用相同的修訂衝突處理。

內建任務驗證三段連擊、翻滾、守衛死亡及動畫有效性。測試涵蓋取消窗、緩衝到期、體力不足、無敵邊界、同刀只判定一次、障礙遮擋、資產替換及不同固定步進批次的結果。

## 目前範圍

角色採原創低多邊形裝甲模型。敵人移動與戰鬥判定沿用 XZ 平面。跳躍與骨骼形狀的武器掃掠仍屬後續能力。Action、音效和動畫私有狀態的 checkpoint 會明確拒絕。目前 Windows 音效為合成短音，播放成功與失敗會列入 observe，其他平台回報 unavailable。

模型可用 `scripts/blender-action.py` 重建。它沿用專案原創的基本人體生成器，匯出兩個造型不同但 clip 契約相同的 GLB，供敵我識別與資產替換驗證。
