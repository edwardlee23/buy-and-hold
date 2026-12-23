<p align="center">
  <img src="assets/icon-256.png" width="128" alt="Buy and Hold のアプリアイコン">
</p>

# Buy and Hold

[English](README.md) | [繁體中文](README.zh-TW.md) | 日本語 | [Deutsch](README.de.md) | [한국어](README.ko.md)

[![CI](https://github.com/edwardlee23/buy-and-hold/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/edwardlee23/buy-and-hold/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Steam ライブラリを並べ替え、絞り込み、メモを付けられる、読み取り専用の Windows デスクトップアプリとコマンドラインツールです。

![ライブラリを 2 つの列で並べ替え、タグで絞り込み、カード表示に切り替えて、ゲームの詳細を開く様子](docs/demo.en.gif)

*録画（英語の画面）にはアプリのデモモードを使っています。実在する Steam のゲームと、公開されているストア情報およびカバー画像を、説明のためだけに表示しています。所有者は架空のプレイヤーで、アカウント、プレイ時間、コレクション、メモはすべて作りものです。Buy and Hold は Valve および各ゲームのパブリッシャーとは関係ありません。商標と画像の権利はそれぞれの所有者にあります。*

## できること

Buy and Hold は、コンピューターの Steam フォルダーからコレクションとプレイ時間を読み取り、レビュー、リリース日、タグ、価格などの列を Steam ストアと Web API の情報で補って、ライブラリ全体を 1 つの表またはカードで表示します。次のことができます。

- 複数の列で同時に並べ替える（列見出しを Shift+クリックすると並べ替えの段階が増えます）。名前、タグ、プレイ状況、機能、言語、レビュー、プレイ時間などで絞り込む。
- 動的コレクションを含む各コレクション、ライブラリ全体、ウィッシュリストとその価格や割引を見る。
- ゲームの詳細を開く。すべての列、実績とその珍しさ、開発元の最新のお知らせ、DLC の一覧（所有またはインストール済みと分かっているものには印が付きます）、過去 1 年のプレイ時間、記録した価格を確認できます。
- 表に表示する列とその順序を選ぶ。
- ゲームごとに自分のメモ（ステータス、マイ評価、本文）を付ける。自分で決めた重みでライブラリのスコアを計算する。ビューを保存する。
- プレイ時間の移り変わりを追う。アプリが動いている日は毎日記録します。

Steam の内容を変更することは一切ありません。Steam のファイルは読み取るだけで、コレクションもそのまま残ります。

画面は英語、繁体字中国語、日本語、ドイツ語、韓国語に対応しています。日本語、ドイツ語、韓国語の翻訳は、まだ母語話者の確認を受けていません。誤りがあれば、issue または pull request でお知らせください。この README の日本語訳も母語話者の確認を受けていないため、同じように訂正を歓迎します。

このアプリは Valve とは関係ありません。Steam は Valve Corporation の商標です。

## インストール

64 ビット版の Windows 10 または 11 が必要です。[Releases](https://github.com/edwardlee23/buy-and-hold/releases) から最新リリースの `…_x64-setup.exe` をダウンロードして実行してください。現在のユーザーだけを対象に `%LOCALAPPDATA%\Buy and Hold` へインストールするため、管理者権限は必要ありません。WebView2 は Windows 11 に含まれています。ない場合はインストーラーがダウンロードします。

インストーラーにはコード署名がないため、Windows SmartScreen が「Windows によって PC が保護されました」と表示して実行を止めることがあります。このリポジトリの Releases ページからダウンロードしたファイルであることを確かめてから、「詳細情報」、「実行」の順に選んでください。

Steam Web API キーは必須ではありません。キーがない場合は、コレクション、ウィッシュリスト、コンピューターから読み取れる情報を表示します。キーがあれば、ライブラリ全体の一覧表示と動的コレクションの計算ができ、その計算に必要なフレンドのライブラリも取得できます。キーは [steamcommunity.com/dev/apikey](https://steamcommunity.com/dev/apikey) で取得し、「API キー…」で入力してください。キーの保存先は Windows の資格情報マネージャーだけです。

## アップデートとネットワーク接続

アプリは、このリポジトリの GitHub Releases から `latest.json` をダウンロードして、新しいバージョンがあるかを確認します。確認は多くても 1 日 1 回です。「設定…」でこの確認をオフにし、代わりに手動で確認することもできます。このリクエストには、SteamID、キー、コレクションなど、利用者やライブラリに関する情報は一切含まれません。アップデートは、利用者がインストールを選んだときにだけ、署名を検証してからインストールします。

それ以外の接続先は Steam だけです。

- `store.steampowered.com` と `api.steampowered.com`：ストア情報、レビュー、タグ、価格、各ゲームの現在のプレイヤー数、開いたゲームの各実績を解除したプレイヤーの割合、そのゲームの DLC とその名前、開発元のお知らせ（開いたゲームと、Steam のローカルデータに最終更新がないゲームのもの）、ウィッシュリスト。キーがある場合は、所有ゲーム、実績、フレンドのライブラリも取得します。自分の一覧を取得するリクエストには SteamID が含まれます。キーが必要なリクエストには、Web API の仕様どおりキーが含まれます。
- Steam の画像サーバー：コンピューターにある Steam 自身のキャッシュにないカバー画像。

リクエストは接続先ごとに多くても 1 秒に 1 回です。取得した内容はキャッシュに保存し、期限が切れるまで再び問い合わせることはありません。利用状況などのデータ（テレメトリ）は送信しません。

## コマンドライン

`bnh.exe` はアプリと同じ場所にインストールされます。アプリが保存しているデータをもとに、アプリの表示と同じ形でライブラリを一覧にします。データは読み取り専用で開き、ネットワークには接続せず、何も変更しないので、アプリを開いたままでも使えます。使う前に、一度アプリを起動しておいてください。

```
bnh list                                  # アプリの現在の表示と同じ内容
bnh list --view Backlog --tag Indie --limit 10
bnh list --wishlist --sort discount --csv > wishlist.csv
bnh show 620                              # 1 本のゲーム：データ、メモ、価格の記録
bnh stats --period year
bnh export --out backup.json              # アプリで作るものと同じバックアップファイル
bnh accounts
```

`list` の各オプションは、アプリの表示内容のうち対応する部分だけを置き換えます。`--json` と `--csv` のフィールド名は、どの言語でも英語です。すべてのオプションは `bnh --help` で確認できます。終了コードは、成功が 0、失敗が 1、使い方の誤りが 2 です。

ゲーム名やタグなどの文字列は、アプリと同じように言語の設定に従います。スクリプトでは `bnh list --json --lang en` のように `--lang` を指定してください。アプリの言語を変えても出力が変わらなくなります。

### どのフォルダーからでも bnh を実行する

インストーラーは `PATH` を変更しません。どのフォルダーからでも `bnh` を実行できるようにするには、アプリのフォルダー（既定では `%LOCALAPPDATA%\Buy and Hold`）を自分のアカウントの `Path` に追加します。

1. スタート メニューを開き、「環境変数を編集」を検索して開きます。
2. 「ユーザー環境変数」で `Path` を選び、「編集」を選びます。開いたウィンドウで「新規」を選び、`%LOCALAPPDATA%\Buy and Hold` と入力して「OK」を選びます。
   「ユーザー環境変数」に `Path` がない場合は、代わりにそこで「新規」を選び、名前に `Path`、値に `%LOCALAPPDATA%\Buy and Hold` を入力して「OK」を選びます。
3. 「OK」を選んでウィンドウを閉じ、新しいターミナルを開きます。

PowerShell でも同じことができます。次のスクリプトは `%USERPROFILE%\...` のような項目をそのまま残し、フォルダーがすでに登録されている場合は何も追加しません。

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

この方法では、一度サインアウトしてサインインし直すと、その後に起動したプログラムに変更が反映されます。上のダイアログで変更した場合は、新しく開いたターミナルにすぐ反映されます。

## データの保存場所

- Steam Web API キーは、Windows の資格情報マネージャーに `steam-web-api-key.buy-and-hold` という名前で保存されます。「API キー…」で削除できます。
- それ以外のデータはすべて `%LOCALAPPDATA%\buy-and-hold\data\` にあります。
  - `cache.sqlite` と `thumbs\` はキャッシュです。削除しても、アプリが取得し直します。
  - `notes.sqlite` には、自分で書いたメモ（ステータス、マイ評価、本文）が入っています。取得し直せないため、**キャッシュと一緒に削除しないでください**。
  - `history.sqlite` には、日ごとのプレイ時間と、ウィッシュリストについて記録した価格が入っています。過去の記録も取得し直せないため、こちらも**キャッシュと一緒に削除しないでください**。
  - `settings.json` には設定とビューが入っています。このファイルがない場合、アプリは既定の設定で起動します。
  - `before-restore-<日時>.json` は、復元のたびに、その直前のデータを保存した控えです。不要になったら自分で削除してください。
- WebView2 のファイルは `%LOCALAPPDATA%\buy-and-hold\webview\` にあり、削除しても構いません。
- アプリをアンインストールしても、これらはすべて残ります。

### バックアップと復元

「バックアップ…」では、すべてのアカウントのメモ、プレイ時間と価格の記録、設定、ビューを 1 つのファイルに保存します。ファイルに API キーは含まれませんが、Steam アカウント ID と、メモに書いた本文がすべて含まれます。公開しないでください。アプリの実行中に `.sqlite` ファイルをコピーしないでください。書き込まれたばかりのデータが抜けることがあります。

復元するには、「ファイルを確認」でバックアップの内容を確かめてから、「復元」を選びます。

- メモと記録は統合されます。このコンピューターのデータが削除されることはありません。同じゲームのメモが両方にある場合は、新しいほうが残ります。削除したメモも、バックアップに含まれていれば元に戻ります。
- 設定とビューは、バックアップの内容に置き換わります。

復元前の状態に戻すには、次のようにします。

1. アプリを閉じます。
2. データフォルダーにある `notes.sqlite`、`history.sqlite`（それぞれの `-wal` と `-shm` のファイルを含む）、`settings.json` を別の場所に移します。しばらくは削除せずに残しておいてください。
3. アプリを開き、そのときに保存された `before-restore-<日時>.json` を復元します。

## 開発

Windows 専用です。次のものが必要です。

- Rust 1.96 以降（MSVC ツールチェーン）
- Node.js 24.2 以降
- WebView2（Windows 11 に含まれています）

```
npm ci
npm run tauri dev      # アプリを実行。フロントエンドの変更はすぐに反映される
npm run installer      # インストーラーを手元でビルド。出力先は target\release\bundle\nsis\
npm run check          # CI が実行するすべてのチェック
```

アプリが Steam フォルダーに書き込むことはありません。Steam Web API キーの保存先は Windows の資格情報マネージャーだけです。

上の GIF は英語の画面をデモモードで録画したものです。デモモードは、架空のプレイヤーの Steam フォルダー、プレイ時間、メモを実在する Steam のゲームと組み合わせた専用のビルドです。ネットワーク、資格情報マネージャー、利用者のデータは使わず、リンクも開きません。インストーラーに含まれることはありません。ゲームの公開ストア情報は `demo/library.json` にあります（`node demo/fetch-store.mjs` で Steam ストアから取得し直せます）。録画用のスクリプトは、デモを起動する前に Steam の画像サーバーからカバー画像をダウンロードします。画像がない場合は、デモが自分でカバーを描きます。画面を変更した後に、この GIF と繁体字中国語版 README の GIF を録画し直すには、次のコマンドを実行します（`ffmpeg` が必要です）。

```
npm run demo                                                     # デモ版アプリをビルド
npm run demo:record -- --lang en --work <空のフォルダー>         # docs/demo.en.gif
npm run demo:record -- --lang zh-TW --work <空のフォルダー>      # docs/demo.zh-TW.gif
# 作業フォルダーはリポジトリの外に置くこと。ダウンロードしたカバー画像は自分たちの著作物ではないため、コミットしないこと
```

pull request を開く前に [CONTRIBUTING.md](CONTRIBUTING.md) をお読みください。開発の規則とリポジトリの構成は [AGENTS.md](AGENTS.md) にあります（どちらも英語です）。

## ライセンス

[MIT](LICENSE)
