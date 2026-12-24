import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash, generateKeyPairSync, randomBytes, sign } from "node:crypto";
import {
    mkdirSync,
    mkdtempSync,
    readdirSync,
    readFileSync,
    rmSync,
    symlinkSync,
    writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import {
    assetName,
    buildConfig,
    cargoVersion,
    folderProblems,
    PLACEHOLDER_PUBKEY,
    releaseKeys,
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

test("the files of a release have fixed names without spaces", () => {
    const names = {
        "windows-x86_64": "Buy-and-Hold_1.0.0-rc.1_x64-setup.exe",
        "linux-x86_64": "Buy-and-Hold_1.0.0-rc.1_x64.AppImage",
        "darwin-aarch64": "Buy-and-Hold_1.0.0-rc.1_aarch64.app.tar.gz",
        "darwin-x86_64": "Buy-and-Hold_1.0.0-rc.1_x64.app.tar.gz",
        "bnh-linux": "bnh_1.0.0-rc.1_linux_x64",
    };
    for (const [key, name] of Object.entries(names)) {
        assert.equal(assetName("v1.0.0-rc.1", key), name);
        assert.equal(run("asset", "v1.0.0-rc.1", key).stdout, `${name}\n`);
    }
    for (const tag of ["1.2.3", "v1.2", "v1.2.3/../x", "v1.2.3 "])
        assert.throws(() => assetName(tag, "linux-x86_64"), /not a version tag/, tag);
    for (const key of ["linux", "toString"])
        assert.throws(() => assetName("v1.2.3-rc.1", key), /not a file of the release/, key);
});

test("only a prerelease has files for Linux and macOS", () => {
    const all = ["windows-x86_64", "linux-x86_64", "darwin-aarch64", "darwin-x86_64", "bnh-linux"];
    for (const tag of ["v1.2.3-rc.1", "v1.2.3-beta.1"]) assert.deepEqual(releaseKeys(tag), all);
    assert.deepEqual(releaseKeys("v1.2.3"), ["windows-x86_64"]);
    assert.equal(run("files", "v1.2.3").stdout, '["windows-x86_64"]\n');
    assert.deepEqual(JSON.parse(run("files", "v1.2.3-rc.1").stdout), all);
    assert.throws(() => releaseKeys("1.2.3"), /not a version tag/);
    for (const key of all.slice(1))
        assert.throws(() => assetName("v1.2.3", key), /not a file of the release v1\.2\.3: /, key);
});

test("a build is not signed, and only the first test version looks for the second", () => {
    const usual = "https://example.invalid/latest.json";
    const tauriConf = JSON.stringify({ plugins: { updater: { endpoints: [usual] } } });
    const unsigned = { bundle: { createUpdaterArtifacts: false } };
    for (const tag of ["v1.4.0", "v1.4.0-rc.2", "v1.4.0-rc.10", "v1.4.0-beta.1", "v1.4.0-rc.1.1"])
        assert.deepEqual(buildConfig(tag, tauriConf), unsigned, tag);
    const next =
        "https://github.com/edwardlee23/buy-and-hold/releases/download/v1.4.0-rc.2/latest.json";
    assert.deepEqual(buildConfig("v1.4.0-rc.1", tauriConf), {
        ...unsigned,
        plugins: { updater: { endpoints: [next, usual] } },
    });
    const { endpoints } = JSON.parse(run("config", "v1.4.0-rc.1").stdout).plugins.updater;
    assert.deepEqual(endpoints, [
        next,
        "https://github.com/edwardlee23/buy-and-hold/releases/latest/download/latest.json",
    ]);
});

test("a build hands over the files it is there for and nothing else", () => {
    const [app, bnh] = ["linux-x86_64", "bnh-linux"].map((key) => assetName(PRE, key));
    const entry = (name, isFile = true) => ({ name, isFile: () => isFile });
    const problems = (...entries) => folderProblems(PRE, ["linux-x86_64", "bnh-linux"], entries);
    assert.deepEqual(problems(entry(bnh), entry(app)), []);
    assert.deepEqual(problems(entry(app)), [`${bnh} is missing or not a file`]);
    assert.deepEqual(problems(entry(app), entry(bnh, false)), [`${bnh} is missing or not a file`]);
    for (const other of [
        assetName(PRE, "windows-x86_64"),
        assetName("v1.2.4-rc.1", "linux-x86_64"),
        `${app}.sig`,
        "latest.json",
    ])
        assert.deepEqual(problems(entry(app), entry(bnh), entry(other)), [
            `${other} is not what this build is for`,
        ]);
    assert.deepEqual(
        folderProblems(
            "v1.2.3",
            ["windows-x86_64"],
            [
                entry(assetName("v1.2.3", "windows-x86_64")),
                entry("Buy-and-Hold_1.2.3_x64.AppImage"),
            ],
        ),
        ["Buy-and-Hold_1.2.3_x64.AppImage is not what this build is for"],
        "a stable release has no file for Linux",
    );
});

test("the command line copies a build's file, but never over another", () => {
    const dir = mkdtempSync(join(tmpdir(), "latest-json-take-"));
    try {
        const [from, to] = [join(dir, "build"), join(dir, "dist")];
        const name = assetName("v1.2.3", "windows-x86_64");
        const take = () => run("take", "v1.2.3", from, to, "windows-x86_64");
        mkdirSync(from);
        writeFileSync(join(from, name), "setup");
        writeFileSync(join(from, "x.mjs"), "");
        const refused = take();
        assert.equal(refused.status, 1);
        assert.match(refused.stderr, /^Cannot release: x\.mjs is not what this build is for/);
        assert.throws(() => readdirSync(to), /ENOENT/, "nothing was copied");
        rmSync(join(from, "x.mjs"));
        assert.equal(take().status, 0);
        assert.deepEqual(readdirSync(to), [name]);
        writeFileSync(join(from, name), "another setup");
        assert.notEqual(take().status, 0);
        assert.equal(readFileSync(join(to, name), "utf8"), "setup");
    } finally {
        rmSync(dir, { recursive: true, force: true });
    }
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

/** The tag of a prerelease, which has the files of every system. */
const PRE = "v1.2.3-rc.1";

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
        /does not verify the file/,
        "a key id that matches proves nothing",
    );
    assert.match(
        signatureProblems(Buffer.from("another installer"), good, key.pubkey, "1.2.3")[0],
        /does not verify the file/,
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

/** The files of the release of this tag by name, signed with this key, macOS included. */
function releaseFiles(key, tag = PRE) {
    const files = {};
    const trusted = `timestamp:1\tfile:x\tversion:${tag.slice(1)}`;
    for (const system of releaseKeys(tag)) {
        const name = assetName(tag, system);
        files[name] = Buffer.from(`the file for ${system}`);
        if (system !== "bnh-linux")
            files[`${name}.sig`] = Buffer.from(`${minisign(key, files[name], { trusted })}\n`);
    }
    return files;
}

const DARWIN = ["darwin-aarch64", "darwin-x86_64"].map((s) => assetName(PRE, s));

test("latest.json has the signature and the address of every system", () => {
    const key = throwawayKey();
    const files = releaseFiles(key);
    const args = { tag: PRE, files, notes: "One\nTwo\n", pubkey: key.pubkey, pubDate: "now" };
    const { problems, json } = writeLatest(args);
    assert.deepEqual(problems, []);
    const url = "https://github.com/edwardlee23/buy-and-hold/releases/download/v1.2.3-rc.1/";
    const entry = (name) => ({
        signature: files[`${name}.sig`].toString().trim(),
        url: url + name,
    });
    assert.deepEqual(json, {
        version: "1.2.3-rc.1",
        notes: "One\nTwo",
        pub_date: "now",
        platforms: {
            "windows-x86_64": entry("Buy-and-Hold_1.2.3-rc.1_x64-setup.exe"),
            "linux-x86_64": entry("Buy-and-Hold_1.2.3-rc.1_x64.AppImage"),
            "darwin-aarch64": entry("Buy-and-Hold_1.2.3-rc.1_aarch64.app.tar.gz"),
            "darwin-x86_64": entry("Buy-and-Hold_1.2.3-rc.1_x64.app.tar.gz"),
        },
    });
});

test("a macOS build that failed is left out, a half of one is not", () => {
    const key = throwawayKey();
    const files = releaseFiles(key);
    const args = { tag: PRE, files, notes: "", pubkey: key.pubkey, pubDate: "now" };
    delete files[DARWIN[1]];
    assert.deepEqual(writeLatest(args), {
        problems: [`${DARWIN[1]} is missing or empty`],
        json: null,
    });
    delete files[`${DARWIN[1]}.sig`];
    const systems = () => Object.keys(writeLatest(args).json.platforms);
    assert.deepEqual(systems(), ["windows-x86_64", "linux-x86_64", "darwin-aarch64"]);
    delete files[DARWIN[0]];
    delete files[`${DARWIN[0]}.sig`];
    assert.deepEqual(systems(), ["windows-x86_64", "linux-x86_64"]);
});

test("latest.json is not written without a file for Windows or Linux", () => {
    const key = throwawayKey();
    const args = { tag: PRE, notes: "", pubkey: key.pubkey, pubDate: "now" };
    for (const system of ["windows-x86_64", "linux-x86_64", "bnh-linux"]) {
        const name = assetName(PRE, system);
        const files = releaseFiles(key);
        files[name] = Buffer.alloc(0);
        const empty = writeLatest({ ...args, files });
        assert.deepEqual(empty, { problems: [`${name} is missing or empty`], json: null });
        delete files[name];
        delete files[`${name}.sig`];
        const { problems, json } = writeLatest({ ...args, files });
        assert.equal(problems[0], `${name} is missing or empty`);
        assert.equal(json, null);
    }
});

test("a stable release is Windows alone", () => {
    const key = throwawayKey();
    const files = releaseFiles(key, "v1.2.3");
    const args = { tag: "v1.2.3", files, notes: "", pubkey: key.pubkey, pubDate: "now" };
    const { problems, json } = writeLatest(args);
    assert.deepEqual(problems, []);
    assert.deepEqual(Object.keys(json.platforms), ["windows-x86_64"]);
    for (const name of [
        "Buy-and-Hold_1.2.3_x64.AppImage",
        "Buy-and-Hold_1.2.3_aarch64.app.tar.gz",
        "Buy-and-Hold_1.2.3_x64.app.tar.gz",
        "bnh_1.2.3_linux_x64",
    ])
        assert.deepEqual(writeLatest({ ...args, files: { ...files, [name]: Buffer.from("x") } }), {
            problems: [`${name} does not belong to the release`],
            json: null,
        });
    const setup = assetName("v1.2.3", "windows-x86_64");
    assert.deepEqual(writeLatest({ ...args, files: {} }).problems, [
        `${setup} is missing or empty`,
        `${setup}.sig is missing or empty`,
    ]);
});

test("latest.json is not written when one signature is wrong", () => {
    const key = throwawayKey();
    const args = { tag: PRE, notes: "", pubkey: key.pubkey, pubDate: "now" };
    for (const name of Object.keys(releaseFiles(key)).filter((n) => !/^bnh|\.sig$/.test(n))) {
        const old = { trusted: "timestamp:1\tfile:x\tversion:1.2.2" };
        for (const [wrong, reason] of [
            [(data) => minisign(throwawayKey(), data), /another key/],
            [(data) => minisign(key, data, old), /made for version 1\.2\.2, not 1\.2\.3-rc\.1/],
            [() => minisign(key, Buffer.from("another file")), /does not verify the file/],
            [() => " \n", /not a minisign signature/],
        ]) {
            const files = releaseFiles(key);
            files[`${name}.sig`] = Buffer.from(wrong(files[name]));
            const { problems, json } = writeLatest({ ...args, files });
            assert.equal(json, null);
            assert.equal(problems.length, 1);
            assert.ok(problems[0].startsWith(`${name}: `), problems[0]);
            assert.match(problems[0], reason);
        }
    }
});

test("latest.json is not written beside a file that does not belong to the release", () => {
    const key = throwawayKey();
    const files = releaseFiles(key);
    files["Buy-and-Hold_1.2.2_x64-setup.exe"] = Buffer.from("an old installer");
    const args = { tag: PRE, files, notes: "", pubkey: key.pubkey, pubDate: "now" };
    assert.deepEqual(writeLatest(args), {
        problems: ["Buy-and-Hold_1.2.2_x64-setup.exe does not belong to the release"],
        json: null,
    });
});

test("the command line writes no latest.json for a signature it cannot verify", () => {
    const dir = mkdtempSync(join(tmpdir(), "latest-json-"));
    try {
        // Signed with another key than the committed one, whose private half no test has.
        const files = releaseFiles(throwawayKey());
        const folder = join(dir, "dist");
        mkdirSync(folder);
        for (const [name, contents] of Object.entries(files))
            writeFileSync(join(folder, name), contents);
        writeFileSync(join(dir, "notes.md"), "Line one\nLine two\n");
        const out = run("write", PRE, folder, join(dir, "notes.md"));
        assert.equal(out.status, 1);
        assert.equal(out.stdout, "");
        const lines = out.stderr.trim().split("\n");
        assert.equal(lines.length, 4, out.stderr);
        for (const line of lines) assert.match(line, /^Cannot release: .*another key/);
    } finally {
        rmSync(dir, { recursive: true, force: true });
    }
    assert.equal(run("write", "v1.2.3").status, 2, "usage");
    assert.equal(run("asset", "v1.2.3").status, 2, "usage");
    assert.equal(run("config").status, 2, "usage");
    assert.equal(run().status, 2, "usage");
});
