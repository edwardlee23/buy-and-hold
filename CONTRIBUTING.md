# Contributing

Pull requests are welcome. For anything larger than a small fix, open an issue first so we can agree on the approach.

## Build and test

These are the steps on Windows; [AGENTS.md](AGENTS.md) says what differs on Linux and macOS. See [README.md](README.md#development) for what to install, then:

```
npm ci
npm run check
```

`npm run check` is what CI runs on Windows, and a pull request needs it to pass. CI also builds the app and runs the Rust tests on Linux, which must pass too, and on macOS as an experiment, which need not pass. Releases have files for both, as experimental (see [AGENTS.md](AGENTS.md)). It includes `npm run check:privacy` and `npm run check:cjk`, which you can also run on their own. If you change the rules in `src/`, also run `npm run check:mutants` (see [AGENTS.md](AGENTS.md)).

## Rules

- Never write to the Steam folder, and never put an API key in a file, a log or an error message.
- Test data must be made up. No real SteamID, account name, collection, note, email address or local path may appear in code, commits, issues or pull requests. `npm run check:privacy` catches the common cases.
- Write code, comments, tests, documents and commit messages in English. Interface texts go into `locales/`, in all five languages.
- Chinese, Japanese and Korean text (including full-width punctuation) may appear only in `locales/zh-TW.json`, `locales/ja.json`, `locales/ko.json`, `README.zh-TW.md`, `README.ja.md`, `README.ko.md`, `demo/library.json` and `tests/fixtures/`. Anywhere else a line may hold it only when it ends with a comment `cjk-ok: <reason>` that says why, for example a test of a Chinese date format; a marker without a reason is reported too. `npm run check:cjk` enforces this.
- The README is in five languages (`README.md`, `README.zh-TW.md`, `README.ja.md`, `README.de.md`, `README.ko.md`): a change to one goes into all five. `npm run check:readmes` checks that their headings, code blocks, inline code and links match.
- Commits follow [Conventional Commits](https://www.conventionalcommits.org/).
- Pull requests are squash merged.
