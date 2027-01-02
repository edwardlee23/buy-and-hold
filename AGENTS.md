# AGENTS.md

Buy and Hold: a read-only Windows desktop app (Rust, Tauri 2, React). It reads the local Steam collections and play data, then fills in ratings, release dates, tags and other columns from the Steam store and Web API, so the user can sort and filter the library in one table by several columns. The app only reads what is not its own and never changes the user's Steam collections; apart from its own data and the exports the user asks for, the only file it writes is a game's desktop shortcut (see [Rules](#rules)).

## Commands

- Install dependencies: `npm ci`
- Run: `npm run tauri dev`
- Installer: `npm run installer` (into `target\release\bundle\nsis\`), without the update files. `npm run tauri build` also signs them, and fails without the signing key in `TAURI_SIGNING_PRIVATE_KEY`; only the release workflow has it
- Full local check (required before a merge): `npm run check` (the privacy check, the CJK text check, the comparison of the READMEs (`npm run check:readmes`), the release script's tests (`npm run check:release`), the comparison of the locked Tauri versions (`npm run check:tauri`), the demo scripts' lint and tests (`npm run check:demo`), then front-end lint, types, build and tests, then `cargo fmt`, `clippy` without and with the `demo` feature, `cargo test`, and the demo's own tests with `cargo test --lib --features demo demo::`)
- Privacy check only: `npm run check:privacy`. It scans every file git tracks, and their paths, for local paths, email addresses, SteamID64s and strings that look like API keys, and lists `file:line` with the rule name (a file whose path itself has a hit is listed by its number only). A new file must be `git add`ed before it is scanned
- CJK text check only: `npm run check:cjk` (its tests, then `node scripts/check-cjk.mjs`). It scans every tracked file for Chinese characters, kana, hangul and full-width punctuation, and lists `file:line: rule`. Only `locales/zh-TW.json`, `locales/ja.json`, `locales/ko.json`, `README.zh-TW.md`, `README.ja.md`, `README.ko.md`, `demo/library.json` and `tests/fixtures/` may hold such text as a whole; elsewhere a line may hold it only when it ends with a comment `cjk-ok: <reason>` (an empty reason is a hit of its own). `node scripts/check-cjk.mjs <path>...` scans only the files or folders given. A new file must be `git add`ed before it is scanned
- Mutation testing: when you change the rules in `src/`, run `npm run check:mutants` before opening a pull request (it is not part of `npm run check`). It breaks each piece of code that differs from `origin/main`, one at a time; when the exit code is not 0, look at the listed places: MISSED means no test catches it, TIMEOUT usually means the broken code does not stop, and counts as caught once you have confirmed it is an endless loop. Run `git fetch` first, and `git add` new files first. Install the tool with `cargo install --locked cargo-mutants`
- Mutation testing of a whole module: `cargo mutants -j 2 -f src/model.rs`. Each job is a Rust build of its own, and more than two at once make the computer too slow to use beside them. Add tests for what is missed; exclude a mutant in `.cargo/mutants.toml`, with the reason written down, only when the changed code behaves the same (an equivalent mutant)
- Rust tests only: `cargo test --lib` (no front end needed; the executable embeds `web/dist`, so run `npm run build` first). The demo's tests need the feature: `cargo test --lib --features demo demo::`. The mutation tests build with the feature (`.cargo/mutants.toml`)
- Demo mode and the README GIFs: `npm run demo` builds `target\demo\debug\buy-and-hold.exe` with the `demo` feature, in a target folder of its own so it is never mixed up with the normal build: an invented player's Steam folder, play time and notes for real Steam games, with their public store facts (`src/demo.rs`, `demo/library.json`; `node demo/fetch-store.mjs` refreshes the facts, in every language of the app, from the store's appdetails, the reviews, user tags and Steam Deck compatibility from GetItems, the players at that moment from GetNumberOfCurrentPlayers, the achievements of the one game that shows them from GetGameAchievements, the titles, dates and addresses of the developers' latest news from GetNewsForApp, which also give the last update, the DLC of each game from GetDLCForAppsSolr and their names from GetItems, and the tag names from GetTagList, throttled, no key) written to a new folder in `%TEMP%` at every start (folders of runs that have ended are removed), the key in memory, no network, no single-instance check, and "Open in Steam", "Open in browser", Steam's game actions (play, install, its pages and the rest) and opening the install folder do nothing. `npm run demo:record -- --lang en --work <empty folder outside the repository>` (and `--lang` `zh-TW`, `ja`, `de` and `ko`, one run at a time) first downloads the games' header images from Steam's image server into `<work>\covers` (one request per second; the demo copies them as its covers through `BUY_AND_HOLD_DEMO_COVERS` and draws a cover for any game without one), then records `docs/demo.<lang>.gif` through WebView2's DevTools protocol (needs `ffmpeg`); no cover image is committed; it stops unless the page is the app's and the only account is the demo's. Look at the frames before committing. Never launch the normal build to record. The installer and the release never use the feature

- macOS is experimental (issue #133): the app is built and tested there only by CI, in the jobs `check-macos-arm64` and `check-macos-intel`, which are not required checks. No one has ever tried it on a Mac, and nothing may say that it is supported. A release has its files when its builds succeed (see [Releases](#releases)). The READMEs call it experimental. The jobs run the clippy and test commands of `check-linux` (without `process_list`, as there is none) and `npm run installer`, which makes the `.app` and the `.dmg` in `target/release/bundle/`, signed without a certificate (`"-"` in `tauri.macos.conf.json`, which is merged like the one for Linux; on Intel `build.rs` has the linker sign `bnh` too, as Apple's linker does by itself only for Apple silicon). From another system only the types can be checked, with `cargo clippy --target aarch64-apple-darwin`; nothing is linked, so `CC_aarch64_apple_darwin`, `AR_aarch64_apple_darwin` and `SDKROOT` can name stand-ins that do nothing. For a manual run point `HOME` at an empty folder; which keychain is used then was not tried
- The app, the library and `bnh` also build and are tested on Linux (issue #133). Every release has files for it (see [Releases](#releases)), and the READMEs call it experimental: it was tried only under WSL, never on a real Linux desktop or a Steam Deck. CI's `check-linux` runs what works there: `npm run build`, `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` (also with `--features demo`), `cargo test`, `cargo test --lib --features demo -- demo:: process_list`, `npm run tauri -- build --debug --no-bundle`, and a check that `target/debug/bnh` needs no WebKitGTK. It needs the packages that `.github/workflows/ci.yml` installs, and a user other than root (tests take away permissions). `npm run installer` makes the AppImage there, in `target/release/bundle/appimage/`, without the update files; what differs from Windows in the Tauri settings is in `tauri.linux.conf.json`, which is merged over `tauri.conf.json` (a list replaces the whole list). The bundler downloads its tools for it: from Tauri's releases, and without a fixed version from those of linuxdeploy and AppImage, so CI does not build it that way. A release is bundled with `scripts/bundle-appimage.sh` instead, after `npm run tauri -- build --no-bundle`: it fetches tools of fixed versions, checks their SHA-256 sums, and runs the bundler without a network. `bash scripts/bundle-appimage.sh --config '{"bundle":{"createUpdaterArtifacts":false}}'` does the same by hand. A new version of `@tauri-apps/cli` may want other tools, so the workflow `.github/workflows/appimage.yml` does this, without the signing key, for pull requests that change the script, a lock file, a `tauri*.conf.json` or the release workflow (or itself), and when started by hand. It is not a required check, and Dependabot's updates merge without waiting for it: look at its result before a release. For a manual run point `XDG_DATA_HOME` at an empty folder, and `DBUS_SESSION_BUS_ADDRESS` at a path that does not exist (`unix:path=/nonexistent`), so the real keyring is not used: the app and `bnh` read the key when they start, and a locked keyring shows its prompt. The app does not wait for the answer; `bnh` waits for 5 seconds at most. The mutation tests run on one system: for `src/system/linux.rs` and `src/system/unix.rs` run `cargo mutants --no-config --features demo -C=--lib -j 2 -f src/system/linux.rs -f src/system/unix.rs` on Linux (the configuration leaves both out, and `src/system/macos.rs`)

cargo is usually in `%USERPROFILE%\.cargo\bin\cargo.exe` and may not be on PATH: use the full path, and add that folder to PATH before running npm scripts.

## Never

- Write into the Steam folder (temporary files and lock files included); Steam files are only ever read, read-only. On Linux there can be several (`steam_folders` in `src/system/unix.rs`): the rule covers all of them, not only the one in use.
- Put the API key in any file, log or error message; the key is stored only in the Windows Credential Manager, on Linux in the Secret Service (GNOME Keyring, KWallet), on macOS in the login keychain. Without a Secret Service it stays in memory until the app closes, and the app says so.
- Overwrite or delete a file on the desktop, or write any file there other than a game's shortcut.
- Force a refetch of everything at once; while a cache entry has not expired, do not query it again.
- Delete or overwrite the update signing key secrets (see [Releases](#releases)): there is no backup.

## Rules

- Commit messages, code, comments, tests and documents are in English; commits follow Conventional Commits. Interface texts live in `locales/`, one JSON file per language (en, zh-TW, ja, de, ko): a new text goes into all five. The README is in the same five languages: a change to one goes into all five, and an interface text quoted there reads as in `locales/`. Chinese, Japanese and Korean text appears only where `npm run check:cjk` allows it.
- The app's own data lives in `%LOCALAPPDATA%\buy-and-hold\data\` (`cache.sqlite`, `thumbs\`, `settings.json`, `notes.sqlite`, `history.sqlite`, `computer-id`, `backups\`). `notes.sqlite` holds the user's personal notes, own tags, target prices and play queue and `history.sqlite` the play time and price records built up over time: neither can be fetched again, neither is a cache, and neither may be treated as data that can be deleted. An older version of the app may open a newer `notes.sqlite`, and `bnh` one that was not updated yet: a new column is nullable, is added in one transaction when the app opens the file, and is never written by `bnh`. WebView2's files are in `webview\` next to it. Only `AppEnv` in `src/env.rs` decides these locations; for manual testing set the environment variable `LOCALAPPDATA` to a temporary folder (an absolute path), so the real data is not used (the API key is still in the Credential Manager). On Linux the folder is `$XDG_DATA_HOME/buy-and-hold` (by default `~/.local/share/buy-and-hold`), on macOS `~/Library/Application Support/buy-and-hold`, created with mode 0700; there the web view keeps its files where macOS puts them, not in `webview`.
- The app makes a backup by itself, at most one a day, in `backups\` in its data folder (`src/app/automatic_backup.rs`, the `backup.automatic` setting, on by default). These files may be the only copy of the notes and records after a damaged database or a mistake. The app deletes only what is older than the newest of each of the last 7 days and 12 months that have one, never the largest one up to today (after a damaged database it may be the last full one) nor one whose size cannot be read, only files with exactly the name it gives them, only in that folder, and only after a new backup was written that can be restored; when anything could not be read, nothing is written or deleted. The demo and `bnh` make none.
- An open file can be renamed and deleted on Linux and macOS, while the program that has it open goes on writing to it. So there a reader never deletes a `-wal` or `-shm` file (`Leftovers` in `src/userdb.rs`; `bnh` leaves an empty `-wal` and a `-shm` behind, which the app removes when it closes), and a damaged database is only set aside (the cache: deleted) by the process that has the lock of the data folder (`data/lock`, `lock_data` in `src/system/unix.rs`). Windows refuses both for a database in use, and has no lock file.
- The app may write one file outside its own data folder without the user choosing the place: a game's desktop shortcut, only when the user picks that action (`src/app/shortcut.rs`), which macOS does not offer. It asks the system for the desktop folder, uses the next free name (" (2)"), writes nothing when the desktop is inside a Steam folder, and says where it wrote. Tests write it only in a temporary folder, and the demo writes none. (Notes and backups are exported to a path the user gives.)
- What an action opens or writes for the user (`src/app/handoff.rs`) runs on a thread of its own without the App lock: it can block for long. The program waits for it a short time before it ends or installs an update.
- The version number is written only in `Cargo.toml`; `package.json` and `tauri.conf.json` do not have one.
- Throttling: at most 1 request per second per host, and 1 per 1.5 seconds to store.steampowered.com; on HTTP 429 (or a 403 from the store, or `null` from appdetails) that host pauses for 60 seconds.
- Steam data follows the interface language: a worker job carries its language, and a reply is stored under the language of its request. When a language has no data, the others stand in (`Lang::fallbacks`: the current language, English, Traditional Chinese, then the rest). Traditional Chinese cache keys and thumbnail file names have no suffix and must not be changed, so old data stays readable. The store region does not depend on the language: GetItems is asked for Taiwan first, and once more in the user's region (`Source::RegionItems`, a cache key of its own) only for a game that Taiwan's store does not have. DLC lists are Taiwan's.
- Play time from Steam's local file belongs to the computer that read it: each installation has a random id (in `history.sqlite`, with a copy in `computer-id`), backups carry it, and what another computer read stays in tables of its own (`src/history.rs`). The difference between the totals of two computers is never time played. A restore never takes over an id.
- Friends are other people. The app asks Steam who they are only when the user opens the menu of the filter by friends, and for the library only of a friend picked there (at most 20) or named by a dynamic collection. The cache keeps their account ids and names, and the app ids of a library, never Steam's replies, which tell more; no error, log or output of `bnh` has a name or id of a friend, with one exception: a backup, also that of `bnh export`, holds the account ids of the friends chosen in the filter. A new or deleted API key drops names, list and libraries. A refused friend list (HTTP 401) is usually one that is not public: it is never reported as a wrong key. A library that is not known never counts as one without games: the filter leaves it out and says so.
- Prices follow the store region (`src/region.rs`, the `region` setting, taken from the Windows region on a new install): a worker price job carries its region, and a reply is stored under the region of its request. The Taiwan cache key `price` has no suffix. Price records, backups and the price cap all record the region, are compared only within one region, and are never converted between currencies; data from before regions existed counts as Taiwan. Price text (symbol, its position, decimals, thousands separator) depends only on the region, never on the interface language.
- When sorting, missing values always go last (ascending or descending).
- The rules (sorting, filtering, column texts, whether a menu item can be chosen) are all in Rust, in `src/app/`; the front end only shows things and collects input. `src/app/snapshot.rs`, `src/app/action.rs` and `web/src/types.ts` are one contract and change together.
- The key store on Linux and macOS may wait for the user to unlock it, or never answer, so it is never called with the App lock held or before the window shows: the first read is on a thread of its own and is taken when it comes, unless a key was saved or deleted meanwhile, and a change (`KeyChange` in `src/app/key.rs`) is run by the shell without the lock. On Windows the key is read at the start.
- The API key never goes back to the front end, only whether one is set. A new command needs `build.rs`, `src/shell/mod.rs`, `capabilities/main.json` and `web/src/api.ts` changed together; a test in `src/shell/mod.rs` compares them.
- Parsing and sorting are pure functions, unit tested with invented sample data; samples must not contain a real SteamID, accountid or collection name.

## Merging and dependency updates

This is a public repository: what is pushed cannot be taken back, and commits, issues and pull requests must not contain personal data. A pull request must pass CI's `check` (`npm run check` on Windows) and `check-linux` (see [Commands](#commands)) before it merges, and is always squash merged. Dependabot's minor and patch updates merge automatically once CI passes; major updates are handled by a person. A new minor version of Tauri comes as two pull requests (cargo and npm) that both fail `npm run check:tauri`: a person puts both updates in one.

## Releases

Applies from v1.0.0. The signing key exists: its public key is in `tauri.conf.json`, the private key and its password are secrets of the `release` environment. A build whose `tauri.conf.json` holds the placeholder public key `UPDATE-SIGNING-KEY-NOT-SET-YET` never checks for updates, and the workflow refuses to build it.

- Pushing a `v*` tag starts the release workflow. The tag must be annotated: its message is the release notes, shown in the app's update bar. It checks that the tag matches the version in `Cargo.toml` (npm and the Tauri configuration have no version of their own), builds without the signing key on every system, signs all files in a job of its own, writes `latest.json` with `scripts/latest-json.mjs` in the last job, and puts them in a **draft** release; a tag with `-` (such as `-rc.1`) is a prerelease. Publishing the draft is a step of its own, by hand, and only then do users get the update. Check its files first; an agent may then publish it without asking, and reports it (the owner's decision, 2026-12-27).
- The builds: Windows (after `npm run check`), Linux (after `cargo test`; the AppImage, and `bnh` as a file of its own, which has no signature and does not update itself), and macOS for Apple and Intel processors (the `.app` with `bnh` inside, packed as `.app.tar.gz`; no `.dmg`). A stable release has the same files as a prerelease, since the one after 1.5.0: the owner decided to publish Linux and macOS as experimental before anybody had tried them on a real computer, so the release notes say so too and ask for reports. The names of the files are in `FILES` in `scripts/latest-json.mjs`. Windows and Linux are required; when a macOS build fails, the workflow still drafts the release without it, and its `latest.json` then has no entry for that system, which the app there takes for no update. Do not publish such a draft: find out why the build failed first. When it was the runner, delete the draft and run that job again (`gh run rerun --job <id>`, which also runs the jobs after it); when it was the code, fix it and release the next version. Only the owner may decide to publish without the macOS files, for example for an urgent fix on Windows.
- `latest.json` is written only when every signature verifies against the public key in `tauri.conf.json` and was made for the tag's version: the app reads the whole file before it looks for its own system, so one bad entry would stop the updates of all.
- A build runs the code of others (dependencies, the bundler's tools), so it must not decide anything but its own files. The jobs `sign` and `publish` run only what is in the repository and the locked Tauri CLI, restore no cache, fetch each upload by the id that its job reports, into a folder outside the checkout, and stop when it holds anything but the files that job is there for (`take`). `publish` reads the notes from the tag again. Keep it so when a job is added.
- The app updates itself with `tauri-plugin-updater` from `releases/latest/download/latest.json` on GitHub Releases, the only endpoint, written only in `tauri.conf.json`. A prerelease never becomes `releases/latest`. The front end can only ask to check and to install the version found, never pass a URL; the plugin's own commands are not granted to it. On Linux it checks only when it runs as an AppImage, whose file is what an update replaces, on macOS only from inside an `.app`; on both it starts itself again afterwards. A release without a file for the system counts as no update.
- Before the first public release, and before the first one for another system, an update is tried for real between two test versions: `v1.0.0-rc.1` and `v1.0.0-rc.2` (or those of the coming version) are published as public prereleases with the real workflow and key. A build of a tag that ends in `-rc.1` looks for its update in the `latest.json` of the same version's `-rc.2` first, and in the usual place while there is none (`config` in `scripts/latest-json.mjs`, on every system). Check that the version, notes, settings and records are right, and test a signature mismatch and an interrupted download.

### The update signing key has no backup

- The private key and its password are generated by a script and stored straight into GitHub Actions secrets without being shown; the local temporary files are deleted once signing is confirmed to work.
- The secrets are in a `release` environment that only `v*` tags may use, and only the step `Sign` of the release workflow gets them, in a job that builds nothing.
- **There is no backup. Never delete or overwrite these two secrets.** If they are lost, a new key must be generated, and every user who has the app installed must reinstall it by hand once (their data is not affected).

## Repository layout

```
package.json               Front-end dependencies and the check scripts (npm run check)
package-lock.json          Locked npm dependencies (npm ci)
Cargo.toml                 Rust crate; the only place the version number is written
Cargo.lock                 Locked Rust dependencies
tsconfig.json              TypeScript settings
vite.config.ts             Front-end build and test settings
biome.json                 Front-end format and lint settings
.editorconfig              Editor settings
.gitattributes             Line endings (LF)
.gitignore                 Files git ignores
tauri.conf.json            Tauri settings: window security policy (CSP), installer
tauri.linux.conf.json      What is different on Linux: AppImage instead of the installer, and its icon
tauri.macos.conf.json      What is different on macOS: .app and .dmg, their icon, the oldest version, signing without a certificate
installer/hooks.nsh        Installer hooks: closes a running bnh.exe before an update or uninstall
capabilities/main.json     Permissions the front end gets
.cargo/mutants.toml        Mutation test settings and the excluded equivalent mutants
.github/workflows/ci.yml   CI: runs npm run check on Windows (check), and the build and the Rust tests on Linux (check-linux) and macOS (check-macos-arm64, check-macos-intel)
.github/workflows/appimage.yml  Makes the AppImage without signing it, for pull requests that change what it is made with; not a required check
.github/workflows/dependabot-auto-merge.yml  Merges Dependabot's minor and patch updates automatically
.github/workflows/release.yml  Builds for every system, signs and drafts a release for a v* tag (see Releases)
.github/dependabot.yml     Dependency update schedule (cargo, npm, GitHub Actions)
.github/ISSUE_TEMPLATE/    Issue forms; pull_request_template.md is the pull request template
scripts/check-privacy.mjs  Privacy check; check-privacy.test.mjs is its test
scripts/check-cjk.mjs      CJK text check; check-cjk.test.mjs is its test
scripts/readmes.test.mjs   Checks that the five READMEs have the same headings, code blocks, inline code and links, and that each shows the recording of its language
scripts/tauri-versions.test.mjs  Checks that the locked tauri crate and @tauri-apps/api have the same major and minor version
scripts/latest-json.mjs    Release checks, file names, build settings and latest.json for the release workflow; latest-json.test.mjs is its test
scripts/bundle-appimage.sh Makes the AppImage of a release on Linux with tools of fixed versions and no network
README.md                  Project description; README.zh-TW.md, README.ja.md, README.de.md and README.ko.md are the same in the other languages, kept in step
docs/demo.<lang>.gif       The README's demo recording, one per README in its language (en, zh-TW, ja, de, ko)
demo/library.json          The demo mode's library: real games' public store facts and an invented player, in every language of the app
demo/fetch-store.mjs       Refreshes the store facts in library.json; fetch-store.test.mjs is its test
demo/record.mjs            Records the demo GIFs from the demo build; record.test.mjs is its test
CONTRIBUTING.md            How to contribute
SECURITY.md                How to report a security vulnerability
LICENSE                    MIT license
AGENTS.md                  This file; CLAUDE.md is a symlink to it
build.rs                   Tauri build, exe icon and version, command list, the linker's signature for macOS on Intel
web/index.html             Front-end page
web/src/main.tsx           Front-end entry point
web/src/types.ts           Types in the contract with Rust
web/src/api.ts             Calls the commands
web/src/list.ts            Shared by the table and the cards: visible range, selection, keyboard
web/src/useBackend.ts      Fetches the state again on a changed event
web/src/DateField.tsx      A date being typed, sent once its field is left (the finish date and its filter)
web/src/useDraft.ts        Text being typed, sent once typing stops
web/src/useNoteDraft.ts    Note input; records per field whether it was saved
web/src/useFileJob.ts      The backup window's busy state and result, kept when the window closes
web/src/useTagPick.ts      The state of a tag, Steam's or the user's own, in the filter (included, excluded, not picked)
web/src/MyTags.tsx         The user's own tags: adding to and removing from a game, the window that renames and deletes them
web/src/Target.tsx         The target price of a wishlist game: its field in the details panel and the window from the row menu
web/src/i18n.ts            Front-end texts: t(), reads locales/, same rules as src/i18n.rs
web/src/Columns.tsx        The table's "Columns" menu: which columns are shown, and their order
web/src/Dlc.tsx            A game's DLC in the details panel; reads the list again when Details.dlc says that it changed
web/src/News.tsx           A game's latest news in the details panel; asks for it once per game opened
web/src/SettingsDialog.tsx Settings window (language, store region, update checks)
web/src/UpdateBar.tsx      Update bar: the version found, its notes, download progress; covers the window while installing
web/src/App.tsx            Main screen; every other component has a file of its own
web/src/*.test.ts(x)       Front-end tests, next to what they test
web/src/style.css          Styles
web/src/test/              Fake back end and setup for the front-end tests
src/main.rs                Executable entry point
src/bin/bnh.rs             Entry point of bnh.exe, the command-line tool (installed next to the app)
src/cli/mod.rs             bnh: options, commands and their output; reads the data read-only through App::load_with_saved_account
src/cli/output.rs          bnh output: tables by display width, CSV cells
src/cli/tests.rs           bnh on an invented Steam folder and app data (in the library, so the mutation tests run them)
src/shell/mod.rs           Tauri shell: single instance, window, the thread that notifies the front end, saving on close
src/shell/commands.rs      Commands the front end can call
src/shell/thumb.rs         Thumbnail protocol
src/shell/update.rs        Checks for and installs updates with tauri-plugin-updater
locales/                   Interface texts, one JSON per language (en, zh-TW, ja, de, ko), embedded at build time and shared with the front end
src/demo.rs                Demo mode (only with the demo feature): writes the demo player's Steam folder and app data, the AppEnv that reads them
src/lib.rs                 Module declarations (the library does not depend on Tauri; apart from the shell's start-up tests, all unit tests are here)
src/files.rs               Writes a whole file safely: temporary file, sync, rename (settings, exports, thumbnails)
src/env.rs                 AppEnv: the app's names, data location, Steam folder, where the key is kept and what it may do (Access)
src/i18n.rs                Interface language (Lang, system language, current language) and t! for texts
src/region.rs              Steam store region (Region, the Windows region as the default on a new install): which store the prices come from and how each currency is written
src/model.rs               GameRow, sorting, filtering
src/filter.rs              Extra conditions of the custom filter (installed, features, languages, value thresholds, finish dates) and the libraries of the picked friends
src/score.rs               The "what to play next" score (weighted average with user-set weights)
src/days.rs                Days as the app keeps them: the local day of a moment, when a day begins, the one text form (YYYY-MM-DD), the first day accepted
src/notes.rs               Personal notes (status, the day a game was finished, rating, remark): notes.sqlite access and the columns added to older files, JSON export and import, own tags included
src/my_tags.rs             The user's own tags: names and limits, their table in notes.sqlite, merging, renaming
src/targets.rs             The user's target prices: their table in notes.sqlite (per account, game and store region), merging, which the user was told of
src/queue.rs               The user's play queue: its table in notes.sqlite (one list per account, places from 1), changing its order, merging as a whole
src/undo.rs                What a change of notes, own tags, target prices or the queue replaced (the rows before and after), and writing it back
src/backup.rs              Backup file format and checks (notes, own tags, target prices, play queue, history records and settings of every account; no API key)
src/history.rs             Daily play time, read dates and price records (history.sqlite), statistics per period (a calendar year too) and lowest prices
src/userdb.rs              Opening checks and backups of damaged files for the user databases (shared by notes and records)
src/cache.rs               SQLite cache (a source with texts is kept once per language)
src/secrets.rs             API key storage (Windows Credential Manager, Secret Service on Linux, Keychain on macOS) and its messages
src/settings.rs            Persistent settings, named views (View, switching and managing)
src/system/mod.rs          What the app asks of the operating system itself, one module per system with the same functions
src/system/unix.rs         What Linux and macOS share: finding the Steam that was used last, the private folder for the app's data and its lock, databases in use, running the program that opens things
src/system/windows.rs      Windows: Steam's folder (registry), the folder for the app's data, display language, region, opening addresses and folders, the format of a .url shortcut, deleting a file only when unused, the process list for the demo
src/system/linux.rs        Linux: Steam's folders, language and region from the locale, opening with xdg-open, the format of a .desktop shortcut, the process list for the demo
src/system/macos.rs        macOS (experimental): Steam's folder, language and region from NSLocale, opening with open; no shortcuts and no process list
src/state.rs               State of a data source Source<T> (not read, loading, read, failed with old data, unavailable)
src/update.rs              Update rules: when to check, what the update bar is told, the order of the installation steps
src/thumbs.rs              Thumbnail sources: per-language and shared covers, file names, order of preference
src/tag_names.rs           Steam tag ID to name, one list per language with fallback to other languages
src/worker/mod.rs          Background fetch thread: jobs and events, main loop
src/worker/queue.rs        Queue of appids to process and progress
src/worker/row.rs          Builds one table row from the cache
src/worker/source.rs       URLs, cache checks and reply validation of each source
src/worker/batch.rs        Per-game processing: store data, ratings and prices (GetItems batches)
src/worker/friends.rs      Friends' game libraries
src/worker/friend_list.rs  Who the user's friends are and their names, when the menu of the filter by friends is opened
src/worker/achievements.rs Fills in achievements with the Web API (played games without a local stats file)
src/worker/panel.rs        What the details panel shows of its game from sources without a key (how many players have each achievement, the news, which DLC there is): asked before everything else
src/worker/dlc.rs          Names of the DLC of the game shown in the details panel, in GetItems batches that take turns with the other work
src/worker/players.rs      Number of players in each game now, and the news of games without a last update, in turn and with the lowest priority
src/worker/keyless.rs      One request to such a source, shared by panel.rs and players.rs (dlc.rs shares only the waits and the outage reported once): what the answer means, an outage reported once, and 5 minutes behind all other work after a request without an answer
src/worker/lists.rs        Owned games, tag names, wishlist
src/worker/thumbs.rs       Thumbnail downloads
src/worker/report.rs       Error report throttling, key removal, and retries once the network recovers
src/worker/test_rig.rs     Worker shared by the background fetch tests (fake network, in-memory cache)
src/steam/mod.rs           Module declarations
src/steam/paths.rs         Steam paths, accounts, SteamError, read-only file reads with retry, the parser of the text files with its depth limit
src/steam/collections.rs   Collections (cloud-storage-namespace-1.json)
src/steam/localconfig.rs   Play time and last played time (localconfig.vdf)
src/steam/loader.rs        Thread that reads the Steam files in the background
src/steam/appinfo.rs       App data for dynamic collection conditions, and a list of DLC that may be incomplete: appcache\appinfo.vdf, or since format 42 the shard files appcache\appinfo\appinfo_00.vdf to appinfo_ff.vdf (binary)
src/steam/installed.rs     Installed games and their installed DLC (libraryfolders.vdf, appmanifest_*.acf)
src/steam/achievements.rs  Achievement progress and one game's achievement list (UserGameStats*.bin in appcache\stats, binary)
src/fetch/mod.rs           FetchError exports
src/fetch/http.rs          URLs, throttled HTTP client, key removal
src/fetch/parse.rs         Parsing of external API replies
src/app/mod.rs             App state, background events, change tracking, saving settings
src/app/action.rs          User actions sent by the front end
src/app/snapshot.rs        Screen state and table rows for the front end
src/app/data.rs            Builds the list from the Steam files and the cache
src/app/menus.rs           Menu contents (accounts, collections, views, tags) and count texts
src/app/columns.rs         Table columns, the user's order of them and which can be hidden or moved, sorting by column header
src/app/format.rs          Text format of each table column
src/app/views.rs           Applies view actions to App (rebuilds the list after switching, falls back when a collection is gone)
src/app/players.rs         Which games the number of players now is asked for, and what is shown of it
src/app/dlc.rs             A game's DLC list in the details panel: which there are, their names, and which are known to be owned or installed (never "not owned": no source tells an app that)
src/app/news.rs            A game's news: the list in the details panel, opening an item, and the last update of a game that Steam's local data has none for
src/app/friends.rs         The filter by friends: its menu, their names, which of them have the game in the details panel
src/app/wishlist.rs        Wishlist (fetching, menu state, appids to price, price column)
src/app/thumbs.rs          Thumbnail reads, versions and failure records
src/app/key.rs             Reading, saving and deleting the API key, without waiting for a locked key store; the key in memory where there is no store
src/app/score_options.rs   Score setting presets and the tags that can be added
src/app/automatic_backup.rs  Automatic backups: when one is due, writing it, which old ones are deleted, the list for the backup window
src/app/backup.rs          Backup, the summary before a restore, merging and replacing settings
src/app/notes.rs           Saving notes and own tags, export and import, reloading on account switch
src/app/my_tags.rs         Renaming and deleting an own tag, in the filter and the views too, and the list for the filter menu
src/app/targets.rs         Setting a target price, which games have reached theirs, and which of those are new since the last start
src/app/queue.rs           Changing the play queue, and the places in the rows
src/app/undo.rs            The last changes of notes, own tags, target prices and the queue, for "Undo": how they are named, dropped and taken back, a renamed tag in the filter and the views included
src/app/stats.rs           Contents of the statistics window: the games finished and the achievements unlocked in a period, what is told of a calendar year, and which years can be chosen
src/app/details.rs         Contents of the details panel
src/app/game_actions.rs    Steam's own actions for a game (play, install, uninstall, verify, back up, its pages) as steam:// addresses, its install folder and its desktop shortcut; which ones a game has
src/app/handoff.rs         What an action opens or writes, run by the shell without the App lock, and the message about how it went
src/app/shortcut.rs        The desktop shortcut of a game: a file name Windows allows, never overwriting (the format of the file is in src/system/)
src/app/game_history.rs    The "history" section of the details panel: one game's hours and price changes
src/app/achievements.rs    Achievement list of the details panel (read when the panel opens), its order, rates and rare mark, and completion filled in through the API
src/app/errors.rs          Error list (counts repeats, notes what was left out)
src/app/reader.rs          What bnh reads from App: accounts, the list as the app shows it, one game, statistics
src/app/unread.rs          For bnh: which source each condition, sort level and score weight rests on, and what fails or is said when that source is there but could not be read
src/app/test_app.rs        App for unit tests (no Steam, window or key store), regression tests of the data source states, performance measurements
tests/fixtures/            Sample files
tests/icon.rs              Integration test: .ico and .icns sizes
tests/cli.rs               Integration test: bnh.exe passes on its output and exit code
tests/locales.rs           Integration test: every locale has the same keys and parameters and nothing untranslated; every key the code uses exists and none is extra
assets/make_icon.py        Generates the app icon (uv run assets/make_icon.py)
assets/icon.ico            Multi-size icon (16, 32, 48, 256) for the exe, window and installer
assets/icon.icns           Multi-size icon (32 to 1024) for the app on macOS
assets/icon-256.png        256px icon; icon-16.png is the hand-drawn 16px version
```

## Phase status

Version 1.0.0 is the first release. Further features and fixes go through issues and pull requests.
