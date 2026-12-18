# AGENTS.md

Buy and Hold：唯讀的 Windows 桌面程式（Rust、Tauri 2、React）。讀取本機 Steam 的收藏與遊玩資料，再用 Steam 商店與 Web API 補上評價、發售日、標籤等欄位，讓使用者在一張表格裡多欄排序、篩選收藏。程式只讀不寫，不會改動使用者的 Steam 收藏。

## Commands

- 安裝相依：`npm ci`
- 執行：`npm run tauri dev`
- 安裝檔：`npm run tauri build`（在 `target\release\bundle\nsis\`）
- 完整本機檢查（合併前必跑）：`npm run check`（個資檢查，前端 lint、型別、建置、測試，再 `cargo fmt`、`clippy`、`test`）
- 只跑個資檢查：`npm run check:privacy`。掃描所有 git 追蹤的檔案與它們的路徑，找本機路徑、email、SteamID64 與像 API key 的字串，列出 `檔案:行` 與規則名稱（路徑本身有命中的檔案只列序號）；新檔案要先 `git add` 才掃得到
- 突變測試：改到 `src/` 的規則時，開 PR 前跑 `npm run check:mutants`（不在 `npm run check` 裡）。它把和 `origin/main` 不同的程式逐處改壞，結束碼不是 0 時看列出的位置：MISSED 是測試抓不到，TIMEOUT 多半是改壞後停不下來，確認是無窮迴圈就算抓到。先 `git fetch`，新檔案要先 `git add`；工具用 `cargo install --locked cargo-mutants` 安裝
- 整個模組的突變測試：`cargo mutants -j 4 -f src/model.rs`。抓不到的就補測試；改了行為也一樣的（等價突變）才在 `.cargo/mutants.toml` 排除，並寫明原因
- 只跑 Rust 測試：`cargo test --lib`（不需要前端；執行檔會嵌入 `web/dist`，要先 `npm run build`）

cargo 通常在 `%USERPROFILE%\.cargo\bin\cargo.exe`，PATH 可能沒有：用完整路徑，跑 npm 指令前先把該資料夾加進 PATH。

## 絕對不做

- 寫入 Steam 目錄（含暫存檔、鎖檔）；Steam 檔案只以唯讀方式讀取。
- 把 API key 寫進任何檔案、日誌或錯誤訊息；key 只存 Windows 認證管理員。
- 整批強制重抓；快取沒過期就不重查。

## Rules

- commit 訊息與新檔案用英文；commit 用 Conventional Commits。既有的介面字串、註解與這份文件目前是繁體中文，之後再翻譯。
- 程式自己的資料放在 `%LOCALAPPDATA%\buy-and-hold\data\`（`cache.sqlite`、`thumbs\`、`settings.json`、`notes.sqlite`、`history.sqlite`）。`notes.sqlite` 是使用者的個人註記，`history.sqlite` 是累積的遊玩與價格紀錄，兩者都抓不回來，不是快取，不能當成可刪的資料。WebView2 的檔案在旁邊的 `webview\`。這些位置只由 `src/env.rs` 的 `AppEnv` 決定；手動測試時把環境變數 `LOCALAPPDATA` 設成暫存資料夾（絕對路徑），就不會用到真正的資料，也不會找到真正的舊資料（API key 仍在認證管理員）。
- 版本號只寫在 `Cargo.toml`；`package.json` 與 `tauri.conf.json` 不寫。
- 節流：每個主機每秒最多 1 次請求，store.steampowered.com 每 1.5 秒 1 次；收到 HTTP 429（或商店回 403、appdetails 回 `null`）該主機暫停 60 秒。
- Steam 資料的語言跟著介面語言：worker 的工作帶著語言，回應存在請求時的語言底下；沒有時用其他語言的（`Lang::fallbacks`：目前語言、英文、繁中、其餘）。繁中的快取鍵與縮圖檔名沒有後綴，不能改，舊資料才讀得到。商店地區與語言無關。
- 價格依商店地區（`src/region.rs`，設定的 `region`，新安裝取 Windows 的地區）：worker 的價格工作帶著地區，回應存在請求時的地區底下；台灣的快取鍵 `price` 沒有後綴。價格紀錄、備份與價格上限都記地區，只和同地區比較，不換算；地區以前的資料都算台灣。價格文字（符號、位置、小數、千分位）只由地區決定，不隨介面語言。
- 排序時無資料的值一律排在最後（不論遞增或遞減）。
- 規則（排序、篩選、欄位文字、選單能不能選）都在 Rust 的 `src/app/`；前端只顯示與收集輸入。`src/app/snapshot.rs`、`src/app/action.rs` 與 `web/src/types.ts` 是同一份約定，要一起改。
- API key 不傳回前端，只傳「有沒有設定」。新增 command 要同時改 `build.rs`、`src/shell/mod.rs` 與 `capabilities/main.json`。
- 改名前的資料還沒決定要不要搬移時，`App` 還不存在（建立它會產生 `data\`）：command 用 `shell.lock()?` 取得 `App`，這時會回傳錯誤。程式的舊名稱只出現在 `src/migrate.rs`、`src/backup.rs` 與測試。搬移先在 `data.migrating\` 完成並檢查，最後才改名成 `data\`。
- 解析與排序是純函式，用自編的樣本資料做單元測試；樣本不得含真實的 SteamID、accountid 或收藏名稱。

## 合併與相依更新

這是公開 repo：推送出去的內容收不回來，commit、issue 與 PR 都不得含個資。PR 要通過 CI 的 `check`（在 Windows 上跑 `npm run check`）才能合併，一律 squash 合併。Dependabot 的 minor 與 patch 更新通過 CI 後自動合併，major 更新由人處理。

## Repository layout

```
package.json               前端相依與檢查指令（npm run check）
vite.config.ts             前端建置與測試設定
biome.json                 前端格式與 lint 設定
tauri.conf.json            Tauri 設定：視窗安全政策（CSP）、安裝檔
capabilities/main.json     前端拿到的權限
.cargo/mutants.toml        突變測試的設定與排除的等價突變
.github/workflows/ci.yml   CI：在 Windows 上跑 npm run check
.github/workflows/dependabot-auto-merge.yml  Dependabot 的 minor 與 patch 更新自動合併
.github/dependabot.yml     相依更新的排程（cargo、npm、GitHub Actions）
.github/ISSUE_TEMPLATE/    issue 表單；pull_request_template.md 是 PR 範本
scripts/check-privacy.mjs  個資檢查；check-privacy.test.mjs 是它的測試
README.md                  專案說明
CONTRIBUTING.md            貢獻方式
SECURITY.md                回報安全漏洞的方式
LICENSE                    MIT 授權
build.rs                   Tauri 建置、exe 圖示與版本、command 清單
web/index.html             前端頁面
web/src/types.ts           和 Rust 約定的型別
web/src/api.ts             呼叫 command
web/src/list.ts            表格與卡片共用：可見範圍、選取、鍵盤操作
web/src/useBackend.ts      收 changed 事件後重新取得狀態
web/src/useDraft.ts        輸入中的文字，停下來才送出
web/src/useNoteDraft.ts    註記的輸入，每個欄位各自記錄有沒有存成
web/src/useFileJob.ts      備份視窗處理中的狀態與結果，關掉視窗也留著
web/src/useTagPick.ts      一個標籤在篩選裡的狀態（包含、排除、不選）
web/src/i18n.ts            前端的文字：t()，讀 locales/，規則同 src/i18n.rs
web/src/SettingsDialog.tsx 設定視窗（語言與商店地區選單）
web/src/App.tsx            主畫面（有舊資料時先顯示 MigrateDialog）；其餘元件各一個檔案
web/src/test/              前端測試用的假後端與設定
src/main.rs                執行檔進入點
src/shell/mod.rs           Tauri 外殼：只開一份、視窗、通知前端的執行緒、關閉時存檔
src/shell/commands.rs      前端可呼叫的 command
src/shell/thumb.rs         縮圖協定
locales/                   介面文字，每種語言一個 JSON（en、zh-TW、ja、de、ko），編譯時嵌入，前端共用
src/lib.rs                 模組宣告（程式庫不依賴 Tauri；除了外殼的啟動測試，單元測試都在這裡）
src/env.rs                 AppEnv：程式的名稱、資料位置、Steam 目錄、key 存放處與權限（Access）
src/i18n.rs                介面語言（Lang、系統語言、目前語言）與取文字的 t!
src/region.rs              商店地區（Region、Windows 的地區）與各幣別的價格寫法
src/model.rs               GameRow、排序、篩選
src/filter.rs              自訂篩選的額外條件（已安裝、功能、語言、數值門檻）
src/score.rs               「下一款玩什麼」分數（自訂權重的加權平均）
src/notes.rs               個人註記（狀態、自評、備註）的 notes.sqlite 存取與 JSON 匯出匯入
src/backup.rs              備份檔的格式與檢查（全部帳號的註記、歷史紀錄與設定；不含 API key）；也讀得懂改名前的格式
src/migrate.rs             第一次啟動時，把改名前的資料與 API key 複製過來；舊資料只讀、不變動
src/history.rs             每天的遊玩時數、讀取日期與價格紀錄（history.sqlite）、各期間的統計與最低價的計算
src/userdb.rs              使用者資料庫的開檔檢查與壞檔備份（註記、紀錄共用）
src/cache.rs               SQLite 快取（有文字的來源每種語言各存一份）
src/secrets.rs             API key 存取（Windows 認證管理員）
src/settings.rs            設定持久化、具名檢視（View、切換與管理）
src/state.rs               資料來源狀態 Source<T>（未讀、讀取中、讀到、失敗但有舊資料、不可用）
src/thumbs.rs              縮圖來源：各語言的圖與共用的圖、檔名、優先順序
src/tag_names.rs           Steam 標籤 ID 對名稱（每種語言一份，依備援順序）
src/worker/mod.rs          背景抓取執行緒：工作與事件、主迴圈
src/worker/queue.rs        待處理的 appid 佇列與進度
src/worker/row.rs          從快取組出表格的一列
src/worker/source.rs       各來源的網址、快取判斷與回應驗證
src/worker/batch.rs        逐款處理：商店資料、評價與價格（GetItems 批次）
src/worker/friends.rs      好友的遊戲庫
src/worker/achievements.rs 用 Web API 補成就（玩過、本機沒有統計檔的遊戲）
src/worker/lists.rs        擁有的遊戲、標籤名稱、願望清單
src/worker/thumbs.rs       縮圖下載
src/worker/report.rs       錯誤回報的節流、去 key，以及網路恢復後重試
src/worker/test_rig.rs     背景抓取測試共用的 worker（假網路、記憶體快取）
src/steam/mod.rs           模組宣告
src/steam/paths.rs         Steam 路徑、帳號、SteamError、唯讀讀檔重試
src/steam/collections.rs   收藏（cloud-storage-namespace-1.json）
src/steam/localconfig.rs   遊玩時數與最後遊玩時間（localconfig.vdf）
src/steam/loader.rs        背景讀取 Steam 檔案的執行緒
src/steam/appinfo.rs       動態收藏條件用的 app 資料（appcache\appinfo.vdf，或 appcache\appinfo\ 的 256 個分片，二進位）
src/steam/installed.rs     已安裝的遊戲（libraryfolders.vdf、appmanifest_*.acf）
src/steam/achievements.rs  成就完成度與單一遊戲的成就清單（appcache\stats 的 UserGameStats*.bin，二進位）
src/fetch/mod.rs           FetchError 匯出
src/fetch/http.rs          網址、節流 HTTP 客戶端、去 key
src/fetch/parse.rs         外部 API 回應解析
src/app/mod.rs             App 狀態、背景事件、變更追蹤、設定存檔
src/app/action.rs          前端送來的使用者動作
src/app/snapshot.rs        給前端的畫面狀態與表格列
src/app/data.rs            從 Steam 檔案與快取組出清單
src/app/menus.rs           選單內容（帳號、收藏、檢視、標籤）與筆數文字
src/app/columns.rs         表格欄位、點欄標題的排序規則
src/app/format.rs          表格各欄文字格式
src/app/views.rs           檢視動作套用到 App（切換後重建清單、收藏不存在時退回）
src/app/wishlist.rs        願望清單（取得、選單狀態、要抓價格的 appid、價格欄）
src/app/thumbs.rs          縮圖讀檔、版本與失敗紀錄
src/app/key.rs             API key 儲存與刪除
src/app/score_options.rs   分數設定的預設組與可加入的標籤
src/app/backup.rs          備份、還原前的摘要、合併與設定取代
src/app/notes.rs           註記存檔、匯出匯入、切換帳號重讀
src/app/stats.rs           統計視窗的內容
src/app/details.rs         詳細面板的內容
src/app/game_history.rs    詳細面板的「歷史」區：一款遊戲的時數與價格變化
src/app/achievements.rs    詳細面板的成就清單（開啟面板時才讀檔）、用 API 補的完成度
src/app/errors.rs          錯誤列（去重計數、省略提示）
src/app/test_app.rs        單元測試用的 App（不碰 Steam、視窗與認證管理員）與資料來源狀態的回歸測試、效能量測
tests/fixtures/            樣本檔
tests/icon.rs              整合測試：.ico 尺寸
tests/locales.rs           整合測試：各語言檔的鍵與參數一致、沒有漏翻，程式用到的鍵都存在且沒有多餘的鍵
assets/make_icon.py        產生程式圖示（uv run assets/make_icon.py）
assets/icon.ico            多尺寸圖示（16、32、48、256），exe、視窗與安裝檔用
assets/icon-256.png        256px 圖示；icon-16.png 為 16px 手繪版
```

## Phase status

程式碼已匯入，還沒有發佈版本。之後的功能與修正都以 issue 與 PR 進行。
