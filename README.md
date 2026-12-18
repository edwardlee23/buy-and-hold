<p align="center">
  <img src="assets/icon-256.png" width="128" alt="Buy and Hold app icon">
</p>

# Buy and Hold

[![CI](https://github.com/edwardlee23/buy-and-hold/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/edwardlee23/buy-and-hold/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Sort, filter and annotate your Steam library. Read-only Windows desktop app and CLI.

Not affiliated with Valve. Steam is a trademark of Valve Corporation.

## Status

Work in progress: there is no release yet and the CLI is not written yet. The interface is in English, Traditional Chinese, Japanese, German and Korean.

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
