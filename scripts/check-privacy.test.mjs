// Every forbidden example is built by concatenation, so this file passes the scan it tests.

import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { scanBuffer, scanText } from "./check-privacy.mjs";

const SCRIPT = fileURLToPath(new URL("./check-privacy.mjs", import.meta.url));
const HEX = "0123456789ABCDEF";
const EMAIL = "someone" + "@" + "mail.test";
const rules = (text, path = "file.txt") => scanText(text, path).map((hit) => hit.rule);

test("user-path: a real profile folder hits, a placeholder does not", () => {
    for (const path of [
        "C:\\" + "Users\\alice\\file",
        "C:\\\\" + "Users\\\\alice",
        "c:/" + "users/alice",
        "/c/" + "Users/alice",
        "/" + "Users/alice/file",
        "C:\\" + "Users\\愛麗絲", // cjk-ok: a user name that is not ASCII
        "/c/" + "users/alice",
        "/mnt/c/" + "users/alice",
        "C:%5C" + "Users%5Calice",
        "c%3a%2f" + "users%2falice",
        "%2F" + "Users%2Falice",
        "C:%5C" + "Users%5C%E6%84%9B",
        "C--" + "Users-alice-github-project",
        "c--" + "users-alice",
    ]) {
        assert.deepEqual(rules(`see ${path} here`), ["user-path"], path);
    }
    for (const path of [
        "C:\\Users\\<name>\\file",
        "/Users/<name>",
        "/c/users/<name>",
        "C:%5CUsers%5C<name>",
        "C:%5CUsers%5C%3Cname%3E",
        "C:\\Users\\%USERNAME%",
        "C--Users-<name>-project",
        "%USERPROFILE%\\file",
        "/users/alice",
        "https://api.example/users/alice",
        "https://api.example/c/users/alice",
    ]) {
        assert.deepEqual(rules(path), [], path);
    }
});

test("email: an address hits, the noreply and .example ones do not", () => {
    assert.deepEqual(rules(`mail ${EMAIL} now`), ["email"]);
    assert.deepEqual(rules("me" + "@" + "site.example.com"), ["email"]);
    assert.deepEqual(rules("other.noreply" + "@" + "anthropic.com"), ["email"]);
    for (const address of [
        "123+someone@users.noreply.github.com",
        "noreply@anthropic.com",
        "someone@mail.example",
    ]) {
        assert.deepEqual(rules(address), [], address);
    }
});

test("steamid64: only the made-up range next to the base is allowed", () => {
    assert.deepEqual(rules("id " + "76561197960" + "266000"), ["steamid64"]);
    assert.deepEqual(rules("id " + "76561197960" + "265727"), ["steamid64"]);
    assert.deepEqual(rules("steamid=" + "7656119" + "8000000001&x"), ["steamid64"]);
    assert.deepEqual(rules("a%20" + "76561197960" + "266000"), ["steamid64"], "after %20");
    assert.deepEqual(rules("76561197960265728 76561197960265999"), []);
    assert.deepEqual(rules("1" + "76561197960" + "266000"), [], "18 digits are not a SteamID64");
});

test("hex32: only whole 32-digit tokens other than the fake key hit", () => {
    const other = "ABCDEF0123456789";
    assert.deepEqual(rules(`key=${other}${other}&x`), ["hex32"]);
    assert.deepEqual(rules(`KEY_${other.toLowerCase()}${other}`), ["hex32"]);
    assert.deepEqual(rules(`"a\\n${other}${other}"`), ["hex32"], "after an escaped newline");
    assert.deepEqual(rules(`key%3D${other}${other}`), ["hex32"], "after a percent-encoded byte");
    assert.deepEqual(rules(`0x${other}${other}`), ["hex32"], "after 0x");
    assert.deepEqual(rules(`%3D${other}${other}01234567 0x${other}${other}01234567`), []);
    assert.deepEqual(rules(HEX + HEX), []);
    assert.deepEqual(rules(`key%3D${HEX}${HEX} 0x${HEX}${HEX}`), []);
    assert.deepEqual(rules(`${other}${other}01234567`), [], "a 40-digit commit SHA");
});

test("hex32 is skipped in lockfiles, the other rules are not", () => {
    const line = `${"ABCDEF0123456789".repeat(2)} ${EMAIL}`;
    for (const path of ["Cargo.lock", "package-lock.json"]) {
        assert.deepEqual(rules(line, path), ["email"], path);
    }
});

test("hits carry the line number and never the value", () => {
    assert.deepEqual(scanText(`ok\r\nok\r\n${EMAIL}\r\n`, "a.txt"), [{ line: 3, rule: "email" }]);
});

test("binary files: readable text is scanned, noise is not", () => {
    const noise = Buffer.from([0x89, 0, 0x61, 0x40, 0x62, 0x2e, 0x63, 0x63, 0, 0xff]);
    assert.deepEqual(scanBuffer(noise, "a.png"), []);
    const embedded = Buffer.concat([noise, Buffer.from(`by ${EMAIL}`), noise]);
    assert.deepEqual(scanBuffer(embedded, "a.png"), [{ line: 1, rule: "email" }]);
    for (const bom of ["\u{feff}", ""]) {
        const utf16 = Buffer.from(`${bom}by ${EMAIL}\n`, "utf16le");
        assert.deepEqual(scanBuffer(utf16, "a.txt"), [{ line: 1, rule: "email" }]);
    }
});

test("the command scans tracked files and reports file:line with the rule only", () => {
    const dir = mkdtempSync(join(tmpdir(), "check-privacy-"));
    const git = (...args) => execFileSync("git", args, { cwd: dir, stdio: "pipe" });
    const run = (cwd = dir) => spawnSync(process.execPath, [SCRIPT], { cwd, encoding: "utf8" });
    try {
        git("init", "--quiet");
        mkdirSync(join(dir, "sub"));
        writeFileSync(join(dir, "資料.txt"), "fine\n"); // cjk-ok: a file name that is not ASCII
        writeFileSync(join(dir, "untracked.txt"), EMAIL);
        git("add", "資料.txt"); // cjk-ok: a file name that is not ASCII
        assert.equal(run().status, 0);

        writeFileSync(join(dir, "資料.txt"), `fine\n${EMAIL}\n`); // cjk-ok: a file name that is not ASCII
        // From a subfolder the whole repository is still scanned.
        const { status, stdout, stderr } = run(join(dir, "sub"));
        assert.equal(status, 1);
        assert.match(stdout + stderr, /^資料\.txt:2: email$/m); // cjk-ok: a file name that is not ASCII
        assert.ok(!(stdout + stderr).includes(EMAIL));
        assert.ok(!(stdout + stderr).includes("untracked"));
    } finally {
        rmSync(dir, { recursive: true, force: true });
    }
});

test("the command scans tracked paths and names such a file by its index only", () => {
    const dir = mkdtempSync(join(tmpdir(), "check-privacy-"));
    const git = (...args) => execFileSync("git", args, { cwd: dir, stdio: "pipe" });
    const folder = "C--" + "Users-alice-project";
    try {
        git("init", "--quiet");
        mkdirSync(join(dir, folder));
        writeFileSync(join(dir, "A.txt"), "fine\n");
        writeFileSync(join(dir, folder, "b.txt"), `fine\n${EMAIL}\n`);
        writeFileSync(join(dir, `${EMAIL}.txt`), "fine\n");
        git("add", ".");
        const { status, stdout, stderr } = spawnSync(process.execPath, [SCRIPT], {
            cwd: dir,
            encoding: "utf8",
        });
        assert.equal(status, 1);
        assert.match(stderr, /^tracked file #2 \(path\): user-path$/m);
        assert.match(stderr, /^tracked file #2:2: email$/m, "a content hit hides the path too");
        assert.match(stderr, /^tracked file #3 \(path\): email$/m);
        assert.ok(!(stdout + stderr).includes("alice"));
        assert.ok(!(stdout + stderr).includes(EMAIL));
    } finally {
        rmSync(dir, { recursive: true, force: true });
    }
});
