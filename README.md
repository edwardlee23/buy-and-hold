<p align="center">
  <img src="assets/icon-256.png" width="128" alt="Buy and Hold app icon">
</p>

# Buy and Hold

[![CI](https://github.com/edwardlee23/buy-and-hold/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/edwardlee23/buy-and-hold/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Sort, filter and annotate your Steam library. Read-only Windows desktop app and CLI.

Not affiliated with Valve. Steam is a trademark of Valve Corporation.

## Status

Work in progress: there is no release yet. The interface is in English, Traditional Chinese, Japanese, German and Korean.

## Command line

`bnh.exe` is installed next to the app. It lists your library the way the app shows it, from what the app keeps: it opens the data read-only, never goes online and never changes anything, so it also works while the app is open. Open the app once before you use it.

```
bnh list                                  # as the app shows it now
bnh list --view Backlog --tag Indie --limit 10
bnh list --wishlist --sort discount --csv > wishlist.csv
bnh show 620                              # one game: data, note, price records
bnh stats --period year
bnh export --out backup.json              # the same backup file as the app makes
bnh accounts
```

Each option of `list` replaces only its own part of what the app shows. `--json` and `--csv` have English field names in every language; `bnh --help` lists every option. The exit code is 0 when it worked, 1 when it failed and 2 for wrong usage.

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

## Development

Windows only. You need:

- Rust 1.96 or later (MSVC toolchain)
- Node.js 24 or later
- WebView2 (included in Windows 11)

```
npm ci
npm run tauri dev      # run the app; frontend changes reload at once
npm run installer      # build the installer into target\release\bundle\nsis\
npm run check          # every check CI runs
```

The app never writes to the Steam folder. Your Steam Web API key is stored only in the Windows Credential Manager.

To look for a new version, the app downloads `latest.json` from this repository's GitHub Releases, at most once a day (you can turn this off in Settings). The request carries nothing about you or your library: no SteamID, key or collection. An update is installed only when you choose to, and only after its signature is checked.

See [CONTRIBUTING.md](CONTRIBUTING.md) before opening a pull request, and [AGENTS.md](AGENTS.md) for the rules and the repository layout.

## License

[MIT](LICENSE)
