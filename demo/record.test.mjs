import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { LANGS } from "./fetch-store.mjs";
import {
    appPage,
    CLIP_GAME,
    CLIP_SORT,
    CLIP_TAG,
    COVER_GAP_MS,
    COVER_PAUSE_MS,
    COVER_TRIES,
    checkDemo,
    checkExe,
    checkWork,
    coverUrl,
    DEMO_TARGET,
    downloadCovers,
    ffmpegError,
    missingCovers,
} from "./record.mjs";

const library = JSON.parse(fs.readFileSync(new URL("library.json", import.meta.url), "utf8"));

test("only the app's page is driven", () => {
    const other = { type: "page", url: "https://example.com/", webSocketDebuggerUrl: "ws://a" };
    const worker = { type: "service_worker", url: "http://tauri.localhost/sw.js" };
    const app = { type: "page", url: "http://tauri.localhost/", webSocketDebuggerUrl: "ws://b" };
    assert.equal(appPage([other, worker, app]), app);
    assert.equal(appPage([other, worker]), undefined);
    assert.equal(
        appPage([{ type: "page", url: "http://tauri.localhost.example.com/" }]),
        undefined,
    );
});

test("only the demo's account may be recorded", () => {
    for (const persona of Object.values(library.persona)) {
        assert.doesNotThrow(() => checkDemo([persona], persona));
        assert.throws(() => checkDemo(["Someone"], persona), /not the demo build/);
        assert.throws(() => checkDemo([persona, "Someone"], persona), /not the demo build/);
        assert.throws(() => checkDemo([], persona), /not the demo build/);
    }
});

test("a missing ffmpeg is named as such", () => {
    const missing = { status: null, error: Object.assign(new Error("spawn"), { code: "ENOENT" }) };
    assert.equal(ffmpegError(missing), "ffmpeg not found: install it and run again");
    const denied = { status: null, error: Object.assign(new Error("denied"), { code: "EACCES" }) };
    assert.equal(ffmpegError(denied), "ffmpeg could not run: denied");
    assert.equal(ffmpegError({ status: 1 }), "ffmpeg exited with 1");
    assert.equal(ffmpegError({ status: 0 }), null);
});

test("only the demo build is started unless forced", () => {
    const demo = path.join(DEMO_TARGET, "debug", "buy-and-hold.exe");
    assert.doesNotThrow(() => checkExe(demo));
    assert.doesNotThrow(() => checkExe(demo.toUpperCase()), "Windows paths ignore case");
    const normal = path.join(DEMO_TARGET, "..", "debug", "buy-and-hold.exe");
    assert.throws(() => checkExe(normal), /npm run demo, or pass --force-exe/);
    assert.throws(() => checkExe(path.join(DEMO_TARGET + "-other", "a.exe")), /--force-exe/);
    assert.throws(() => checkExe(DEMO_TARGET), /--force-exe/);
    assert.doesNotThrow(() => checkExe(normal, true));
});

test("covers come only from Steam's image server over HTTPS", () => {
    const ok =
        "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/620/header.jpg?t=1";
    assert.equal(coverUrl(ok)?.href, ok);
    assert.equal(coverUrl("https://steamstatic.com/a.jpg")?.host, "steamstatic.com");
    assert.equal(coverUrl("http://shared.akamai.steamstatic.com/a.jpg"), null);
    assert.equal(coverUrl("https://steamstatic.com.example.com/a.jpg"), null);
    assert.equal(coverUrl("https://evilsteamstatic.com/a.jpg"), null);
    assert.equal(coverUrl("not a url"), null);
    assert.equal(coverUrl(undefined), null);
});

test("every game has a cover to download, and one already there is kept", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "bah-covers-"));
    try {
        const all = missingCovers(library, dir);
        assert.equal(all.length, library.games.length + library.wishlist.length);
        const [appid] = all[0];
        fs.writeFileSync(path.join(dir, `${appid}.jpg`), "x");
        const rest = missingCovers(library, dir);
        assert.equal(rest.length, all.length - 1);
        assert.ok(!rest.some(([id]) => id === appid));
    } finally {
        fs.rmSync(dir, { recursive: true, force: true });
    }
});

test("the clip's tag and game are in the demo", () => {
    assert.ok(library.tags.some((t) => t.id === CLIP_TAG));
    const game = library.games.find((g) => g.appid === CLIP_GAME);
    assert.ok(game.store.tags.includes(CLIP_TAG));
});

test("the clip sorts by two columns that every language names", () => {
    assert.equal(new Set(CLIP_SORT).size, 2);
    for (const { code } of LANGS) {
        const locale = JSON.parse(
            fs.readFileSync(new URL(`../locales/${code}.json`, import.meta.url), "utf8"),
        );
        for (const id of CLIP_SORT) assert.ok(locale[`column.${id}`], `${code}: column.${id}`);
    }
});

/** A library of three games with covers on two hosts, and a fake clock, sleep and fetch. */
function coverRig(replies) {
    const header = (host, id) => ({
        appid: id,
        store: { header: `https://${host}.steamstatic.com/${id}.jpg` },
    });
    const library = { games: [header("a", 1), header("a", 2), header("b", 3)], wishlist: [] };
    let time = 5_000_000;
    const log = [];
    const options = {
        sleep: async (ms) => {
            log.push(["sleep", ms]);
            time += ms;
        },
        now: () => time,
        fetch: async (url, init) => {
            log.push(["get", url.host, time, init.redirect]);
            const r = replies.shift() ?? { status: 200 };
            if (r.throws) throw new Error(r.throws);
            return {
                ok: r.status === 200,
                status: r.status,
                arrayBuffer: async () => new TextEncoder().encode("jpg").buffer,
            };
        },
    };
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "bah-dl-"));
    return { library, log, options, dir };
}

test("covers keep one second between requests to a host, and refuse redirects", async () => {
    const { library, log, options, dir } = coverRig([]);
    try {
        await downloadCovers(library, dir, options);
        const gets = log.filter((e) => e[0] === "get");
        assert.deepEqual(
            gets.map((g) => g[1]),
            ["a.steamstatic.com", "a.steamstatic.com", "b.steamstatic.com"],
        );
        assert.equal(gets[1][2] - gets[0][2], COVER_GAP_MS);
        assert.equal(gets[2][2], gets[1][2], "another host goes at once");
        assert.ok(gets.every((g) => g[3] === "error"));
        assert.deepEqual(fs.readdirSync(dir).sort(), ["1.jpg", "2.jpg", "3.jpg"]);
    } finally {
        fs.rmSync(dir, { recursive: true, force: true });
    }
});

test("a refused cover pauses and is tried once more; other failures are left to the demo", async () => {
    const { library, log, options, dir } = coverRig([
        { status: 429 },
        { status: 403 },
        { throws: "network down" },
        { status: 404 },
    ]);
    try {
        await downloadCovers(library, dir, options);
        const gets = log.filter((e) => e[0] === "get");
        assert.equal(gets.length, COVER_TRIES + 2);
        assert.ok(gets[1][2] - gets[0][2] >= COVER_PAUSE_MS);
        assert.deepEqual(fs.readdirSync(dir), [], "nothing is written for a failed cover");
    } finally {
        fs.rmSync(dir, { recursive: true, force: true });
    }
});

test("the work folder must be outside the repository", () => {
    const repo = path.resolve(DEMO_TARGET, "..", "..");
    assert.throws(() => checkWork(repo), /outside it/);
    assert.throws(() => checkWork(path.join(repo, "demo", "work")), /outside it/);
    assert.throws(() => checkWork(path.join(repo, "..work")), /outside it/);
    assert.throws(() => checkWork(path.join(repo, "..work", "a")), /outside it/);
    assert.doesNotThrow(() => checkWork(path.dirname(repo)));
    assert.doesNotThrow(() => checkWork(path.join(os.tmpdir(), "bah-work")));
    assert.doesNotThrow(() => checkWork(repo + "-work"));
});

test("a junction into the repository counts as inside it", () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "bah-work-"));
    const link = path.join(dir, "link");
    // A junction to the demo build's target folder, which git ignores.
    fs.mkdirSync(DEMO_TARGET, { recursive: true });
    fs.symlinkSync(DEMO_TARGET, link, "junction");
    try {
        assert.throws(() => checkWork(link), /outside it/);
        assert.throws(() => checkWork(path.join(link, "not-yet", "work")), /outside it/);
        assert.doesNotThrow(() => checkWork(path.join(dir, "work")));
    } finally {
        // Removes the junction only, never what it points to.
        fs.unlinkSync(link);
        fs.rmdirSync(dir);
    }
});
