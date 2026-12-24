// Every Chinese, Japanese or Korean example is built from code points, so this file passes
// the scan it tests.

import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { scanBuffer, scanText } from "./check-cjk.mjs";

const SCRIPT = fileURLToPath(new URL("./check-cjk.mjs", import.meta.url));
const ch = (...points) => String.fromCodePoint(...points);
// "Chinese" in Chinese, "kana" in kana, "Korean" in hangul, and a full-width comma.
const HAN = ch(0x4e2d, 0x6587);
const KANA = ch(0x304b, 0x306a);
const HANGUL = ch(0xd55c, 0xae00);
const COMMA = ch(0xff0c);
const rules = (text, path = "src/a.rs") => scanText(text, path).map((hit) => hit.rule);

test("a hit: each script and full-width punctuation has its own rule", () => {
    assert.deepEqual(rules(`let a = "${HAN}";`), ["chinese"]);
    assert.deepEqual(rules(`// ${KANA}`), ["kana"]);
    assert.deepEqual(rules(`// ${HANGUL}`), ["hangul"]);
    assert.deepEqual(rules(`a${COMMA}b`), ["full-width"]);
    assert.deepEqual(rules(ch(0x3002)), ["full-width"], "an ideographic full stop");
    assert.deepEqual(rules(ch(0x20000)), ["chinese"], "outside the basic plane");
    assert.deepEqual(rules(ch(0xff71)), ["kana"], "half-width katakana");
    for (const [point, rule, name] of [
        [0x2ff0, "chinese", "an ideographic description character"],
        [0x31c0, "chinese", "a CJK stroke"],
        [0x31350, "chinese", "CJK extension H"],
        [0x1b001, "kana", "kana supplement"],
        [0x1b11f, "kana", "kana extended"],
        [0x3220, "full-width", "an enclosed CJK letter"],
        [0x338f, "full-width", "a CJK compatibility unit"],
        [0xfe10, "full-width", "a vertical form"],
        [0xfe41, "full-width", "a CJK compatibility form"],
        [0xfe50, "full-width", "a small form variant"],
    ]) {
        assert.deepEqual(rules(ch(point)), [rule], name);
    }
    assert.deepEqual(rules(ch(0xfe20)), [], "a combining half mark is not CJK");
    assert.deepEqual(rules(`${HAN}${KANA}${HAN}`), ["chinese", "kana"]);
    assert.deepEqual(rules("plain English, caf\u{e9} \u{2014} \u{2018}quotes\u{2019}"), []);
});

test("hits carry the line number and one hit per line and rule", () => {
    assert.deepEqual(scanText(`ok\r\n${HAN}${HAN}\r\nok\n${HANGUL}`, "a.ts"), [
        { line: 2, rule: "chinese" },
        { line: 4, rule: "hangul" },
    ]);
});

test("an allowed line ends with cjk-ok and a reason", () => {
    for (const line of [
        `assert_eq!(s, "${HAN}"); // cjk-ok: zh-TW wording`,
        `expect(x).toBe("${KANA}"); // cjk-ok: ja wording  `,
        `<p>${HANGUL}</p> {/* cjk-ok: ko sample */}`,
        `/* ${COMMA} cjk-ok: full-width sample */`,
        `<!-- ${HAN} cjk-ok: sample -->`,
        `key = "${HAN}" # cjk-ok: toml sample`,
    ]) {
        assert.deepEqual(rules(line), [], line);
    }
    assert.deepEqual(rules(`// cjk-ok: reason\n${HAN}`), ["chinese"], "only its own line");
    assert.deepEqual(
        rules(`${HAN} // cjk-ok: reason ${HAN}`),
        ["chinese"],
        "the reason is scanned",
    );
    assert.deepEqual(rules(`// cjk-ok: ${COMMA}`), ["full-width"], "a reason of CJK alone");
    assert.deepEqual(rules(`let s = "${HAN} cjk-ok: reason";`), ["chinese"], "not in a comment");
});

test("a missing reason is a hit of its own", () => {
    assert.deepEqual(rules(`"${HAN}" // cjk-ok:`), ["chinese", "cjk-ok-without-reason"]);
    assert.deepEqual(rules(`"${HAN}" // cjk-ok:   `), ["chinese", "cjk-ok-without-reason"]);
    assert.deepEqual(rules(`{/* ${HAN} cjk-ok: */}`), ["chinese", "cjk-ok-without-reason"]);
    assert.deepEqual(rules("let a = 1; // cjk-ok:"), ["cjk-ok-without-reason"], "without CJK too");
});

test("whole-file allowed paths hold such text, others do not", () => {
    const text = `${HAN} ${KANA} ${HANGUL}${COMMA}`;
    for (const path of [
        "locales/zh-TW.json",
        "locales/ja.json",
        "locales/ko.json",
        "README.zh-TW.md",
        "README.ja.md",
        "README.ko.md",
        "demo/library.json",
        "tests/fixtures/sample.vdf",
        "tests/fixtures/sub/a.json",
        "tests\\fixtures\\a.json",
    ]) {
        assert.deepEqual(rules(text, path), [], path);
    }
    for (const path of [
        "locales/en.json",
        "locales/de.json",
        "README.md",
        "README.de.md",
        "src/main.rs",
        "web/src/App.tsx",
        "tests/locales.rs",
        "demo/record.mjs",
        "other/tests/fixtures/a.json",
        "x/locales/zh-TW.json",
    ]) {
        assert.deepEqual(rules(text, path), ["chinese", "kana", "hangul", "full-width"], path);
    }
});

test("binary files are skipped", () => {
    const bytes = Buffer.concat([Buffer.from([0x89, 0]), Buffer.from(HAN)]);
    assert.deepEqual(scanBuffer(bytes, "a.png"), []);
    assert.deepEqual(scanBuffer(Buffer.from(HAN), "a.txt"), [{ line: 1, rule: "chinese" }]);
});

test("UTF-16 text is read, in both byte orders", () => {
    const le = Buffer.from(`\u{feff}ok\r\n${HAN}\r\n${KANA}`, "utf16le");
    const want = [
        { line: 2, rule: "chinese" },
        { line: 3, rule: "kana" },
    ];
    assert.deepEqual(scanBuffer(le, "a.txt"), want);
    const be = Buffer.from(le).swap16();
    assert.deepEqual(scanBuffer(be, "a.txt"), want);
    // Half a character at the end is no reason to stop.
    assert.deepEqual(scanBuffer(Buffer.concat([be, Buffer.from([0])]), "a.txt"), want);
    assert.deepEqual(scanBuffer(le, "README.ja.md"), [], "an allowed file");
    assert.deepEqual(scanBuffer(Buffer.from("\u{feff}plain", "utf16le"), "a.txt"), []);
});

test("the command scans tracked files or the paths given and reports file:line: rule", () => {
    const dir = mkdtempSync(join(tmpdir(), "check-cjk-"));
    const git = (...args) => execFileSync("git", args, { cwd: dir, stdio: "pipe" });
    const run = (args = [], cwd = dir) =>
        spawnSync(process.execPath, [SCRIPT, ...args], { cwd, encoding: "utf8" });
    try {
        git("init", "--quiet");
        mkdirSync(join(dir, "sub"));
        mkdirSync(join(dir, "locales"));
        writeFileSync(join(dir, "a.txt"), "fine\n");
        writeFileSync(join(dir, "sub", "b.txt"), "fine\n");
        writeFileSync(join(dir, "locales", "zh-TW.json"), `"${HAN}"\n`);
        writeFileSync(join(dir, "untracked.txt"), HAN);
        git("add", "a.txt", "sub", "locales");
        assert.equal(run().status, 0);

        writeFileSync(join(dir, "a.txt"), `fine\n${HAN}\n`);
        writeFileSync(join(dir, "sub", "b.txt"), `${KANA} // cjk-ok:\n`);
        // From a subfolder the whole repository is still scanned.
        const all = run([], join(dir, "sub"));
        assert.equal(all.status, 1);
        const out = all.stdout + all.stderr;
        assert.match(out, /^a\.txt:2: chinese$/m);
        assert.match(out, /^sub\/b\.txt:1: kana$/m);
        assert.match(out, /^sub\/b\.txt:1: cjk-ok-without-reason$/m);
        assert.ok(!out.includes("untracked"));
        assert.ok(!out.includes("zh-TW"));

        // Paths are relative to the current folder; a folder means its tracked files.
        const one = run(["b.txt"], join(dir, "sub"));
        assert.equal(one.status, 1);
        assert.ok(!(one.stdout + one.stderr).includes("a.txt"));
        assert.match(one.stderr, /^sub\/b\.txt:1: kana$/m);
        const folder = run(["sub"]);
        assert.equal(folder.status, 1);
        assert.ok(!(folder.stdout + folder.stderr).includes("a.txt"));
        assert.equal(run(["locales"]).status, 0);
        // A file given by name is scanned even before it is tracked.
        assert.equal(run(["untracked.txt"]).status, 1);

        // A path outside the repository is refused.
        const outside = run([tmpdir()]);
        assert.equal(outside.status, 1);
        assert.match(outside.stderr, /outside the repository/);

        // Through a junction the paths are still the repository's own.
        const link = mkdtempSync(join(tmpdir(), "check-cjk-link-"));
        try {
            symlinkSync(dir, join(link, "repo"), "junction");
            const linked = run(["b.txt"], join(link, "repo", "sub"));
            assert.equal(linked.status, 1);
            assert.match(linked.stderr, /^sub\/b\.txt:1: kana$/m);
        } finally {
            rmSync(link, { recursive: true, force: true });
        }
    } finally {
        rmSync(dir, { recursive: true, force: true });
    }
});
