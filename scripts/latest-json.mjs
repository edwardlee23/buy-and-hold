// Helpers for the release workflow (.github/workflows/release.yml).
//
//   node scripts/latest-json.mjs check <tag>
//     Fails unless the tag is "v" followed by the version in Cargo.toml, and tauri.conf.json has
//     a real public key for updates (not the placeholder).
//   node scripts/latest-json.mjs asset <tag>
//     Prints the installer's name in the release (ASSET_NAME).
//   node scripts/latest-json.mjs write <tag> <installer> <notes file>
//     Prints latest.json, which the app reads to update itself: the version, the notes, and for
//     "windows-x86_64" the signature (<installer>.sig) and the download URL of the installer under
//     ASSET_NAME. Fails unless the signature verifies against the public key in tauri.conf.json
//     and was made for the tag's version: a signing key that does not match the committed public
//     key would draft a release that every installed copy refuses as an update.

import { createHash, createPublicKey, verify } from "node:crypto";
import { readFileSync, realpathSync } from "node:fs";
import { fileURLToPath } from "node:url";

/** The public key in tauri.conf.json until the real one exists (src/update.rs has the same). */
export const PLACEHOLDER_PUBKEY = "UPDATE-SIGNING-KEY-NOT-SET-YET";

/** Where the releases are; the URLs in latest.json point at its tag. */
export const REPO = "edwardlee23/buy-and-hold";

/** ASSET_NAME: the installer's name in the release, without spaces, which GitHub would change. */
export const assetName = (version) => `Buy-and-Hold_${version}_x64-setup.exe`;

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
 * Why the installer's signature does not verify against the public key, or was not made for this
 * version; empty when it does. Both are minisign files in base64, as Tauri writes them: the key
 * is "Ed", a key id and the Ed25519 key; the signature is "ED" (a BLAKE2b-512 prehash, which
 * Tauri uses) or "Ed", the key id and the signature, then the trusted comment and the global
 * signature over the signature and that comment. The app checks the same (with
 * requireSignedVersion, the "version:" in the trusted comment). The key is taken as it is
 * written, the signature without the white space around it (latest.json gets it trimmed).
 */
export function signatureProblems(installer, signature, pubkey, version) {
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
        const signed =
            algorithm === "ED" ? createHash("blake2b512").update(installer).digest() : installer;
        const sig = sigBytes.subarray(10);
        if (!verify(null, signed, key, sig))
            return [
                "the signature does not verify the installer against the public key in tauri.conf.json",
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
 * latest.json for the installer of this tag, or why it cannot be written: the signature must
 * verify against the public key and be made for the tag's version.
 */
export function writeLatest({ tag, installer, signature, notes, pubkey, pubDate }) {
    const problems = signatureProblems(installer, signature, pubkey, tag.replace(/^v/, ""));
    if (problems.length > 0) return { problems, json: null };
    return { problems, json: latestJson({ tag, signature, notes, pubDate }) };
}

/** The contents of latest.json for the installer of this tag. */
export function latestJson({ tag, signature, notes, pubDate }) {
    if (!/^v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$/.test(tag))
        throw new Error(`not a version tag: ${tag}`);
    const sig = signature.trim();
    if (!sig) throw new Error("the signature is empty");
    const version = tag.slice(1);
    const url = `https://github.com/${REPO}/releases/download/${encodeURIComponent(tag)}/${encodeURIComponent(assetName(version))}`;
    return {
        version,
        notes: notes.trim(),
        pub_date: pubDate,
        platforms: { "windows-x86_64": { signature: sig, url } },
    };
}

function main([command, tag, ...rest]) {
    const root = new URL("../", import.meta.url);
    const read = (path) => readFileSync(new URL(path, root), "utf8");
    if (command === "check" && tag && rest.length === 0) {
        const problems = releaseProblems(tag, read("Cargo.toml"), read("tauri.conf.json"));
        for (const problem of problems) console.error(`Cannot release: ${problem}`);
        return problems.length === 0 ? 0 : 1;
    }
    if (command === "asset" && tag && rest.length === 0) {
        console.log(assetName(tag.replace(/^v/, "")));
        return 0;
    }
    if (command === "write" && tag && rest.length === 2) {
        const [installerFile, notesFile] = rest;
        const { problems, json } = writeLatest({
            tag,
            installer: readFileSync(installerFile),
            signature: readFileSync(`${installerFile}.sig`, "utf8"),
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
        "usage: latest-json.mjs check <tag> | asset <tag> | write <tag> <installer> <notes file>",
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
