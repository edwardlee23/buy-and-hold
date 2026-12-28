<p align="center">
  <img src="assets/icon-256.png" width="128" alt="Buy and Hold 的程式圖示">
</p>

# Buy and Hold

[English](README.md) | 繁體中文 | [日本語](README.ja.md) | [Deutsch](README.de.md) | [한국어](README.ko.md)

[![CI](https://github.com/edwardlee23/buy-and-hold/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/edwardlee23/buy-and-hold/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

排序、篩選並註記你的 Steam 收藏庫。唯讀的 Windows 桌面程式與命令列工具。

![依兩個欄位排序、用標籤篩選、切換成卡片，再開啟一款遊戲的詳細資料](docs/demo.zh-TW.gif)

*錄影用的是程式的示範模式：真實的 Steam 遊戲及其公開的商店資料與封面圖，僅作示意，擁有者是一位虛構的玩家（帳號、遊玩時數、收藏與註記都是虛構的）。Buy and Hold 與 Valve 及各遊戲的發行商無關；商標與美術作品屬於其各自的擁有者。*

## 用途

Buy and Hold 讀取電腦上 Steam 資料夾裡的收藏與遊玩時數，從 Steam 商店與 Web API 補上評價、發行日、標籤、價格等欄位，把整個收藏庫放在同一張表格裡，也能切換成卡片。你可以：

- 同時依多個欄位排序（Shift＋點欄位標題加一層），並依名稱、標籤、遊玩狀態、功能、語言、評價、時數、好友是否也擁有等條件篩選；
- 看各個收藏（含動態收藏）、整個收藏庫，以及願望清單的價格與折扣；
- 為願望清單上的遊戲設定目標價：程式會標示達到目標價的遊戲，可以只列出它們，並告訴你上次啟動後新增了幾款；
- 開啟一款遊戲的詳細資料：所有欄位、成就清單與稀有度、開發者的最新公告、DLC 清單（標示已知你擁有或已安裝的）、近一年的時數與記錄到的價格；
- 選擇表格顯示哪些欄位，以及它們的順序；
- 為每款遊戲寫註記（狀態、自評、備註）並加上自訂標籤，用自訂權重替收藏庫打分數，並存成檢視；
- 記下玩完遊戲的日期：把狀態設成「玩完」時程式會自動填上當天，很久以前玩完的也可以自己填。它有自己的欄位（預設隱藏）與篩選條件，統計也會列出一段期間內（例如某一年）玩完的遊戲；
- 看一段期間內解鎖了多少成就、在哪些遊戲，安裝本程式以前的年份也可以，因為 Steam 留有日期。只計算程式知道成就的遊戲；
- 把接下來要玩的遊戲排進佇列，順序由你決定：從遊戲的選單或詳細資料加入，再上移、下移或移到最前面。設成玩完或放棄的遊戲會離開佇列。佇列有自己的欄位（預設隱藏）與篩選條件；
- 復原最近幾次對註記、標籤、目標價與佇列的變更，一次改很多款遊戲也可以（到程式關閉為止）；
- 追蹤遊玩時數的變化：程式每天開啟時都會記錄。

它不會改動 Steam 的任何東西：Steam 的檔案只會被讀取，你的收藏維持原樣。

介面有英文、繁體中文、日文、德文與韓文。日文、德文與韓文的翻譯還沒有母語人士檢查過，歡迎用 issue 或 pull request 指正。

與 Valve 無關。Steam 是 Valve Corporation 的商標。

## 安裝

需要 64 位元的 Windows 10 或 11。到 [Releases](https://github.com/edwardlee23/buy-and-hold/releases) 下載最新版的 `…_x64-setup.exe` 並執行。它只安裝給目前的使用者，裝在 `%LOCALAPPDATA%\Buy and Hold`，不需要系統管理員權限。Windows 11 內建 WebView2；沒有的話安裝程式會自動下載。

安裝檔沒有程式碼簽章，所以 Windows SmartScreen 可能會擋下它，顯示「Windows 已保護您的電腦」。請先確認檔案是從本 repository 的 Releases 頁面下載的，再按「其他資訊」與「仍要執行」。

Steam Web API key 不是必要的。沒有 key 時，程式顯示你的收藏、願望清單與它能在電腦上讀到的資料；有 key 時還能列出整個收藏庫、算出動態收藏，為動態收藏抓取好友的遊戲庫，並只顯示你所選好友也擁有的遊戲。到 [steamcommunity.com/dev/apikey](https://steamcommunity.com/dev/apikey) 申請後，在「API key…」輸入。key 只存在 Windows 認證管理員。

### Linux 與 macOS（實驗性）

1.5.0 之後的 [Releases](https://github.com/edwardlee23/buy-and-hold/releases) 也附有 Linux 與 macOS 的檔案。兩者都是實驗性的：幾乎沒有人試過，可能無法使用。如果有問題，請[開 issue](https://github.com/edwardlee23/buy-and-hold/issues) 回報。

- **Linux**（x86-64）：下載 `.AppImage` 檔案，用 `chmod +x` 設成可執行，再啟動它。如果它說需要 FUSE，請看 [AppImage 的說明](https://docs.appimage.org/user-guide/troubleshooting/fuse.html)。目前只在 WSL 的 Ubuntu 22.04 上試過，還沒在一般的 Linux 桌面或 Steam Deck 上試過。命令列工具 `bnh` 是另一個檔案。
- **macOS**（14 以上）：依處理器下載 `.app.tar.gz` 檔案（Apple 晶片選 `aarch64`，Intel 選 `x64`）並解壓縮。它只經過自動化的建置與測試，還沒有人在 Mac 上試過。它沒有經過 Apple 公證，所以第一次開啟時 macOS 會擋下它。如果你信任它，請到「系統設定」>「隱私權與安全性」，按「強制打開」；[Apple 說明了步驟與風險](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unknown-developer-mh40616/mac)。

程式會像在 Windows 上一樣更新自己；只有 Linux 的 `bnh` 要重新下載。你的資料在 Linux 上位於 `~/.local/share/buy-and-hold`，在 macOS 上位於 `~/Library/Application Support/buy-and-hold`。API key 存在系統的金鑰圈（Linux 為 Secret Service，macOS 為登入鑰匙圈）；Linux 上沒有金鑰圈時，程式關閉後就不會記得它。

## 自動更新與對外連線

程式會從本 repository 的 GitHub Releases 下載 `latest.json` 來檢查新版本，一天最多一次；可以在「設定…」關掉「自動檢查更新」，改成自己按「立即檢查更新」。這個請求不帶任何關於你或你的收藏庫的資料：沒有 SteamID、key 或收藏。只有在你選擇更新時才會安裝，而且會先驗證簽章。

除此之外，程式只連到 Steam：

- `store.steampowered.com` 與 `api.steampowered.com`：商店資料、評價、標籤、價格、各遊戲的線上人數、你開啟的遊戲各項成就的解鎖比例、它有哪些 DLC 與其名稱、開發者發布的公告（你開啟的遊戲，以及 Steam 本機資料沒有最近更新日期的遊戲）與你的願望清單；有 key 時還有擁有的遊戲、成就、你在「好友」篩選中選擇的或動態收藏指定的好友的遊戲庫，以及只在你開啟該篩選時才抓取的好友名單與好友的名稱。取得你自己清單的請求會帶你的 SteamID，關於好友的請求會帶好友的 SteamID，需要 key 的請求會依 Web API 的要求帶上 key；
- Steam 的圖片伺服器：電腦上 Steam 自己的快取裡沒有的封面。

對每個主機每秒最多一個請求，抓到的資料存在快取裡，要等過期才會再抓。程式不會回傳任何使用統計。

## 命令列

`bnh.exe` 裝在主程式旁邊。它以主程式顯示的方式列出你的收藏庫，資料來自主程式保存的內容：它以唯讀方式開啟資料，從不連網，也不會改動任何東西，所以主程式開著時也能用。使用前請先開過主程式一次。

```
bnh list                                  # 主程式目前顯示的樣子
bnh list --view Backlog --tag Indie --limit 10
bnh list --my-tag "short evenings"        # 自訂標籤
bnh list --at-target                      # 願望清單上達到目標價的遊戲
bnh list --queue                          # 佇列中的遊戲，依佇列的順序
bnh list --wishlist --sort discount --csv --out wishlist.csv
bnh show 620                              # 一款遊戲：資料、註記、價格紀錄
bnh stats --period year
bnh stats --period 2026                   # 某一年（1 月到 12 月）
bnh export --out backup.json              # 和主程式相同的備份檔
bnh accounts
```

`list` 的每個選項只取代主程式顯示內容裡自己那一項。`--json` 與 `--csv` 在任何語言下欄位名稱都是英文；`bnh --help` 列出所有選項。結束碼：0 成功、1 執行失敗、2 用法錯誤。

加上 `--out`，bnh 會自己把輸出以 UTF-8 寫成新檔案。請用它代替 `>`：Windows PowerShell 會轉換程式送給 `>` 的內容，損壞中文、日文或韓文的名稱。

文字內容（遊戲名稱、標籤）和主程式一樣隨語言而變。腳本請加上 `--lang`，例如 `bnh list --json --lang en`，這樣主程式換了語言，輸出也不會變。

### 在任何資料夾執行 bnh

安裝程式不會修改你的 `PATH`。要在任何資料夾執行 `bnh`，請把程式的資料夾（預設是 `%LOCALAPPDATA%\Buy and Hold`）加進你帳號的 `Path`：

1. 開啟「開始」功能表，搜尋「編輯您帳戶的環境變數」。
2. 在「使用者變數」選 `Path`，按「編輯」。在開啟的視窗按「新增」，輸入 `%LOCALAPPDATA%\Buy and Hold`，按「確定」。
   如果「使用者變數」裡沒有 `Path`，改在那裡按「新增」，名稱輸入 `Path`、值輸入 `%LOCALAPPDATA%\Buy and Hold`，按「確定」。
3. 按「確定」關閉視窗，再開一個新的終端機。

在 PowerShell 也能做到，它會保留 `%USERPROFILE%\...` 這類項目的原樣，資料夾已經在裡面時不會重複加入：

```powershell
$entry = '%LOCALAPPDATA%\Buy and Hold'
$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('Environment', $true)
$path = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
$entries = @($path -split ';' | Where-Object { $_ })
$expanded = $entries | ForEach-Object { [Environment]::ExpandEnvironmentVariables($_).TrimEnd('\') }
if ($expanded -notcontains [Environment]::ExpandEnvironmentVariables($entry)) {
    $key.SetValue('Path', ($entries + $entry) -join ';', 'ExpandString')
}
$key.Close()
```

用這個方法改的話，之後啟動的程式要等你登出再登入才看得到；用上面的對話框改，新開的終端機馬上就看得到。

## 資料存放

- Steam Web API key 存在 Windows 認證管理員，項目名稱是 `steam-web-api-key.buy-and-hold`，可以在「API key…」刪除。
- 其他資料都在 `%LOCALAPPDATA%\buy-and-hold\data\`：
  - `cache.sqlite` 與 `thumbs\` 是快取：刪掉後程式會重新抓取。
  - `notes.sqlite` 是你寫的註記（狀態、玩完日期、自評、備註）、自訂標籤、目標價與佇列。**不要連同快取一起刪**：它抓不回來。
  - `history.sqlite` 是每天的遊玩時數與願望清單的價格紀錄。過去的資料同樣抓不回來，**也不要連同快取一起刪**。
  - `computer-id` 是一個隨機編號，用來分辨備份裡哪些遊玩紀錄來自這台電腦。它不含你或這台電腦的任何資訊；移動其他檔案時，請把它留在原處。
  - `settings.json` 是設定與檢視；刪掉後程式會以預設值開始。
  - `before-restore-<日期時間>.json` 是每次還原前自動另存的資料，確定用不到後可以自己刪掉。
  - `backups\` 是程式自動做的備份（見下方說明）。
- WebView2 的檔案在 `%LOCALAPPDATA%\buy-and-hold\webview\`，可以刪。
- 解除安裝不會刪除以上資料。

### 備份與還原

「備份…」把所有帳號的註記、自訂標籤、目標價、佇列、遊玩與價格紀錄，以及設定與檢視存成一個檔案。檔案不含 API key，但含 Steam 帳號代號（包括你在篩選中選擇的好友的代號）與你寫的所有備註，請不要公開分享。不要在程式執行中直接複製 `.sqlite` 檔，可能會漏掉剛寫入的資料。

程式也會自動做這樣的備份：每天最多一份，而且只在資料有變動時才做，放在 `%LOCALAPPDATA%\buy-and-hold\data\backups\`。最近 7 個有備份的日子與最近 12 個有備份的月份，各保留最新的一份，另外也保留最大的一份，其餘會刪除。「備份…」的「自動備份」會列出這些備份：選一個日期，再按「檢查檔案」。不需要的話，可以在「設定…」關閉。這些備份和你的資料在同一顆硬碟上，所以還是要不時手動備份一份，存到別的地方。

還原時先按「檢查檔案」看備份的內容，再按「還原」：

- 註記與紀錄是合併的，不會刪掉這台電腦上的註記與紀錄。同一款遊戲兩邊都有註記或目標價時留較新的；自訂標籤兩邊的都會保留。刪掉過的註記、標籤或目標價如果在備份裡，會再出現。同一個帳號的佇列則由較新的整個取代另一個；如果留下的是這台電腦的佇列，因還原而變成玩完或放棄的遊戲仍會離開佇列。
- 另一台電腦的遊玩時數會和這台電腦的分開保存：兩邊總時數的差距不會算成遊玩時間。
- 設定與檢視整份換成備份裡的。

要回到還原前的樣子：

1. 關閉程式。
2. 把資料夾裡的 `notes.sqlite`、`history.sqlite`（連同同名的 `-wal`、`-shm`）與 `settings.json` 移到別處，先不要刪掉。
3. 開啟程式，還原當時自動另存的 `before-restore-<日期時間>.json`。

## 開發

以下是在 Windows 上的步驟；Linux 與 macOS 的差異寫在 [AGENTS.md](AGENTS.md)。需要：

- Rust 1.96 以上（MSVC 工具鏈）
- Node.js 24.2 以上
- WebView2（Windows 11 內建）

```
npm ci
npm run tauri dev      # 執行，前端改了會即時更新
npm run installer      # 在本機建置安裝檔，在 target\release\bundle\nsis\
npm run check          # CI 在 Windows 執行的所有檢查
```

程式從不寫入 Steam 資料夾。你的 Steam Web API key 只存在 Windows 認證管理員。

上面這段 GIF 來自示範模式：一個以虛構玩家的 Steam 資料夾、遊玩時數與註記搭配真實 Steam 遊戲的建置，不連網、不用認證管理員、不開啟任何連結，也不碰你的資料。正式的安裝檔不包含它。遊戲的公開商店資料在 `demo/library.json`（`node demo/fetch-store.mjs` 會從 Steam 商店重新取得）。錄製腳本會在啟動示範版之前，從 Steam 的圖片伺服器下載封面圖；沒有下載時，示範版會自己畫封面。介面改了之後，要重錄五種語言 README 的 GIF（需要 `ffmpeg`）：

```
npm run demo                                                     # 建置示範版
npm run demo:record -- --lang en --work <空的資料夾>             # docs/demo.en.gif
npm run demo:record -- --lang zh-TW --work <空的資料夾>          # docs/demo.zh-TW.gif
npm run demo:record -- --lang ja --work <空的資料夾>             # docs/demo.ja.gif
npm run demo:record -- --lang de --work <空的資料夾>             # docs/demo.de.gif
npm run demo:record -- --lang ko --work <空的資料夾>             # docs/demo.ko.gif
# 工作資料夾必須在 repo 之外：下載的封面圖不能被提交
```

開 pull request 前請先看 [CONTRIBUTING.md](CONTRIBUTING.md)；開發規則與目錄結構見 [AGENTS.md](AGENTS.md)。

## 授權

[MIT](LICENSE)
