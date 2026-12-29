# 會走路的人(`character.controller`)

給任何類型的遊戲用的步行控制器:撞牆會停、沿牆滑、上下樓梯與斜坡、走過小縫、跌落、跳、蹲,被門推開、跟著電梯走。它只管「怎麼走」,不管血量、武器、對話;那些屬於玩法外掛。

實體的位置就是**腳底**,正面是本地 **+Z**(和引擎的模型一致)。世界要排 `character.move`(capability `character`),要有 `input.bindings` 定義的軸與按鈕。

```json
{"id":"me","components":{
  "core.transform":{"position":[0,0,0]},
  "character.controller":{
    "camera":"eyes",
    "input":{"forward":"walk","right":"side","run":"run","crouch":"duck","mouse":true}}}}
```

ACL:`add me character.controller {"camera":"eyes"}`,之後 `set me character.controller/speed 1.8`。編輯器的 Add Component 與 Inspector 表單走同一條路。

## 三種視角

由 `camera` 決定,不用另外設:

| `camera` | 結果 |
|---|---|
| 一台**沒有** `camera.follow` 的相機 | 第一人稱:控制器把它放在眼睛(`eye_height`),並決定它看哪裡。相機要是根實體,沒有別的系統移動它 |
| 一台有 `camera.follow` 的相機 | 第三人稱:往前 = 畫面的前方;身體轉向走的方向(`turn`)。視角由 `camera.follow` 管,這裡的 `yaw`、`pitch`、`mouse` 不能用 |
| 不寫 | 沒有相機:往前 = 自己的正面,用 `yaw` 軸轉身。適合由程式或劇本操作的角色 |

第一人稱用滑鼠看時,把 `input.bindings` 的 `capture_pointer` 打開,並設 `input.mouse: true`。

## 欄位

| 欄位 | 預設 | 說明 |
|---|---|---|
| `height` / `radius` | 1.7 / 0.25 | 公尺 |
| `step_height` | 0.3 | 這麼高以內的邊直接走上去、走下來 |
| `max_slope` | 50 | 度。更陡的走不上去,站上去會滑下來。上限是 `acos(r / (r + step_height))`,`r = radius + 0.015`:再大的話身體會比腳先碰到斜面 |
| `speed` / `run_speed` / `crouch_speed` | 2.3 / 4.8 / 1.2 | 公尺/秒,水平方向(上坡一樣快) |
| `crouch_height` | 1.1 | 頭上沒有空間時放開按鍵也會繼續蹲著 |
| `response` | 0.06 | 半衰期(秒):速度跟上輸入有多快。在空中是四倍 |
| `turn` | 0.08 | 半衰期(秒):第三人稱的身體轉向 |
| `gravity` / `jump_speed` | 9.81 / 0 | `jump_speed` 0 = 不能跳 |
| `eye_height` | 1.55 | 第一人稱 |
| `pushes` | false | 見「會動的東西」 |
| `restart_below` | 無 | 掉到這個高度以下就回到編寫的位置 |
| `input` | 都是空的 | `forward`、`right`、`yaw`、`pitch` 是軸,`run`、`crouch`、`jump` 是按鈕;`mouse`、`look_speed`(度/秒,120)、`mouse_speed`(每單位幾度,0.12) |
| `enabled` | true | false = 完全不管這個實體 |

## 什麼是牆,什麼是地

所有實體的 `physics.collider`(方塊、膠囊、球、模型),除了感應器、自己階層裡的、所在場景沒啟用的。**不包含** `nav.blocker` 與 `render.mesh`:要擋人的東西要有碰撞體。執行期生成的碰撞體不算。

- 沒有系統移動的碰撞體:用編寫時的位置,建立執行期時分好格子。
- 會動的碰撞體(tween、`core.motion`、`path.follow`、剛體…):每一步看它現在在哪裡。

身體是一根膠囊,從腳底上方 `step_height` 開始,所以門檻、樓梯、地板都碰不到它;高度由往下的射線決定。這樣樓梯不需要特別處理,人走在很大的地板上也不會慢慢偏掉(大方塊與膠囊的接觸計算在幾十公尺以上會不準;這裡先把方塊裁成人附近的一塊)。

## 會動的東西

- **門、推車、會動的牆**:撞上時把人推開。人被夾在門和牆中間時留在原地,`squeezed` 變成 true;門會穿過他。要讓門停下來,由遊戲看這個值決定。
- **電梯、平台**:人站在上面會跟著移動(轉動的平台會帶著人繞,但不改他看的方向)。一步內跳超過 0.5 公尺的當成瞬間移動,不帶人。
- **剛體**:預設像牆一樣擋住人。`pushes: true` 時不擋,改由這個實體自己的 `physics.collider` 把它推開(必須有碰撞體,世界要有 `physics.step`)。人仍然可以站在剛體上。
- 人和人不會互相擋,除非對方有 `physics.collider`。

上下階梯時,腳馬上在正確的高度,**畫面**用約 0.04 秒的半衰期跟上,所以視角不會一格一格跳。

## 動作與觀察

| 動作 | 參數 | 結果 |
|---|---|---|
| `character.place` | `id`、`position`、`yaw`?、`pitch`?(度) | 靜止地站到那裡 |
| `character.control` | `id`、`enabled` | 是否聽輸入(過場、選單);重力、門、電梯照常 |
| `character.inspect` | `id` | `feet`、`speed`、`fall`(往下的公尺/秒)、`yaw`、`pitch`、`grounded`、`crouched`、`on`(載著他的實體)、`walls`(這一步碰到幾面牆)、`squeezed`、`controlled`、`view` |

別的系統或指令直接改了實體的 transform,控制器下一步就從那裡繼續。`observe` 的 `character` 是同一份資料,加上 `solids`、`moving_solids`、`halted`。

動畫控制器可以直接讀實體移動的速度(`ParamSource`),不需要接線。

## 存檔、熱重載、限制

- 存檔支援(位置、速度、視角、蹲、控制權)。熱重載時,編寫位置沒變的人留在原地繼續走。
- 每個世界最多 16 個、會動的碰撞體最多 1024 個。執行期生成的實體不能帶 `character.controller`:系統會停下並在 `halted` 說明。
- 一個實體只能有一個移動者。`fps.*`、`action.*` 有自己的控制器,不要疊在一起。
- 從移動的平台上跳起來,不會帶著平台的速度。
- 沒有網格碰撞體:樓梯、斜坡、牆用方塊擺。沒有爬梯、游泳、攀爬。人永遠是直立的。
