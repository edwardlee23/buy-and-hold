import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import {
    assetName,
    cargoVersion,
    latestJson,
    PLACEHOLDER_PUBKEY,
    releaseProblems,
} from "./latest-json.mjs";

const SCRIPT = fileURLToPath(new URL("./latest-json.mjs", import.meta.url));
const conf = (pubkey) => JSON.stringify({ plugins: { updater: { pubkey } } });
const toml = (version) =>
    `[package]\nname = "app"\nversion = "${version}"\n\n[dependencies]\nserde = { version = "1" }\n`;
const run = (...args) => spawnSync(process.execPath, [SCRIPT, ...args], { encoding: "utf8" });

test("the version is the one of the package, not of a dependency", () => {
    assert.equal(cargoVersion(toml("1.2.3")), "1.2.3");
    assert.equal(cargoVersion(toml("1.0.0-rc.1").replace(/\n/g, "\r\n")), "1.0.0-rc.1");
    assert.equal(
        cargoVersion('[dependencies]\nversion = "9"\n[package]\nversion = "2.0.0"'),
        "2.0.0",
    );
    assert.equal(cargoVersion('[package]\nname = "a"\n[dependencies]\nversion = "9"'), null);
});

test("a release needs the tag of the version and a real public key", () => {
    assert.deepEqual(releaseProblems("v1.2.3", toml("1.2.3"), conf("dW50cnVzdGVk")), []);
    assert.deepEqual(releaseProblems("v1.0.0-rc.1", toml("1.0.0-rc.1"), conf("a2V5")), []);
    assert.deepEqual(releaseProblems("v1.2.4", toml("1.2.3"), conf("a2V5")), [
        "the tag v1.2.4 is not v1.2.3, the version in Cargo.toml",
    ]);
    assert.equal(releaseProblems("1.2.3", toml("1.2.3"), conf("a2V5")).length, 1, "no v");
    assert.deepEqual(releaseProblems("v1.2.3", "[package]", conf("a2V5")), [
        "Cargo.toml has no version in [package]",
    ]);
    const noKey = ["tauri.conf.json has no public key for updates, only the placeholder"];
    for (const pubkey of [PLACEHOLDER_PUBKEY, "", " ", undefined])
        assert.deepEqual(releaseProblems("v1.2.3", toml("1.2.3"), conf(pubkey)), noKey);
    assert.deepEqual(releaseProblems("v1.2.3", toml("1.2.3"), "{}"), noKey);
});

test("the command line check fails for a tag that is not the version", () => {
    const out = run("check", "v0.0.0-none");
    assert.equal(out.status, 1);
    assert.match(out.stderr, /^Cannot release: the tag v0\.0\.0-none is not v/m);
    assert.equal(run("check").status, 2, "usage");
});

test("latest.json points at the installer of the tag", () => {
    const json = latestJson({
        tag: "v1.0.0-rc.2",
        signature: "c2lnbmF0dXJl\n",
        notes: "Fixes.\n",
        pubDate: "2026-12-18T00:00:00Z",
    });
    assert.deepEqual(json, {
        version: "1.0.0-rc.2",
        notes: "Fixes.",
        pub_date: "2026-12-18T00:00:00Z",
        platforms: {
            "windows-x86_64": {
                signature: "c2lnbmF0dXJl",
                url: "https://github.com/edwardlee23/buy-and-hold/releases/download/v1.0.0-rc.2/Buy-and-Hold_1.0.0-rc.2_x64-setup.exe",
            },
        },
    });
    assert.equal(assetName("1.2.3"), "Buy-and-Hold_1.2.3_x64-setup.exe");
});

test("latest.json is not written for a broken tag or signature", () => {
    const base = { signature: "c2ln", notes: "", pubDate: "2026-12-18T00:00:00Z" };
    for (const tag of ["1.2.3", "v1.2", "v1.2.3/../x", "v1.2.3 "])
        assert.throws(() => latestJson({ ...base, tag }), /not a version tag/, tag);
    assert.throws(() => latestJson({ ...base, tag: "v1.2.3", signature: " \n" }), /empty/);
});

test("the command line writes latest.json from the files", () => {
    const dir = mkdtempSync(join(tmpdir(), "latest-json-"));
    try {
        writeFileSync(join(dir, "setup.exe.sig"), "c2ln");
        writeFileSync(join(dir, "notes.md"), "Line one\nLine two\n");
        const out = run("write", "v1.2.3", join(dir, "setup.exe.sig"), join(dir, "notes.md"));
        assert.equal(out.status, 0, out.stderr);
        const json = JSON.parse(out.stdout);
        assert.equal(json.version, "1.2.3");
        assert.equal(json.notes, "Line one\nLine two");
        assert.equal(json.platforms["windows-x86_64"].signature, "c2ln");
        assert.match(json.pub_date, /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/);
    } finally {
        rmSync(dir, { recursive: true, force: true });
    }
    const asset = run("asset", "v1.0.0-rc.1");
    assert.equal(asset.stdout, "Buy-and-Hold_1.0.0-rc.1_x64-setup.exe\n");
    assert.equal(run("write", "v1.2.3").status, 2, "usage");
    assert.equal(run().status, 2, "usage");
});
