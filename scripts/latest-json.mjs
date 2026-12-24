// Helpers for the release workflow (.github/workflows/release.yml).
//
//   node scripts/latest-json.mjs check <tag>
//     Fails unless the tag is "v" followed by the version in Cargo.toml, and tauri.conf.json has
//     a real public key for updates (not the placeholder).
//   node scripts/latest-json.mjs config <tag>
//     Prints the settings that every build of a release merges over tauri.conf.json (buildConfig).
//   node scripts/latest-json.mjs files <tag>
//     Prints the keys in FILES that the release of this tag has, as JSON (releaseKeys): the
//     workflow builds nothing else.
//   node scripts/latest-json.mjs asset <tag> <key in FILES>
//     Prints the name of that file in the release.
//   node scripts/latest-json.mjs take <tag> <folder> <release folder> <key in FILES>...
//     Copies these files from the folder that one build job handed over. Fails, and copies
//     nothing, unless the folder holds exactly them (folderProblems).
//   node scripts/latest-json.mjs write <tag> <folder> <notes file>
//     Prints latest.json, which the app reads to update itself: the version, the notes, and for
//     each system the signature (<file>.sig) and the download URL of its file. The folder holds
//     the files of the release and their signatures, and nothing else. Fails, and prints nothing,
//     when a required file is missing or one signature does not verify against the public key in
//     tauri.conf.json or was made for another version than the tag's: the app reads the whole
//     file before it looks for its own system, and a signing key that does not match the committed
//     public key would draft a release that every installed copy refuses as an update.

import { createHash, createPublicKey, verify } from "node:crypto";
import {
    constants,
    copyFileSync,
    mkdirSync,
    readdirSync,
    readFileSync,
    realpathSync,
} from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

/** The public key in tauri.conf.json until the real one exists (src/update.rs has the same). */
export const PLACEHOLDER_PUBKEY = "UPDATE-SIGNING-KEY-NOT-SET-YET";

/** Where the releases are; the URLs in latest.json point at its tag. */
export const REPO = "edwardlee23/buy-and-hold";

/**
 * What a release holds besides latest.json, by name without spaces, which GitHub would change. The
 * keys of the files that the app updates itself with are what tauri-plugin-updater looks for:
 * <system>-<architecture>, where macOS is "darwin". macOS is experimental: when its build fails,
 * the release goes out without it, and the app finds no update there.
 *
 * prereleaseOnly keeps a file out of stable releases, which then neither build it nor wait for it.
 * Remove it from the files of a system (for Linux both) once somebody has tried that system's
 * prerelease on a real computer; the workflow follows.
 */
const FILES = {
    "windows-x86_64": {
        name: (v) => `Buy-and-Hold_${v}_x64-setup.exe`,
        required: true,
    },
    "linux-x86_64": {
        name: (v) => `Buy-and-Hold_${v}_x64.AppImage`,
        required: true,
        prereleaseOnly: true,
    },
    "darwin-aarch64": {
        name: (v) => `Buy-and-Hold_${v}_aarch64.app.tar.gz`,
        prereleaseOnly: true,
    },
    "darwin-x86_64": {
        name: (v) => `Buy-and-Hold_${v}_x64.app.tar.gz`,
        prereleaseOnly: true,
    },
    // The command-line tool for Linux does not update itself, so it needs no signature.
    "bnh-linux": {
        name: (v) => `bnh_${v}_linux_x64`,
        required: true,
        prereleaseOnly: true,
        unsigned: true,
    },
};

/** The keys of FILES that the release of this tag has. A tag with "-" is a prerelease. */
export function releaseKeys(tag) {
    if (!/^v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/.test(tag))
        throw new Error(`not a version tag: ${tag}`);
    return Object.keys(FILES).filter((key) => tag.includes("-") || !FILES[key].prereleaseOnly);
}

/** The name of one of FILES in the release of this tag, which must have it. */
export function assetName(tag, key) {
    if (!releaseKeys(tag).includes(key))
        throw new Error(`not a file of the release ${tag}: ${key}`);
    return FILES[key].name(tag.slice(1));
}

/** Where a file of this tag's release is downloaded. */
const downloadUrl = (tag, name) =>
    `https://github.com/${REPO}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(name)}`;

/** The version of the [package] section of Cargo.toml, or null. */
export function cargoVersion(toml) {
    let inPackage = false;
    for (const line of toml.split(/\r?\n/)) {
        const section = line.match(/^\s*\[([^\]]*)\]/);
        if (section) inPackage = section[1].trim() === "package";
        const version = inPackage && line.match(/^\s*version\s*=\s*"([^"]+)"/);
        if (version) return version[1];
    }
    return null;
}

/** Why the tag cannot be released; empty when it can. */
export function releaseProblems(tag, cargoToml, tauriConf) {
    const problems = [];
    const version = cargoVersion(cargoToml);
    if (!version) problems.push("Cargo.toml has no version in [package]");
    else if (tag !== `v${version}`)
        problems.push(`the tag ${tag} is not v${version}, the version in Cargo.toml`);
    const pubkey = JSON.parse(tauriConf)?.plugins?.updater?.pubkey;
    if (typeof pubkey !== "string" || pubkey.trim() === "" || pubkey === PLACEHOLDER_PUBKEY)
        problems.push("tauri.conf.json has no public key for updates, only the placeholder");
    return problems;
}

/**
 * The settings that every build of this tag merges over tauri.conf.json. The build gets no signing
 * key, so it must not try to sign. The first of two test versions (-rc.1) looks for its update in
 * the second (-rc.2) before the usual place: both are prereleases, which releases/latest never is.
 */
export function buildConfig(tag, tauriConf) {
    const config = { bundle: { createUpdaterArtifacts: false } };
    const test = tag.match(/^(v\d+\.\d+\.\d+-rc)\.1$/);
    if (test) {
        const usual = JSON.parse(tauriConf).plugins.updater.endpoints;
        const next = downloadUrl(`${test[1]}.2`, "latest.json");
        config.plugins = { updater: { endpoints: [next, ...usual] } };
    }
    return config;
}

/**
 * Why the folder that a build job handed over is not exactly the files that the job is there for;
 * empty when it is. Builds run the code of others, so one must not be able to put another's file,
 * or anything else, into the release. The entries are what readdir gives with their types: a link
 * or a folder is not a file.
 */
export function folderProblems(tag, keys, entries) {
    const names = keys.map((key) => assetName(tag, key));
    const missing = names.filter((n) => !entries.some((e) => e.name === n && e.isFile()));
    const others = entries.filter((e) => !names.includes(e.name));
    return [
        ...missing.map((n) => `${n} is missing or not a file`),
        ...others.map((e) => `${e.name} is not what this build is for`),
    ];
}

/**
 * Strict base64, as the app decodes the key and the signature: Buffer.from skips characters
 * that are not base64, so text that does not encode back to itself (a stray space or line break,
 * missing padding) is refused instead.
 */
const decode = (base64) => {
    const bytes = Buffer.from(base64, "base64");
    if (bytes.toString("base64") !== base64) throw new Error("it is not strict base64");
    return bytes;
};

/** The lines of a base64 minisign file (Tauri keeps both keys and signatures this way). */
const minisignLines = (base64) =>
    decode(base64)
        .toString("utf8")
        .split(/\r?\n/)
        .filter((line) => line.trim() !== "");

/** The bytes of the minisign key in tauri.conf.json, or null when it cannot be read. */
function keyBytesOf(pubkey) {
    try {
        const line = minisignLines(pubkey).find((l) => !l.startsWith("untrusted comment:"));
        return decode(line ?? "");
    } catch {
        return null;
    }
}

/**
 * Why the signature of a file does not verify against the public key, or was not made for this
 * version; empty when it does. Both are minisign files in base64, as Tauri writes them: the key
 * is "Ed", a key id and the Ed25519 key; the signature is "ED" (a BLAKE2b-512 prehash, which
 * Tauri uses) or "Ed", the key id and the signature, then the trusted comment and the global
 * signature over the signature and that comment. The app checks the same (with
 * requireSignedVersion, the "version:" in the trusted comment). The key is taken as it is
 * written, the signature without the white space around it (latest.json gets it trimmed).
 */
export function signatureProblems(file, signature, pubkey, version) {
    try {
        const keyBytes = keyBytesOf(pubkey);
        if (!keyBytes || keyBytes.length !== 42 || keyBytes.toString("latin1", 0, 2) !== "Ed")
            return ["the public key in tauri.conf.json is not a minisign Ed25519 key"];
        const lines = minisignLines(signature.trim());
        const sigBytes = decode(lines[1] ?? "");
        const algorithm = sigBytes.toString("latin1", 0, 2);
        const trusted = lines[2]?.match(/^trusted comment: (.*)$/)?.[1];
        const globalSig = decode(lines[3] ?? "");
        if (sigBytes.length !== 74 || !["Ed", "ED"].includes(algorithm) || trusted === undefined)
            return ["the signature is not a minisign signature"];
        if (!keyBytes.subarray(2, 10).equals(sigBytes.subarray(2, 10)))
            return [
                "the signature was made with another key than the public key in tauri.conf.json",
            ];
        const key = createPublicKey({
            key: { kty: "OKP", crv: "Ed25519", x: keyBytes.subarray(10).toString("base64url") },
            format: "jwk",
        });
        const signed = algorithm === "ED" ? createHash("blake2b512").update(file).digest() : file;
        const sig = sigBytes.subarray(10);
        if (!verify(null, signed, key, sig))
            return [
                "the signature does not verify the file against the public key in tauri.conf.json",
            ];
        const comment = Buffer.concat([sig, Buffer.from(trusted, "utf8")]);
        if (globalSig.length !== 64 || !verify(null, comment, key, globalSig))
            return ["the trusted comment of the signature does not verify"];
        const signedVersion = trusted
            .split("\t")
            .find((field) => field.startsWith("version:"))
            ?.slice("version:".length);
        if (signedVersion !== version)
            return [
                `the signature was made for version ${signedVersion ?? "(none)"}, not ${version}`,
            ];
        return [];
    } catch (e) {
        return [`the signature cannot be read: ${e.message}`];
    }
}

/**
 * latest.json for this tag, or why it cannot be written. `files` has the contents of every file in
 * the release's folder by name, the signatures among them.
 */
export function writeLatest({ tag, files, notes, pubkey, pubDate }) {
    const version = tag.slice(1);
    const problems = [];
    const platforms = {};
    const expected = new Set();
    for (const key of releaseKeys(tag)) {
        const { required, unsigned } = FILES[key];
        const name = assetName(tag, key);
        const names = unsigned ? [name] : [name, `${name}.sig`];
        for (const n of names) expected.add(n);
        if (!required && names.every((n) => files[n] === undefined)) continue;
        const missing = names.filter((n) => !files[n]?.length);
        problems.push(...missing.map((n) => `${n} is missing or empty`));
        if (missing.length > 0 || unsigned) continue;
        const signature = files[`${name}.sig`].toString("utf8").trim();
        const wrong = signatureProblems(files[name], signature, pubkey, version);
        problems.push(...wrong.map((problem) => `${name}: ${problem}`));
        platforms[key] = { signature, url: downloadUrl(tag, name) };
    }
    // Everything in the folder is published.
    for (const name of Object.keys(files))
        if (!expected.has(name)) problems.push(`${name} does not belong to the release`);
    if (problems.length > 0) return { problems, json: null };
    return { problems, json: { version, notes: notes.trim(), pub_date: pubDate, platforms } };
}

function main([command, tag, ...rest]) {
    const root = new URL("../", import.meta.url);
    const read = (path) => readFileSync(new URL(path, root), "utf8");
    if (command === "check" && tag && rest.length === 0) {
        const problems = releaseProblems(tag, read("Cargo.toml"), read("tauri.conf.json"));
        for (const problem of problems) console.error(`Cannot release: ${problem}`);
        return problems.length === 0 ? 0 : 1;
    }
    if (command === "config" && tag && rest.length === 0) {
        console.log(JSON.stringify(buildConfig(tag, read("tauri.conf.json"))));
        return 0;
    }
    if (command === "files" && tag && rest.length === 0) {
        console.log(JSON.stringify(releaseKeys(tag)));
        return 0;
    }
    if (command === "asset" && tag && rest.length === 1) {
        console.log(assetName(tag, rest[0]));
        return 0;
    }
    if (command === "take" && tag && rest.length >= 3) {
        const [folder, releaseFolder, ...keys] = rest;
        const problems = folderProblems(tag, keys, readdirSync(folder, { withFileTypes: true }));
        for (const problem of problems) console.error(`Cannot release: ${problem}`);
        if (problems.length > 0) return 1;
        mkdirSync(releaseFolder, { recursive: true });
        for (const name of keys.map((key) => assetName(tag, key)))
            copyFileSync(join(folder, name), join(releaseFolder, name), constants.COPYFILE_EXCL);
        return 0;
    }
    if (command === "write" && tag && rest.length === 2) {
        const [folder, notesFile] = rest;
        const names = readdirSync(folder);
        const { problems, json } = writeLatest({
            tag,
            files: Object.fromEntries(names.map((n) => [n, readFileSync(join(folder, n))])),
            notes: readFileSync(notesFile, "utf8"),
            pubkey: JSON.parse(read("tauri.conf.json"))?.plugins?.updater?.pubkey ?? "",
            pubDate: new Date().toISOString().replace(/\.\d+Z$/, "Z"),
        });
        for (const problem of problems) console.error(`Cannot release: ${problem}`);
        if (problems.length > 0) return 1;
        console.log(JSON.stringify(json, null, 2));
        return 0;
    }
    console.error(
        "usage: latest-json.mjs check <tag> | config <tag> | files <tag> | asset <tag> <file> | take <tag> <folder> <release folder> <file>... | write <tag> <folder> <notes file>",
    );
    return 2;
}

// The real paths: started through a junction the two differ, and a check that does nothing passes.
if (
    process.argv[1] &&
    realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url))
) {
    process.exitCode = main(process.argv.slice(2));
}
