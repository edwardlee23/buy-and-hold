<p align="center">
  <img src="assets/icon-256.png" width="128" alt="Buy and Hold app icon">
</p>

# Buy and Hold

English | [繁體中文](README.zh-TW.md) | [日本語](README.ja.md) | [Deutsch](README.de.md) | [한국어](README.ko.md) <!-- cjk-ok: links to the READMEs in the other languages -->

[![CI](https://github.com/edwardlee23/buy-and-hold/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/edwardlee23/buy-and-hold/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Sort, filter and annotate your Steam library. Read-only Windows desktop app and CLI.

![Sorting the library by two columns, filtering it by a tag, switching to cards and opening a game's details](docs/demo.en.gif)

*The recording uses the app's demo mode: real Steam games with their public store data and cover art, shown for illustration only, owned by an invented player (the account, play time, collections and notes are made up). Buy and Hold is not affiliated with Valve or the games' publishers; the trademarks and art belong to their owners.*

## What it does

Buy and Hold reads your Steam collections and play time from the Steam folder on your computer, fills in ratings, release dates, tags, prices and other columns from the Steam store and Web API, and shows the whole library in one table, or as cards. You can:

- sort by several columns at once (Shift+click a column header to add a level) and filter by name, tags, play state, features, languages, ratings, hours, friends who own a game too and more;
- see your collections, dynamic ones included, the whole library and the wishlist, with its prices and discounts;
- set a target price for a game on the wishlist: the app marks the games that have reached it, lists them alone if you like, and says how many are new since the last start;
- open a game's details: every column, its achievements and how rare they are, its developer's latest announcements, its DLC with those you are known to have marked, its hours over the last year and the prices recorded;
- choose which columns the table shows, and in what order;
- keep your own notes and tags per game (status, rating, remark, and tags you name yourself), score the library with weights you choose, and save views;
- keep the day you finished a game: the app fills it in when you set the status to finished, and you can enter it yourself for games from years ago. It has a column, hidden at first, and a filter, and the statistics list the games finished in a period, such as a calendar year;
- see how many achievements you unlocked in a period and in which games, also in years from before you had the app: Steam keeps the dates. Only games whose achievements the app knows are counted;
- line up the games to play next in a queue, in your own order: add a game from its menu or its details, and move it up, down or to the top. A game you finish or abandon leaves the queue. The queue has a column, hidden at first, and a filter;
- undo your last changes to notes, tags, target prices and the queue, also one made to many games at once (until the app closes);
- follow your play time over time: the app records it every day it runs.

It never changes anything in Steam: Steam's files are only read, and your collections stay as they are.

The interface is in English, Traditional Chinese, Japanese, German and Korean. The Japanese, German and Korean translations have not been checked by native speakers yet: corrections are welcome, in an issue or a pull request.

Not affiliated with Valve. Steam is a trademark of Valve Corporation.

## Install

You need 64-bit Windows 10 or 11. Download the `…_x64-setup.exe` file of the latest release from [Releases](https://github.com/edwardlee23/buy-and-hold/releases) and run it. It installs for your account only, into `%LOCALAPPDATA%\Buy and Hold`, and needs no administrator rights. WebView2 is part of Windows 11; where it is missing, the installer downloads it.

The installer is not code-signed, so Windows SmartScreen may stop it with "Windows protected your PC". Check that you downloaded it from this repository's Releases page, then choose "More info" and "Run anyway".

A Steam Web API key is optional. Without one the app shows your collections, your wishlist and what it can read on your computer; with one it can also list your whole library, work out dynamic collections, fetch friends' libraries for them, and show only the games that friends you choose own too. Get a key at [steamcommunity.com/dev/apikey](https://steamcommunity.com/dev/apikey) and enter it under "API key…". It is kept only in the Windows Credential Manager.

### Linux and macOS (experimental)

[Releases](https://github.com/edwardlee23/buy-and-hold/releases) after 1.5.0 also have files for Linux and macOS. Both are experimental: they have hardly been tried and may not work. If something is broken, please [open an issue](https://github.com/edwardlee23/buy-and-hold/issues).

- **Linux** (x86-64): download the `.AppImage` file, make it executable with `chmod +x` and start it. If it says that it needs FUSE, see [AppImage's help](https://docs.appimage.org/user-guide/troubleshooting/fuse.html). So far it has only been tried on Ubuntu 22.04 under WSL, not on a regular Linux desktop or a Steam Deck. The command-line tool `bnh` is a file of its own.
- **macOS** (14 or later): download the `.app.tar.gz` file for your processor (`aarch64` for Apple silicon, `x64` for Intel) and unpack it. It is built and tested only by automated checks: nobody has tried it on a Mac yet. Apple has not notarized it, so macOS blocks it the first time. If you trust it, allow it under System Settings > Privacy & Security with "Open Anyway"; [Apple explains the steps and the risk](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unknown-developer-mh40616/mac).

The app updates itself as on Windows; only `bnh` for Linux has to be downloaded again. Your data is in `~/.local/share/buy-and-hold` on Linux and in `~/Library/Application Support/buy-and-hold` on macOS. The API key is in the system keyring (Secret Service) or in the login keychain; on Linux without a keyring the app forgets it when it closes.

## Updates and network connections

The app looks for a new version by downloading `latest.json` from this repository's GitHub Releases, at most once a day; you can turn this off in "Settings…" and check by hand instead. The request carries nothing about you or your library: no SteamID, key or collection. An update is installed only when you choose to, and only after its signature is checked.

Besides that, the app connects only to Steam:

- `store.steampowered.com` and `api.steampowered.com` for store data, ratings, tags, prices, the number of players in each game, how many players have each achievement of a game you open, which DLC it has and their names, the developers' announcements (of a game you open, and of games whose last update is not in Steam's local data) and your wishlist and, with a key, your owned games, achievements, the libraries of the friends you choose in the "Friends" filter or that a dynamic collection names, and, only when you open that filter, your friend list with the friends' names. The requests for your own lists carry your SteamID, those about friends carry theirs, and those that need the key carry it, as the Web API asks;
- Steam's image servers for covers that are not already in Steam's own cache on your computer.

It sends at most one request per second to each of them, keeps what it fetched in a cache and asks again only once an entry has expired. There is no telemetry.

## Command line

`bnh.exe` is installed next to the app. It lists your library the way the app shows it, from what the app keeps: it opens the data read-only, never goes online and never changes anything, so it also works while the app is open. Open the app once before you use it.

```
bnh list                                  # as the app shows it now
bnh list --view Backlog --tag Indie --limit 10
bnh list --my-tag "short evenings"        # a tag of your own
bnh list --at-target                      # wishlist games at your target price
bnh list --queue                          # the games in your queue, in its order
bnh list --wishlist --sort discount --csv --out wishlist.csv
bnh show 620                              # one game: data, note, price records
bnh stats --period year
bnh stats --period 2026                   # a calendar year
bnh export --out backup.json              # the same backup file as the app makes
bnh accounts
```

Each option of `list` replaces only its own part of what the app shows. `--json` and `--csv` have English field names in every language; `bnh --help` lists every option. The exit code is 0 when it worked, 1 when it failed and 2 for wrong usage.

With `--out`, bnh writes the output to a new file itself, in UTF-8. Use it instead of `>`: Windows PowerShell converts what a program sends to `>`, which damages names in Chinese, Japanese or Korean.

Text values (game names, tags) follow the language, as in the app. A script should give `--lang`, for example `bnh list --json --lang en`, so that its output stays the same when the app's language changes.

### Running bnh from any folder

The installer does not change your `PATH`. To run `bnh` from any folder, add the app's folder, by default `%LOCALAPPDATA%\Buy and Hold`, to the `Path` of your account:

1. Open the Start menu and search for "Edit environment variables for your account".
2. Under "User variables", select `Path` and choose "Edit". In the window that opens, choose "New", type `%LOCALAPPDATA%\Buy and Hold` and choose "OK".
   If there is no `Path` under "User variables", choose "New" there instead, enter `Path` as the name and `%LOCALAPPDATA%\Buy and Hold` as the value, and choose "OK".
3. Choose "OK" to close the window, then open a new terminal.

The same in PowerShell, which keeps entries such as `%USERPROFILE%\...` as they are and adds nothing when the folder is already there:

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

Programs started after that see the change once you sign out and in again; the dialog above takes effect at once for new terminals.

## Where your data lives

- The Steam Web API key is in the Windows Credential Manager, under `steam-web-api-key.buy-and-hold`. You can delete it in "API key…".
- Everything else is in `%LOCALAPPDATA%\buy-and-hold\data\`:
  - `cache.sqlite` and `thumbs\` are a cache: delete them and the app fetches them again.
  - `notes.sqlite` holds the notes you wrote (status, finish date, rating, remark), your own tags, your target prices and your queue. **Do not delete it with the cache**: it cannot be fetched again.
  - `history.sqlite` holds the daily play time and the prices recorded for your wishlist. Past days cannot be fetched again either, so **do not delete it with the cache** either.
  - `computer-id` holds a random number that says which play time records in a backup are from this computer. It says nothing about you or the computer; leave it where it is when you move the other files.
  - `settings.json` holds the settings and views; without it the app starts with the defaults.
  - `before-restore-<date-time>.json` is the copy of your data saved before each restore; delete it yourself once you no longer need it.
  - `backups\` holds the backups that the app makes by itself (see below).
- WebView2's files are in `%LOCALAPPDATA%\buy-and-hold\webview\` and can be deleted.
- Uninstalling the app leaves all of this in place.

### Backup and restore

"Backup…" saves the notes, your own tags, the target prices, the queue, the play time and price records of every account, the settings and the views in one file. The file has no API key, but it has the Steam account IDs, those of the friends you chose in the filter included, and every remark you wrote: do not share it publicly. Do not copy the `.sqlite` files while the app runs, as data written a moment ago could be missing.

The app also makes such a backup by itself, at most one a day and only when something changed, in `%LOCALAPPDATA%\buy-and-hold\data\backups\`. It keeps the newest of each of the last 7 days and of each of the last 12 months that have one, and also the largest one, and deletes the others. "Backup…" lists them under "Automatic backup": pick a date, then "Check file". You can turn this off in "Settings…". These backups are on the same disk as your data, so also make one by hand from time to time and keep it somewhere else.

To restore, choose "Check file" to see what the backup holds, then "Restore":

- Notes and records are merged: none of those on this computer is deleted. For a game with a note or a target price on both sides the newer one is kept, and your own tags of both sides are kept. A note, tag or target price you deleted comes back if the backup has it. Of the queues of an account, the newer one replaces the whole other one. If the queue on this computer is kept, the games that the restore makes finished or abandoned still leave it.
- Play time from another computer is kept apart from this computer's: the difference between their totals does not count as played.
- The settings and views are replaced by those in the backup.

To go back to how it was before a restore:

1. Close the app.
2. Move `notes.sqlite`, `history.sqlite` (with their `-wal` and `-shm` files) and `settings.json` out of the data folder; keep them for now.
3. Open the app and restore the `before-restore-<date-time>.json` saved at the time.

## Development

These are the steps on Windows; [AGENTS.md](AGENTS.md) says what differs on Linux and macOS. You need:

- Rust 1.96 or later (MSVC toolchain)
- Node.js 24.2 or later
- WebView2 (included in Windows 11)

```
npm ci
npm run tauri dev      # run the app; frontend changes reload at once
npm run installer      # build an installer locally into target\release\bundle\nsis\
npm run check          # every check CI runs on Windows
```

The app never writes to the Steam folder. Your Steam Web API key is stored only in the Windows Credential Manager.

The GIF above comes from the demo mode, a build with an invented player's Steam folder, play time and notes for real Steam games, that uses no network, no Credential Manager and none of your data, and opens no links. It is never part of the installer. The games' public store facts are in `demo/library.json` (`node demo/fetch-store.mjs` refreshes them from the Steam store). The recorder downloads the cover art from Steam's image server before it starts the demo; without it the demo draws its own covers. To record the GIFs of all five READMEs again after the interface changes (this needs `ffmpeg`):

```
npm run demo                                                     # build the demo app
npm run demo:record -- --lang en --work <an empty folder>        # docs/demo.en.gif
npm run demo:record -- --lang zh-TW --work <an empty folder>     # docs/demo.zh-TW.gif
npm run demo:record -- --lang ja --work <an empty folder>        # docs/demo.ja.gif
npm run demo:record -- --lang de --work <an empty folder>        # docs/demo.de.gif
npm run demo:record -- --lang ko --work <an empty folder>        # docs/demo.ko.gif
# the work folders must be outside the repository: the downloaded covers are not ours to commit
```

See [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request, and [AGENTS.md](AGENTS.md) for the rules and the repository layout.

## License

[MIT](LICENSE)
