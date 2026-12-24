// Looks for Chinese, Japanese and Korean text in tracked files: `node scripts/check-cjk.mjs [path...]`.
// Without arguments it scans every tracked file; with arguments, the files given (a folder
// means the tracked files in it). Prints "file:line: rule" for each hit and exits with 1.
// Some files may hold such text as a whole (ALLOWED_FILES, ALLOWED_FOLDERS). Elsewhere a line
// may only hold it when it ends with a comment "cjk-ok: <reason>"; an empty reason is a hit of
// its own, and the reason itself is scanned.

import { execFileSync } from "node:child_process";
import { readFileSync, realpathSync, statSync } from "node:fs";
import { isAbsolute, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

/** Files whose purpose is to hold such text. */
export const ALLOWED_FILES = new Set([
    "locales/zh-TW.json",
    "locales/ja.json",
    "locales/ko.json",
    "README.zh-TW.md",
    "README.ja.md",
    "README.ko.md",
    "demo/library.json",
]);
/** Folders whose files may hold such text, with a trailing slash. */
export const ALLOWED_FOLDERS = ["tests/fixtures/"];

const RULES = [
    {
        name: "chinese",
        pattern:
            /[\u{2e80}-\u{2fdf}\u{2ff0}-\u{2fff}\u{3100}-\u{312f}\u{31a0}-\u{31ef}\u{3400}-\u{4dbf}\u{4e00}-\u{9fff}\u{f900}-\u{faff}\u{20000}-\u{323af}]/u,
    },
    {
        name: "kana",
        pattern: /[\u{3040}-\u{30ff}\u{31f0}-\u{31ff}\u{ff66}-\u{ff9f}\u{1b000}-\u{1b16f}]/u,
    },
    {
        name: "hangul",
        pattern:
            /[\u{1100}-\u{11ff}\u{3130}-\u{318f}\u{a960}-\u{a97f}\u{ac00}-\u{d7ff}\u{ffa0}-\u{ffdc}]/u,
    },
    // CJK punctuation and symbols, enclosed letters and compatibility units, vertical, small
    // and compatibility forms, and full-width forms such as a full-width comma.
    {
        name: "full-width",
        pattern:
            /[\u{3000}-\u{303f}\u{3200}-\u{33ff}\u{fe10}-\u{fe1f}\u{fe30}-\u{fe6f}\u{ff00}-\u{ff65}\u{ffe0}-\u{ffef}]/u,
    },
];

// The marker is in a comment (after //, /*, <!-- or #) and ends the line; a comment closer
// after it (*/, */}, -->) is still the end. The reason is the rest of the line.
const MARKER = /(?:\/\/|\/\*|<!--|#).*?cjk-ok:(.*?)\s*(?:\*\/\}?|-->)?\s*$/;

/** Whether a repository-relative path may hold such text as a whole. */
export function isAllowedPath(path) {
    const p = path.replaceAll("\\", "/");
    return ALLOWED_FILES.has(p) || ALLOWED_FOLDERS.some((folder) => p.startsWith(folder));
}

/** Hits in a text, one per line and rule. */
export function scanText(text, path) {
    if (isAllowedPath(path)) return [];
    return text.split("\n").flatMap((content, index) => {
        const line = index + 1;
        const marker = content.match(MARKER);
        const reason = marker?.[1].trim() ?? "";
        // With a reason, only the reason is scanned: the marker allows the rest of the line.
        const scanned = reason !== "" ? reason : content;
        const hits = RULES.filter(({ pattern }) => pattern.test(scanned)).map(({ name }) => ({
            line,
            rule: name,
        }));
        if (marker && reason === "") hits.push({ line, rule: "cjk-ok-without-reason" });
        return hits;
    });
}

/**
 * Hits in a file's bytes. UTF-16 text is known by its byte order mark; any other file with a zero
 * byte is binary and is skipped.
 */
export function scanBuffer(bytes, path) {
    if (bytes[0] === 0xff && bytes[1] === 0xfe) {
        return scanText(bytes.toString("utf16le"), path);
    }
    if (bytes[0] === 0xfe && bytes[1] === 0xff) {
        // Swapped in a copy, without an odd byte at the end, which swap16 refuses.
        const swapped = Buffer.from(bytes.subarray(0, bytes.length & ~1)).swap16();
        return scanText(swapped.toString("utf16le"), path);
    }
    if (bytes.includes(0)) return [];
    return scanText(bytes.toString("utf8"), path);
}

function git(...args) {
    return execFileSync("git", args, { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 });
}

/** Repository-relative paths to scan: every tracked file, or the ones given. */
function filesToScan(root, args) {
    const tracked = (...paths) =>
        git("-C", root, "ls-files", "-z", "--", ...paths)
            .split("\0")
            .filter(Boolean);
    if (args.length === 0) return [...new Set(tracked())];
    const paths = args.flatMap((arg) => {
        const stat = statSync(resolve(arg), { throwIfNoEntry: false });
        if (!stat) throw new Error(`check-cjk: no such file: ${arg}`);
        // The real path, so a folder reached through a junction, a subst drive or a short
        // name still lies under the (real) root.
        const rel = relative(root, realpathSync.native(resolve(arg)));
        if (rel === ".." || rel.startsWith(`..${sep}`) || isAbsolute(rel)) {
            throw new Error(`check-cjk: outside the repository: ${arg}`);
        }
        const path = rel.split(sep).join("/");
        return stat.isDirectory() ? tracked(path || ".") : [path];
    });
    return [...new Set(paths)];
}

function main() {
    const root = realpathSync.native(git("rev-parse", "--show-toplevel").trim());
    const paths = filesToScan(root, process.argv.slice(2));
    const hits = paths.flatMap((path) => {
        const full = join(root, path);
        // Deleted in the working tree but not staged yet: nothing to read.
        const stat = statSync(full, { throwIfNoEntry: false });
        if (!stat?.isFile()) return [];
        return scanBuffer(readFileSync(full), path).map(
            ({ line, rule }) => `${path}:${line}: ${rule}`,
        );
    });
    for (const hit of hits) console.error(hit);
    if (hits.length > 0) {
        console.error(`check-cjk: ${hits.length} hit(s)`);
        process.exitCode = 1;
    } else {
        console.log(`check-cjk: ${paths.length} files, no hits`);
    }
}

if (
    process.argv[1] &&
    realpathSync(process.argv[1]) === realpathSync(fileURLToPath(import.meta.url))
) {
    main();
}
