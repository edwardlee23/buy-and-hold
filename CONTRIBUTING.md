# Contributing

Pull requests are welcome. For anything larger than a small fix, open an issue first so we can agree on the approach.

## Build and test

Windows only. See [README.md](README.md#development) for what to install, then:

```
npm ci
npm run check
```

`npm run check` is what CI runs, and a pull request needs it to pass. If you change the rules in `src/`, also run `npm run check:mutants` (see [AGENTS.md](AGENTS.md)).

## Rules

- Never write to the Steam folder, and never put an API key in a file, a log or an error message.
- Test data must be made up. No real SteamID, account name, collection, note, email address or local path may appear in code, commits, issues or pull requests. `npm run check:privacy` catches the common cases.
- Write new files and commit messages in English. Commits follow [Conventional Commits](https://www.conventionalcommits.org/).
- Pull requests are squash merged.
