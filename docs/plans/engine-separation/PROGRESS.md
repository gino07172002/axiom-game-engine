# 引擎／玩法解耦:里程碑紀錄

每個里程碑寫一段:做了什麼、怎麼驗證(指令與結果)、架構決策、還沒完成的項目。逐項狀態以 `CONFORMANCE.csv` 為準。重跑方式寫在各列的 `command` 欄。

## M0 基線(`d372853`)

見 `M0-BASELINE.md`。fmt 與 clippy 都乾淨;測試 1342 / 0 / 7;golden 21/21(三次執行的 hash 相同);M0+M1 與 combat smoke 都 PASS;沒有任何既有失敗。

## M1 SDK 與組合根

**做了什麼**

- `axiom_runtime::base_registry()`(核心)、`standard_registry()`(核心加上通用 engine modules,不含 genre)。`installed_registry()` 保留為過渡期的 legacy 組合,不改它的註冊順序。
- `Plugin::version()`、`Plugin::requires()`、`PluginRequirement`,都有預設實作,舊外掛不必修改。新增 `RuntimeRegistry::try_add`:預先驗證後原子提交,失敗時 registry 不變。外掛只能新增項目,修改或刪除任何已安裝項目都會被拒絕,涵蓋 capability 版本、component/resource/action descriptor(含 validator/normalizer 位址)、system descriptor、factory、topic、native event、event consumer、resource merger、migration、mover,以及 validator 等 hook 不得被移除或重排。
- `discover plugins` 列出 installed `{version, requires, provides}`。
- package lock 匯出的 native event 若沒有任何已安裝外掛宣告,診斷改為 `missing_capability`(原本是 `invalid_value`)。
- 外部 fixture `fixtures/external-plugin`:有自己的 `[workspace]`,只依賴公開 crate。
- `AGENTS.md` 新增「Engine and gameplay boundary」段落,並把原本「genre 放在 runtime」的指示改成過渡說明。
- 工具:`scripts/dep-closure.cjs`(production closure 與禁用清單)、`scripts/engine-sep-golden.ps1` 加 `-diff.cjs`(golden 對照)、`scripts/conformance-set.cjs`(只改指定那一列)。

**驗證**

| 指令 | 結果 |
|---|---|
| `cargo fmt --all` | 乾淨 |
| `cargo clippy --workspace --all-targets -- -D warnings` | 乾淨(2 分 43 秒) |
| `cargo test --workspace --no-fail-fast` | 92 個 binary,**1345 / 0 / 7**(比基線多 3 個 composition 測試) |
| `cargo test --manifest-path fixtures/external-plugin/Cargo.toml` | 7/7。第一次建置 26 分鐘,沒有共用主 workspace 的 artifacts |
| `scripts/engine-sep-golden.ps1` 加 `-diff.cjs` | 21 個 case,0 差異(hash 與 M0 相同) |
| `tests/composition.rs` | 25 個中性 pack 在 standard 與 legacy 上跑 240 步,hash 相同;8 個玩法 pack 都以 `missing_capability` 拒絕 |

**決策**

- 內建 engine modules 不登記成 `Plugin`(沒有 plugin id)。它們是 engine 本體,如果登記成外掛,`game.json` 就會列出一堆 player 不需要也無從挑選的 id。官方玩法在搬出 runtime 時才變成有 id 的外掛(M2 起)。
- Plugin 的 schema 遷移沿用既有的 `TypeDescriptor.normalize`。這個機制只處理陣列形式的舊格式,已記入 SDK 限制,這次不擴大範圍。

**未完成**

- SDK-04:外部外掛的跨 package 事件,以及服務缺失時的宣告與行為,預計 M3 與通用 tick 階段一起做。
- DEP-01/02 的 Cargo 部分:要到 M3(genre)與 M5(editor/app)才會解除。
