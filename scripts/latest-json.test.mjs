import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash, generateKeyPairSync, randomBytes, sign } from "node:crypto";
import { mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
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
    signatureProblems,
    writeLatest,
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

test("the command line check also runs when it is started through a junction", () => {
    const dir = mkdtempSync(join(tmpdir(), "latest-json-link-"));
    try {
        const link = join(dir, "repo");
        symlinkSync(fileURLToPath(new URL("..", import.meta.url)), link, "junction");
        const script = join(link, "scripts", "latest-json.mjs");
        const out = spawnSync(process.execPath, [script, "check", "v0.0.0-none"], {
            encoding: "utf8",
        });
        assert.match(out.stderr, /^Cannot release: the tag v0\.0\.0-none is not v/m);
        assert.equal(out.status, 1);
    } finally {
        rmSync(dir, { recursive: true, force: true });
    }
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

/** A throwaway minisign key pair made for the test, written the way Tauri writes keys. */
function throwawayKey() {
    const { publicKey, privateKey } = generateKeyPairSync("ed25519");
    const id = randomBytes(8);
    const raw = Buffer.from(publicKey.export({ format: "jwk" }).x, "base64url");
    const line = Buffer.concat([Buffer.from("Ed"), id, raw]).toString("base64");
    const text = `untrusted comment: minisign public key: ${id.toString("hex")}\n${line}\n`;
    return { id, privateKey, pubkey: Buffer.from(text).toString("base64") };
}

/** Signs data the way the Tauri CLI does (prehashed unless "Ed" is asked for), in base64. */
function minisign(
    key,
    data,
    { trusted = "timestamp:1\tfile:setup.exe\tversion:1.2.3", algorithm = "ED" } = {},
) {
    const signed = algorithm === "ED" ? createHash("blake2b512").update(data).digest() : data;
    const sig = sign(null, signed, key.privateKey);
    const global = sign(null, Buffer.concat([sig, Buffer.from(trusted)]), key.privateKey);
    const text = [
        "untrusted comment: signature from tauri secret key",
        Buffer.concat([Buffer.from(algorithm), key.id, sig]).toString("base64"),
        `trusted comment: ${trusted}`,
        global.toString("base64"),
        "",
    ].join("\n");
    return Buffer.from(text).toString("base64");
}

test("the signature must verify against the committed public key", () => {
    const key = throwawayKey();
    const installer = Buffer.from("an installer");
    const good = minisign(key, installer);
    assert.deepEqual(signatureProblems(installer, good, key.pubkey, "1.2.3"), []);
    assert.deepEqual(
        signatureProblems(
            installer,
            minisign(key, installer, { algorithm: "Ed" }),
            key.pubkey,
            "1.2.3",
        ),
        [],
        "the legacy form too",
    );

    const other = throwawayKey();
    assert.match(
        signatureProblems(installer, minisign(other, installer), key.pubkey, "1.2.3")[0],
        /another key/,
    );
    const sameId = { ...other, id: key.id };
    assert.match(
        signatureProblems(installer, minisign(sameId, installer), key.pubkey, "1.2.3")[0],
        /does not verify the installer/,
        "a key id that matches proves nothing",
    );
    assert.match(
        signatureProblems(Buffer.from("another installer"), good, key.pubkey, "1.2.3")[0],
        /does not verify the installer/,
    );
    const lines = Buffer.from(good, "base64").toString().split("\n");
    lines[2] = "trusted comment: timestamp:1\tfile:setup.exe\tversion:9.9.9";
    const forged = Buffer.from(lines.join("\n")).toString("base64");
    assert.match(signatureProblems(installer, forged, key.pubkey, "9.9.9")[0], /trusted comment/);
    assert.match(
        signatureProblems(installer, good, key.pubkey, "1.2.4")[0],
        /made for version 1\.2\.3, not 1\.2\.4/,
    );
    const noVersion = minisign(key, installer, { trusted: "timestamp:1\tfile:setup.exe" });
    assert.match(signatureProblems(installer, noVersion, key.pubkey, "1.2.3")[0], /\(none\)/);
    assert.match(
        signatureProblems(installer, good, PLACEHOLDER_PUBKEY, "1.2.3")[0],
        /not a minisign Ed25519 key/,
    );
    const shortLines = "a\nYWJj\ntrusted comment: x\nYWJj";
    for (const broken of ["", "c2ln", Buffer.from(shortLines).toString("base64")])
        assert.match(
            signatureProblems(installer, broken, key.pubkey, "1.2.3")[0],
            /not a minisign signature/,
            broken,
        );
});

test("the key and the signature must be strict base64, as the app reads them", () => {
    const key = throwawayKey();
    const installer = Buffer.from("an installer");
    const good = minisign(key, installer);
    assert.deepEqual(signatureProblems(installer, `${good}\n`, key.pubkey, "1.2.3"), []);
    const notKey = /not a minisign Ed25519 key/;
    const middle = key.pubkey.length / 2;
    for (const pubkey of [
        `${key.pubkey.slice(0, middle)} ${key.pubkey.slice(middle)}`,
        `${key.pubkey}\n`,
        key.pubkey.replace(/=+$/, ""),
        key.pubkey.replace(/\+/g, "-").replace(/\//g, "_"),
    ].filter((p) => p !== key.pubkey))
        assert.match(signatureProblems(installer, good, pubkey, "1.2.3")[0], notKey, pubkey);
    const keyLines = Buffer.from(key.pubkey, "base64").toString().split("\n");
    keyLines[1] = `${keyLines[1].slice(0, 20)} ${keyLines[1].slice(20)}`;
    const spacedLine = Buffer.from(keyLines.join("\n")).toString("base64");
    assert.match(signatureProblems(installer, good, spacedLine, "1.2.3")[0], notKey);

    const unreadable = /cannot be read: it is not strict base64/;
    const half = good.length / 2;
    const spaced = `${good.slice(0, half)}\n${good.slice(half)}`;
    assert.match(signatureProblems(installer, spaced, key.pubkey, "1.2.3")[0], unreadable);
    const sigLines = Buffer.from(good, "base64").toString().split("\n");
    sigLines[1] = `${sigLines[1]} `;
    const spacedSig = Buffer.from(sigLines.join("\n")).toString("base64");
    assert.match(signatureProblems(installer, spacedSig, key.pubkey, "1.2.3")[0], unreadable);
});

test("latest.json is written with a signature that verifies against the key", () => {
    const key = throwawayKey();
    const installer = Buffer.from("an installer");
    const signature = minisign(key, installer);
    const args = {
        tag: "v1.2.3",
        installer,
        signature: `${signature}\n`,
        notes: "Line one\nLine two\n",
        pubkey: key.pubkey,
        pubDate: "2026-12-18T00:00:00Z",
    };
    assert.deepEqual(writeLatest(args), {
        problems: [],
        json: {
            version: "1.2.3",
            notes: "Line one\nLine two",
            pub_date: "2026-12-18T00:00:00Z",
            platforms: {
                "windows-x86_64": {
                    signature,
                    url: "https://github.com/edwardlee23/buy-and-hold/releases/download/v1.2.3/Buy-and-Hold_1.2.3_x64-setup.exe",
                },
            },
        },
    });
    const wrongVersion = writeLatest({ ...args, tag: "v1.2.4" });
    assert.equal(wrongVersion.json, null);
    assert.match(wrongVersion.problems[0], /made for version 1\.2\.3, not 1\.2\.4/);
    const otherKey = writeLatest({ ...args, pubkey: throwawayKey().pubkey });
    assert.equal(otherKey.json, null);
    assert.match(otherKey.problems[0], /another key/);
});

test("the command line writes no latest.json for a signature it cannot verify", () => {
    const dir = mkdtempSync(join(tmpdir(), "latest-json-"));
    try {
        // Signed with another key than the committed one, whose private half no test has.
        writeFileSync(join(dir, "setup.exe"), "an installer");
        writeFileSync(
            join(dir, "setup.exe.sig"),
            minisign(throwawayKey(), Buffer.from("an installer")),
        );
        writeFileSync(join(dir, "notes.md"), "Line one\nLine two\n");
        const out = run("write", "v1.2.3", join(dir, "setup.exe"), join(dir, "notes.md"));
        assert.equal(out.status, 1);
        assert.equal(out.stdout, "");
        assert.match(out.stderr, /^Cannot release: /m);
    } finally {
        rmSync(dir, { recursive: true, force: true });
    }
    const asset = run("asset", "v1.0.0-rc.1");
    assert.equal(asset.stdout, "Buy-and-Hold_1.0.0-rc.1_x64-setup.exe\n");
    assert.equal(run("write", "v1.2.3").status, 2, "usage");
    assert.equal(run().status, 2, "usage");
});
