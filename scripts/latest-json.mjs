// Helpers for the release workflow (.github/workflows/release.yml).
//
//   node scripts/latest-json.mjs check <tag>
//     Fails unless the tag is "v" followed by the version in Cargo.toml, and tauri.conf.json has
//     a real public key for updates (not the placeholder).
//   node scripts/latest-json.mjs asset <tag>
//     Prints the installer's name in the release (ASSET_NAME).
//   node scripts/latest-json.mjs write <tag> <signature file> <notes file>
//     Prints latest.json, which the app reads to update itself: the version, the notes, and for
//     "windows-x86_64" the signature and the download URL of the installer under ASSET_NAME.

import { readFileSync } from "node:fs";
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
        const [signatureFile, notesFile] = rest;
        const json = latestJson({
            tag,
            signature: readFileSync(signatureFile, "utf8"),
            notes: readFileSync(notesFile, "utf8"),
            pubDate: new Date().toISOString().replace(/\.\d+Z$/, "Z"),
        });
        console.log(JSON.stringify(json, null, 2));
        return 0;
    }
    console.error(
        "usage: latest-json.mjs check <tag> | asset <tag> | write <tag> <signature file> <notes file>",
    );
    return 2;
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
    process.exitCode = main(process.argv.slice(2));
}
