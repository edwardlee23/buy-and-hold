// Looks for personal data in every tracked file: `node scripts/check-privacy.mjs`.
// Prints "file:line: rule" for each hit, never the matched value, and exits with 1.
// The rules are generic; a check against real values must stay outside the repository.

import { execFileSync } from "node:child_process";
import { lstatSync, readFileSync, readlinkSync, realpathSync } from "node:fs";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";

const FAKE_KEY = "0123456789ABCDEF".repeat(2);
const LOCKFILES = new Set(["Cargo.lock", "package-lock.json"]);

const RULES = [
    {
        // A profile folder. Placeholders such as <name>, %USERNAME% and $USER are fine.
        name: "user-path",
        pattern:
            /(?:[A-Za-z]:[\\/]+[Uu][Ss][Ee][Rr][Ss]|[\\/]Users)[\\/]+[^\s\\/<>%$*"'`{}()[\]|:?…]/g,
    },
    {
        name: "email",
        pattern: /[A-Za-z0-9._%+-]+@(?:[A-Za-z0-9-]+\.)+[A-Za-z]{2,}/g,
        allowed: (found) =>
            found === "noreply@anthropic.com" ||
            found.endsWith("@users.noreply.github.com") ||
            found.endsWith(".example"),
    },
    {
        // The base value and the made-up accounts right after it belong to nobody we know.
        name: "steamid64",
        pattern: /(?<!\d)7656119\d{10}(?!\d)/g,
        allowed: (found) => found >= "76561197960265728" && found <= "76561197960265999",
    },
    {
        // The shape of a Steam Web API key. Whole tokens only, so commit SHAs do not hit;
        // the letter of an escaped line break (\n) is not part of the token.
        name: "hex32",
        pattern: /(?:(?<![0-9A-Za-z])|(?<=\\[nrt]))[0-9A-Fa-f]{32}(?![0-9A-Za-z])/g,
        allowed: (found) => found === FAKE_KEY,
        skip: (path) => LOCKFILES.has(basename(path)),
    },
];

/** Hits in a text, one per line and rule. */
export function scanText(text, path) {
    const rules = RULES.filter((rule) => !rule.skip?.(path));
    return text
        .split("\n")
        .flatMap((content, index) =>
            rules
                .filter(({ pattern, allowed }) =>
                    (content.match(pattern) ?? []).some((found) => !allowed?.(found)),
                )
                .map(({ name }) => ({ line: index + 1, rule: name })),
        );
}

/** Hits in a file's bytes. In a binary file only runs of readable characters count. */
export function scanBuffer(bytes, path) {
    if (bytes[0] === 0xff && bytes[1] === 0xfe) {
        return scanText(bytes.toString("utf16le"), path);
    }
    if (!bytes.includes(0)) {
        return scanText(bytes.toString("utf8"), path);
    }
    const raw = bytes.toString("latin1");
    // Without the zero bytes, UTF-16 text is readable too.
    const hits = [raw, raw.replaceAll("\0", "")].flatMap((text) =>
        scanText(text.replace(/[^\n\x20-\x7e]/g, "\0").replace(/[^\n\0]+/g, keepLongRun), path),
    );
    return hits.filter(
        (hit, i) => hits.findIndex((h) => h.line === hit.line && h.rule === hit.rule) === i,
    );
}

/** Short runs in a binary file are noise that can look like an address. */
function keepLongRun(run) {
    return run.length >= 8 ? run : "\0";
}

/** Tracked files of the repository around the current folder, relative to its root. */
function trackedFiles() {
    const git = (...args) =>
        execFileSync("git", args, { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
    const root = git("rev-parse", "--show-toplevel").trim();
    const paths = git("-C", root, "ls-files", "-z").split("\0").filter(Boolean);
    return { root, paths: [...new Set(paths)] };
}

function scanFile(root, path) {
    const full = join(root, path);
    const stat = lstatSync(full, { throwIfNoEntry: false });
    // Deleted in the working tree but not staged yet: nothing to read.
    if (!stat) return [];
    // What git stores for a symlink is its target, not the target's content.
    if (stat.isSymbolicLink()) return scanText(readlinkSync(full), path);
    return scanBuffer(readFileSync(full), path);
}

function main() {
    const { root, paths } = trackedFiles();
    const hits = paths.flatMap((path) => scanFile(root, path).map((hit) => ({ path, ...hit })));
    for (const { path, line, rule } of hits) {
        console.error(`${path}:${line}: ${rule}`);
    }
    if (hits.length > 0) {
        console.error(`check-privacy: ${hits.length} possible personal data hit(s)`);
        process.exitCode = 1;
    } else {
        console.log(`check-privacy: ${paths.length} tracked files, no hits`);
    }
}

if (
    process.argv[1] &&
    realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url))
) {
    main();
}
