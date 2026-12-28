<p align="center">
  <img src="assets/icon-256.png" width="128" alt="Buy and Hold 앱 아이콘">
</p>

# Buy and Hold

[English](README.md) | [繁體中文](README.zh-TW.md) | [日本語](README.ja.md) | [Deutsch](README.de.md) | 한국어

[![CI](https://github.com/edwardlee23/buy-and-hold/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/edwardlee23/buy-and-hold/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Steam 라이브러리를 정렬하고 필터링하고 메모를 남길 수 있는 읽기 전용 Windows 데스크톱 앱이자 명령줄 도구입니다.

![라이브러리를 두 개의 열로 정렬하고 태그로 필터링한 다음 카드로 전환하고 게임의 세부 정보를 여는 모습](docs/demo.ko.gif)

*녹화 화면은 앱의 데모 모드입니다. 실제 Steam 게임과 공개된 상점 정보 및 커버 이미지를 설명 목적으로만 보여 줍니다. 게임을 보유한 플레이어는 가상의 인물이며 계정, 플레이 시간, 모음집, 메모는 모두 지어낸 것입니다. Buy and Hold는 Valve 및 각 게임의 배급사와 관련이 없습니다. 상표와 이미지의 권리는 해당 소유자에게 있습니다.*

## 주요 기능

Buy and Hold는 컴퓨터의 Steam 폴더에서 모음집과 플레이 시간을 읽고, 평가, 출시일, 태그, 가격 등의 열을 Steam 상점과 Web API의 정보로 채워 전체 라이브러리를 하나의 표나 카드로 보여 줍니다. 다음과 같은 일을 할 수 있습니다.

- 여러 열로 동시에 정렬하고(열 머리글을 Shift+클릭하면 정렬 단계가 추가됩니다) 이름, 태그, 플레이 상태, 기능, 언어, 평가, 플레이 시간, 친구의 보유 여부 등으로 필터링합니다.
- 동적 모음집을 포함한 각 모음집, 전체 라이브러리, 찜 목록과 그 가격 및 할인을 봅니다.
- 찜 목록의 게임에 목표가를 설정합니다. 목표가에 도달한 게임에는 표시가 붙고, 그런 게임만 볼 수도 있으며, 지난번 시작 이후 몇 개가 새로 도달했는지 알려 줍니다.
- 게임의 세부 정보를 엽니다. 모든 열, 도전 과제와 그 희귀도, 개발자의 최신 공지, DLC 목록(보유 중이거나 설치된 것으로 확인된 DLC에는 표시가 붙습니다), 최근 1년 플레이 시간, 기록된 가격을 볼 수 있습니다.
- 표에 표시할 열과 그 순서를 정합니다.
- 게임마다 메모(상태, 내 평점, 내용)를 남기고 내 태그를 붙이고, 직접 정한 가중치로 라이브러리의 점수를 매기고, 보기를 저장합니다.
- 게임을 완료한 날짜를 남깁니다. 상태를 "완료"로 바꾸면 앱이 그날 날짜를 넣어 주며, 오래전에 완료한 게임의 날짜는 직접 입력할 수 있습니다. 열(처음에는 숨김)과 필터가 있고, 통계에는 2026년처럼 한 해를 비롯한 기간 안에 완료한 게임이 나옵니다.
- 기간 안에 달성한 도전 과제의 수와 그 게임을 봅니다. 날짜는 Steam에 남아 있으므로 이 앱을 쓰기 전의 해도 알 수 있습니다. 앱이 도전 과제를 아는 게임만 셉니다.
- 다음에 플레이할 게임을 원하는 순서로 대기열에 넣습니다. 게임의 메뉴나 세부 정보에서 추가하고 위, 아래, 맨 앞으로 옮길 수 있습니다. 완료하거나 포기한 게임은 대기열에서 빠집니다. 대기열에는 열(처음에는 숨김)과 필터가 있습니다.
- 메모, 태그, 목표가, 대기열에 대한 마지막 변경을 실행 취소합니다. 여러 게임을 한꺼번에 바꾼 경우에도 되돌릴 수 있습니다(앱을 닫을 때까지).
- 플레이 시간의 변화를 살펴봅니다. 앱을 실행한 날마다 플레이 시간을 기록합니다.

Steam의 어떤 것도 변경하지 않습니다. Steam의 파일은 읽기만 하며 모음집은 그대로 유지됩니다.

화면은 영어, 중국어 번체, 일본어, 독일어, 한국어를 지원합니다. 일본어, 독일어, 한국어 번역은 아직 원어민의 검토를 받지 않았습니다. 잘못된 부분이 있으면 issue나 pull request로 알려 주세요. 이 README의 한국어 번역도 아직 원어민의 검토를 받지 않았으므로 마찬가지로 수정 제안을 환영합니다.

이 앱은 Valve와 관련이 없습니다. Steam은 Valve Corporation의 상표입니다.

## 설치

64비트 Windows 10 또는 11이 필요합니다. [Releases](https://github.com/edwardlee23/buy-and-hold/releases)에서 최신 릴리스의 `…_x64-setup.exe` 파일을 내려받아 실행하세요. 현재 사용자 계정에만 설치되고 설치 위치는 `%LOCALAPPDATA%\Buy and Hold`이며, 관리자 권한은 필요하지 않습니다. WebView2는 Windows 11에 포함되어 있으며, 없으면 설치 프로그램이 내려받습니다.

설치 프로그램에는 코드 서명이 없어 Windows SmartScreen이 “Windows의 PC 보호”를 표시하며 실행을 막을 수 있습니다. 이 저장소의 Releases 페이지에서 내려받은 파일인지 확인한 다음 “추가 정보”와 “실행”을 차례로 선택하세요.

Steam Web API 키는 선택 사항입니다. 키가 없으면 모음집, 찜 목록, 컴퓨터에서 읽을 수 있는 정보를 표시합니다. 키가 있으면 전체 라이브러리를 표시하고 동적 모음집을 계산할 수 있으며, 그 계산에 필요한 친구의 라이브러리도 가져올 수 있습니다. 선택한 친구도 보유한 게임만 표시할 수도 있습니다. [steamcommunity.com/dev/apikey](https://steamcommunity.com/dev/apikey)에서 키를 발급받아 “API 키…”에 입력하세요. 키는 Windows 자격 증명 관리자에만 저장됩니다.

### Linux와 macOS(실험적)

1.5.0 이후의 [Releases](https://github.com/edwardlee23/buy-and-hold/releases)에는 Linux와 macOS용 파일도 포함됩니다. 둘 다 실험적인 버전으로, 거의 시험해 보지 않았으며 작동하지 않을 수 있습니다. 문제가 있으면 [이슈를 열어](https://github.com/edwardlee23/buy-and-hold/issues) 알려 주세요.

- **Linux**(x86-64): `.AppImage` 파일을 내려받아 `chmod +x`로 실행 권한을 준 다음 실행하세요. FUSE가 필요하다고 표시되면 [AppImage 도움말](https://docs.appimage.org/user-guide/troubleshooting/fuse.html)을 참고하세요. 지금까지 WSL의 Ubuntu 22.04에서만 실행해 보았고, 일반 Linux 데스크톱이나 Steam Deck에서는 실행해 보지 않았습니다. 명령줄 도구 `bnh`는 별도의 파일입니다.
- **macOS**(14 이상): 프로세서에 맞는 `.app.tar.gz` 파일(Apple Silicon은 `aarch64`, Intel은 `x64`)을 내려받아 압축을 푸세요. 자동화된 검사로만 빌드하고 테스트하며, Mac에서 실행해 본 사람은 아직 없습니다. Apple의 공증을 받지 않아 처음에는 macOS가 실행을 막습니다. 신뢰할 수 있다고 판단하면 “시스템 설정” > “개인정보 보호 및 보안”에서 “그래도 열기”로 허용하세요. [절차와 위험은 Apple이 설명합니다](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unknown-developer-mh40616/mac).

앱은 Windows에서와 같이 스스로 업데이트합니다. Linux용 `bnh`만 다시 내려받아야 합니다. 데이터는 Linux에서는 `~/.local/share/buy-and-hold`, macOS에서는 `~/Library/Application Support/buy-and-hold`에 있습니다. API 키는 Linux에서는 시스템 키링(Secret Service), macOS에서는 로그인 키체인에 저장됩니다. 키링이 없는 Linux에서는 앱을 닫으면 키가 사라집니다.

## 업데이트와 네트워크 연결

앱은 이 저장소의 GitHub Releases에서 `latest.json` 파일을 내려받아 새 버전이 있는지 확인합니다. 확인은 하루에 최대 한 번입니다. “설정…”에서 이 기능을 끄고 직접 확인할 수도 있습니다. 이 요청에는 SteamID, 키, 모음집 등 사용자나 라이브러리에 관한 정보가 전혀 들어 있지 않습니다. 업데이트는 사용자가 설치를 선택했을 때만, 서명을 확인한 뒤에 설치합니다.

그 밖에는 Steam에만 연결합니다.

- `store.steampowered.com` 및 `api.steampowered.com`: 상점 정보, 평가, 태그, 가격, 각 게임의 현재 플레이어 수, 사용자가 연 게임의 도전 과제별 달성 플레이어 비율, 그 게임의 DLC와 이름, 개발자의 공지(사용자가 연 게임과 Steam의 로컬 데이터에 마지막 업데이트 날짜가 없는 게임), 찜 목록을 가져옵니다. 키가 있으면 보유 게임, 도전 과제, “친구” 필터에서 선택한 친구나 동적 모음집이 지정한 친구의 라이브러리도 가져옵니다. 친구 목록과 친구의 이름은 그 필터를 열 때만 가져옵니다. 사용자 본인의 목록을 가져오는 요청에는 본인의 SteamID가, 친구에 관한 요청에는 친구의 SteamID가 들어 있고, 키가 필요한 요청에는 Web API가 요구하는 대로 키가 들어 있습니다.
- Steam의 이미지 서버: 컴퓨터에 있는 Steam 자체 캐시에 없는 커버 이미지를 가져옵니다.

각 서버에 보내는 요청은 1초에 최대 한 번입니다. 가져온 내용은 캐시에 보관하며 항목이 만료된 뒤에만 다시 요청합니다. 사용 통계 등의 원격 분석 데이터는 보내지 않습니다.

## 명령줄

`bnh.exe`는 앱과 같은 폴더에 설치됩니다. 앱이 보관한 데이터를 사용해 앱에 표시되는 그대로 라이브러리 목록을 출력합니다. 데이터를 읽기 전용으로 열고, 네트워크에 연결하지 않으며, 아무것도 변경하지 않으므로 앱이 열려 있을 때도 사용할 수 있습니다. 사용하기 전에 앱을 한 번 실행하세요.

```
bnh list                                  # 앱에 지금 표시되는 그대로
bnh list --view Backlog --tag Indie --limit 10
bnh list --my-tag "short evenings"        # 내 태그
bnh list --at-target                      # 찜 목록에서 목표가에 도달한 게임
bnh list --queue                          # 대기열의 게임, 대기열 순서대로
bnh list --wishlist --sort discount --csv --out wishlist.csv
bnh show 620                              # 게임 하나: 데이터, 메모, 가격 기록
bnh stats --period year
bnh stats --period 2026                   # 한 해(1월~12월)
bnh export --out backup.json              # 앱에서 만드는 것과 같은 백업 파일
bnh accounts
```

`list`의 각 옵션은 앱에 표시되는 내용 중 해당하는 부분만 바꿉니다. `--json`과 `--csv`의 필드 이름은 어느 언어에서나 영어입니다. 모든 옵션은 `bnh --help`로 볼 수 있습니다. 종료 코드는 성공하면 0, 실패하면 1, 사용법이 잘못되면 2입니다.

`--out`을 지정하면 bnh가 출력을 새 파일에 UTF-8로 직접 씁니다. `>` 대신 사용하세요. Windows PowerShell은 프로그램이 `>`로 보낸 내용을 변환하므로 중국어, 일본어, 한국어 이름이 손상됩니다.

게임 이름이나 태그 같은 텍스트 값은 앱과 마찬가지로 언어 설정을 따릅니다. 스크립트에서는 `bnh list --json --lang en`처럼 `--lang`을 지정하세요. 그러면 앱의 언어가 바뀌어도 출력이 달라지지 않습니다.

### 모든 폴더에서 bnh 실행하기

설치 프로그램은 `PATH`를 변경하지 않습니다. 어느 폴더에서나 `bnh`를 실행하려면 앱의 폴더(기본값은 `%LOCALAPPDATA%\Buy and Hold`)를 사용자 계정의 `Path`에 추가하세요.

1. 시작 메뉴를 열고 “계정의 환경 변수 편집”을 검색해 엽니다.
2. “사용자 변수”에서 `Path`를 선택하고 “편집”을 선택합니다. 열린 창에서 “새로 만들기”를 선택하고 `%LOCALAPPDATA%\Buy and Hold`를 입력한 다음 “확인”을 선택합니다.
   “사용자 변수”에 `Path`가 없으면 대신 그곳에서 “새로 만들기”를 선택하고 이름에 `Path`, 값에 `%LOCALAPPDATA%\Buy and Hold`를 입력한 다음 “확인”을 선택합니다.
3. “확인”을 선택해 창을 닫고 새 터미널을 엽니다.

PowerShell에서도 할 수 있습니다. 다음 스크립트는 `%USERPROFILE%\...` 같은 항목을 그대로 유지하며, 폴더가 이미 있으면 아무것도 추가하지 않습니다.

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

이 방법을 쓰면 로그아웃했다가 다시 로그인한 뒤에 시작한 프로그램부터 변경 사항이 적용됩니다. 위의 대화 상자에서 변경하면 새로 연 터미널에 바로 적용됩니다.

## 데이터 저장 위치

- Steam Web API 키는 Windows 자격 증명 관리자에 `steam-web-api-key.buy-and-hold`라는 이름으로 저장됩니다. “API 키…”에서 삭제할 수 있습니다.
- 나머지는 모두 `%LOCALAPPDATA%\buy-and-hold\data\`에 있습니다.
  - `cache.sqlite`와 `thumbs\`는 캐시입니다. 삭제하면 앱이 다시 가져옵니다.
  - `notes.sqlite`에는 직접 작성한 메모(상태, 완료일, 내 평점, 내용), 내 태그, 목표가, 대기열이 들어 있습니다. 다시 가져올 수 없으므로 **캐시와 함께 삭제하지 마세요**.
  - `history.sqlite`에는 일별 플레이 시간과 찜 목록에 대해 기록한 가격이 들어 있습니다. 지난 날짜의 기록도 다시 가져올 수 없으므로 이 파일도 **캐시와 함께 삭제하지 마세요**.
  - `computer-id`에는 백업의 플레이 시간 기록 중 어떤 것이 이 컴퓨터의 것인지 구분하는 무작위 번호가 들어 있습니다. 사용자나 컴퓨터에 대한 정보는 담겨 있지 않습니다. 다른 파일을 옮길 때도 이 파일은 그대로 두세요.
  - `settings.json`에는 설정과 보기가 들어 있습니다. 이 파일이 없으면 앱이 기본 설정으로 시작합니다.
  - `before-restore-<날짜-시간>.json`은 복원할 때마다 그 직전의 데이터를 저장한 사본입니다. 더 이상 필요하지 않으면 직접 삭제하세요.
  - `backups\`에는 앱이 자동으로 만든 백업이 들어 있습니다(아래 참고).
- WebView2의 파일은 `%LOCALAPPDATA%\buy-and-hold\webview\`에 있으며 삭제해도 됩니다.
- 앱을 제거해도 위의 데이터는 모두 그대로 남습니다.

### 백업 및 복원

“백업…”은 모든 계정의 메모, 내 태그, 목표가, 대기열, 플레이 시간 및 가격 기록, 설정, 보기를 파일 하나에 저장합니다. 파일에 API 키는 들어 있지 않지만 Steam 계정 ID(필터에서 선택한 친구의 ID 포함)와 작성한 메모 내용이 모두 들어 있으므로 공개적으로 공유하지 마세요. 앱이 실행 중일 때는 `.sqlite` 파일을 복사하지 마세요. 방금 기록된 데이터가 빠질 수 있습니다.

앱은 이러한 백업을 자동으로도 만듭니다. 하루에 최대 한 번, 변경된 내용이 있을 때만 `%LOCALAPPDATA%\buy-and-hold\data\backups\`에 저장합니다. 백업이 있는 최근 7일과 최근 12개월에 대해 각각 가장 최근의 백업을 남기고, 크기가 가장 큰 백업도 남기며, 나머지는 삭제합니다. “백업…”의 “자동 백업”에 목록이 표시됩니다. 날짜를 선택한 다음 “파일 확인”을 선택하세요. 이 기능은 “설정…”에서 끌 수 있습니다. 이 백업은 데이터와 같은 디스크에 있으므로 가끔 직접 백업을 만들어 다른 곳에 보관하세요.

복원하려면 “파일 확인”을 선택해 백업에 들어 있는 내용을 확인한 다음 “복원”을 선택하세요.

- 메모와 기록은 합쳐집니다. 이 컴퓨터의 메모와 기록은 삭제되지 않습니다. 같은 게임의 메모나 목표가가 양쪽에 모두 있으면 더 최근의 것이 유지되고, 내 태그는 양쪽의 것이 모두 유지됩니다. 삭제한 메모, 태그, 목표가도 백업에 있으면 다시 나타납니다. 같은 계정의 대기열은 더 최근의 것이 다른 쪽을 통째로 대체합니다. 이 컴퓨터의 대기열이 유지되더라도 복원으로 완료나 포기 상태가 된 게임은 대기열에서 빠집니다.
- 다른 컴퓨터의 플레이 시간은 이 컴퓨터의 플레이 시간과 따로 보관됩니다. 두 총 플레이 시간의 차이는 플레이한 시간으로 계산되지 않습니다.
- 설정과 보기는 백업에 있는 것으로 바뀝니다.

복원하기 전의 상태로 되돌리려면 다음과 같이 하세요.

1. 앱을 닫습니다.
2. 데이터 폴더에서 `notes.sqlite`, `history.sqlite`(각각의 `-wal` 및 `-shm` 파일 포함), `settings.json`을 다른 곳으로 옮깁니다. 당분간 삭제하지 말고 보관하세요.
3. 앱을 열고 그때 저장된 `before-restore-<날짜-시간>.json`을 복원합니다.

## 개발

다음은 Windows에서의 절차입니다. Linux와 macOS에서 다른 점은 [AGENTS.md](AGENTS.md)에 있습니다. 다음이 필요합니다.

- Rust 1.96 이상(MSVC 도구 체인)
- Node.js 24.2 이상
- WebView2(Windows 11에 포함)

```
npm ci
npm run tauri dev      # 앱 실행. 프런트엔드 변경 사항은 바로 반영됨
npm run installer      # 설치 프로그램을 로컬에서 빌드. 출력 위치는 target\release\bundle\nsis\
npm run check          # CI가 Windows에서 실행하는 모든 검사
```

앱은 Steam 폴더에 어떤 파일도 쓰지 않습니다. Steam Web API 키는 Windows 자격 증명 관리자에만 저장됩니다.

위의 GIF는 데모 모드에서 녹화한 것입니다. 데모 모드는 가상 플레이어의 Steam 폴더, 플레이 시간, 메모를 실제 Steam 게임과 결합한 별도의 빌드입니다. 네트워크, 자격 증명 관리자, 사용자의 데이터를 사용하지 않으며 링크도 열지 않습니다. 설치 프로그램에는 절대 포함되지 않습니다. 게임의 공개 상점 정보는 `demo/library.json`에 있습니다(`node demo/fetch-store.mjs`로 Steam 상점에서 다시 가져올 수 있습니다). 녹화 스크립트는 데모를 시작하기 전에 Steam의 이미지 서버에서 커버 이미지를 내려받습니다. 이미지가 없으면 데모가 커버를 직접 그립니다. 화면이 바뀐 뒤 다섯 가지 언어 README의 GIF를 다시 녹화하려면 다음 명령을 실행하세요(`ffmpeg`가 필요합니다).

```
npm run demo                                                     # 데모 앱 빌드
npm run demo:record -- --lang en --work <빈 폴더>                # docs/demo.en.gif
npm run demo:record -- --lang zh-TW --work <빈 폴더>             # docs/demo.zh-TW.gif
npm run demo:record -- --lang ja --work <빈 폴더>                # docs/demo.ja.gif
npm run demo:record -- --lang de --work <빈 폴더>                # docs/demo.de.gif
npm run demo:record -- --lang ko --work <빈 폴더>                # docs/demo.ko.gif
# 작업 폴더는 저장소 밖에 있어야 함. 내려받은 커버 이미지는 우리 저작물이 아니므로 커밋하면 안 됨
```

pull request를 열기 전에 [CONTRIBUTING.md](CONTRIBUTING.md)를 읽어 주세요. 개발 규칙과 저장소 구조는 [AGENTS.md](AGENTS.md)에 있습니다(둘 다 영어입니다).

## 라이선스

[MIT](LICENSE)
