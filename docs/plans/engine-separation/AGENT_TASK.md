# Agent 執行指令

請依 `docs/plans/engine-separation/SPECIFICATION.md`、`CONFORMANCE.csv` 及 `README.md`，對目前 Axiom Game Engine 進行引擎／玩法解耦重構。目標是移出非通用玩法、專用 demo 及開發工具責任，而非刪除功能。現有 Native Plugin SDK、World IR、ACL、Schema、SQLite revision、Headless/Editor parity、Scenario、hot reload、checkpoint 必須維持或以版本化相容方案演進。

首先執行 M0：記錄目前 HEAD SHA、Cargo dependency graph、核心耦合與所有受影響的 schema/API/content/save，依 AGENTS.md 使用隔離資料跑既有測試及 smoke，建立可重現 baseline，然後提出最小增量遷移計畫。若 repository 與規格書基線不同，依證據調整，不重做已完成的工作。

依 M1–M7 推進。優先建立中性 registry 及顯式 composition root、搬出 Showcase/Rhythm、再解決 Health/Combat 的 core state/hook 耦合及 FPS/RTS/Action native integration；建立外部 plugin fixture、保存舊玩法和 AI workflow，補必要的 Entity/Checkpoint 能力。使用既有 SDK 而非新造動態 ABI。不為了保住舊函式讓 generic runtime 重新依賴官方玩法；必要相容層應在外部 host。

不要一次大重寫、不要只改 crate 名或 feature flag、不要降低原有行為以求測試通過。每個里程碑更新 CONFORMANCE.csv、測試證據、依賴閉包、相容性與已知問題。遇到架構規格需要修訂時，用 ADR 說明原因、替代方案、測試及影響；非 P0 的能力可分期，但不可宣稱已完成。更新 AGENTS.md 消除舊規範衝突，保留資料安全與平台要求。Axiom UI 另案並行，保留 legacy egui adapter 直到 UI parity 通過，不在本案重做 UI。
