#!/usr/bin/env node
// Records the demo GIF of the README in one language, from the demo build of the app (npm run
// demo; see AGENTS.md). Only the page inside the app window is recorded, through WebView2's DevTools
// protocol: no other window, no title bar and no notification can get into the picture.
//
//   npm run demo:record -- --lang <en|zh-TW|ja|de|ko> --work <folder> [--exe <file> [--force-exe]]
//
// Before it starts the app, it downloads each game's header image from Steam's public image server
// into <work>\covers (once: a file already there is kept), one request per second, and hands that
// folder to the demo, which shows them as the covers; the app itself never goes online. The work
// folder must be outside the repository. The app starts with LOCALAPPDATA, TEMP and TMP in the work
// folder, so the demo data, the WebView2 files and the frames stay there, and the recorder stops
// the app it started by its process id.
// It records only the demo build, which npm run demo puts in target\demo\ of its own: before the
// first frame it checks that the page is the app's and that the only account is the demo's.

import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

/**
 * Whether the path rel, from a folder to p, says that p is the folder or in it. A name in it can
 * start with two dots, so only the parent itself leads out.
 */
const isWithin = (rel) => rel !== ".." && !rel.startsWith(`..${path.sep}`) && !path.isAbsolute(rel);

/** Where npm run demo puts the demo build. */
export const DEMO_TARGET = path.join(root, "target", "demo");

/**
 * Stops unless exe is in the demo build's own target folder: anything else may be the normal
 * app, which would read the real Steam folder and key as soon as it starts. --force-exe lets
 * another file through; the account check still runs before recording.
 */
export function checkExe(exe, force = false) {
    const rel = path.relative(DEMO_TARGET, exe);
    const inside = rel !== "" && isWithin(rel);
    if (!inside && !force) {
        throw new Error(
            `${exe} is not in ${DEMO_TARGET}: build the demo with npm run demo, or pass --force-exe`,
        );
    }
}

/** Steam's public image server: header images are only taken from there, over HTTPS. */
export function coverUrl(header) {
    let url;
    try {
        url = new URL(header);
    } catch {
        return null;
    }
    const steam = url.hostname === "steamstatic.com" || url.hostname.endsWith(".steamstatic.com");
    return url.protocol === "https:" && steam ? url : null;
}

/** The covers still to download into dir: [appid, url] for each game with no file there yet. */
export function missingCovers(library, dir) {
    return [...library.games, ...library.wishlist]
        .filter((g) => !fs.existsSync(path.join(dir, `${g.appid}.jpg`)))
        .map((g) => [g.appid, coverUrl(g.store?.header)])
        .filter(([, url]) => url !== null);
}

/** The wait between two requests to one host, the pause after a refusal, and the tries. */
export const COVER_GAP_MS = 1000;
export const COVER_PAUSE_MS = 60_000;
export const COVER_TRIES = 2;

/**
 * Downloads the missing covers into dir, one request per second per host; on HTTP 429 or 403 that
 * host pauses for 60 seconds and the cover is tried once more. Redirects are refused, so only the
 * checked host is ever asked. A cover that still fails, or whose request fails or takes over 30
 * seconds, is left out: the demo draws it instead. fetch, sleep and now can be replaced for tests.
 */
export async function downloadCovers(
    library,
    dir,
    { fetch = globalThis.fetch, sleep: wait = sleep, now = Date.now } = {},
) {
    fs.mkdirSync(dir, { recursive: true });
    const last = new Map();
    for (const [appid, url] of missingCovers(library, dir)) {
        for (let attempt = 0; attempt < COVER_TRIES; attempt++) {
            const gap = (last.get(url.host) ?? -Infinity) + COVER_GAP_MS - now();
            if (gap > 0) await wait(gap);
            last.set(url.host, now());
            let r;
            try {
                r = await fetch(url, {
                    headers: { "User-Agent": "buy-and-hold-demo-recorder" },
                    redirect: "error",
                    signal: AbortSignal.timeout(30_000),
                });
                if (r.ok) {
                    const bytes = Buffer.from(await r.arrayBuffer());
                    fs.writeFileSync(path.join(dir, `${appid}.jpg`), bytes);
                    break;
                }
            } catch (e) {
                console.log(`cover of ${appid}: ${e.message}`);
                break;
            }
            console.log(`cover of ${appid}: HTTP ${r.status}`);
            if ((r.status !== 429 && r.status !== 403) || attempt + 1 === COVER_TRIES) break;
            await wait(COVER_PAUSE_MS);
            last.set(url.host, now());
        }
    }
}

/** The real path of p: that of its nearest existing folder, with the rest of p added. */
function realPath(p) {
    const abs = path.resolve(p);
    const parent = path.dirname(abs);
    if (fs.existsSync(abs)) return fs.realpathSync.native(abs);
    return parent === abs ? abs : path.join(realPath(parent), path.basename(abs));
}

/**
 * Stops when the work folder is inside the repository: the downloaded covers are other people's
 * art and the frames show them, and there they would be one `git add` away from a commit. Real
 * paths are compared, so a junction or link into the repository counts as inside.
 */
export function checkWork(work) {
    const rel = path.relative(realPath(root), realPath(work));
    if (isWithin(rel)) {
        throw new Error(`${work} is inside the repository: give --work a folder outside it`);
    }
}

function options() {
    const args = process.argv.slice(2);
    const get = (name, fallback) => {
        const i = args.indexOf(name);
        return i >= 0 ? args[i + 1] : fallback;
    };
    const exe = path.resolve(get("--exe", path.join(DEMO_TARGET, "debug", "buy-and-hold.exe")));
    checkExe(exe, args.includes("--force-exe"));
    const lang = get("--lang", "en");
    const work = get("--work");
    if (!work) throw new Error("--work <folder> is needed: the run's data and frames go there");
    checkWork(path.resolve(work));
    return {
        lang,
        work: path.resolve(work),
        exe,
        out: path.resolve(get("--out", path.join(root, "docs", `demo.${lang}.gif`))),
        port: Number(get("--port", "9461")),
        width: Number(get("--width", "1200")),
        fps: Number(get("--fps", "10")),
    };
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** The address of the app's page: Tauri serves it from this origin. */
export const APP_ORIGIN = "http://tauri.localhost/";

/** The app's page in the list of DevTools targets; any other page on the port is not it. */
export function appPage(list) {
    return list.find((t) => t.type === "page" && t.url.startsWith(APP_ORIGIN));
}

/**
 * Stops unless the account menu lists only the demo's account: any other name means this is not
 * the demo build, and it would record a real library.
 */
export function checkDemo(accounts, persona) {
    if (accounts.length !== 1 || accounts[0] !== persona) {
        throw new Error(
            `this is not the demo build (accounts: ${accounts.length}); build it with npm run demo`,
        );
    }
}

/** The error of an ffmpeg run, or null when it worked. */
export function ffmpegError(run) {
    if (run.error?.code === "ENOENT") return "ffmpeg not found: install it and run again";
    if (run.error) return `ffmpeg could not run: ${run.error.message}`;
    if (run.status !== 0) return `ffmpeg exited with ${run.status}`;
    return null;
}

// A minimal DevTools protocol client over the WebSocket of the page.
async function connect(port) {
    let page;
    for (let i = 0; i < 60 && !page; i++) {
        try {
            const list = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
            page = appPage(list);
        } catch {
            // The app is still starting.
        }
        if (!page) await sleep(500);
    }
    if (!page) throw new Error("the app's page did not appear");
    const ws = new WebSocket(page.webSocketDebuggerUrl);
    await new Promise((ok, fail) => {
        ws.onopen = ok;
        ws.onerror = fail;
    });
    let next = 0;
    const waiting = new Map();
    const listeners = new Map();
    ws.onmessage = (m) => {
        const msg = JSON.parse(m.data);
        if (msg.id !== undefined) {
            const w = waiting.get(msg.id);
            waiting.delete(msg.id);
            if (msg.error) w?.fail(new Error(JSON.stringify(msg.error)));
            else w?.ok(msg.result);
        } else {
            const listener = listeners.get(msg.method);
            if (typeof listener === "function") listener(msg.params);
        }
    };
    const send = (method, params = {}) =>
        new Promise((ok, fail) => {
            const id = ++next;
            waiting.set(id, { ok, fail });
            ws.send(JSON.stringify({ id, method, params }));
        });
    const evaluate = async (expression) => {
        const r = await send("Runtime.evaluate", {
            expression,
            awaitPromise: true,
            returnByValue: true,
        });
        if (r.exceptionDetails) {
            throw new Error(`${expression}: ${r.exceptionDetails.exception?.description}`);
        }
        return r.result.value;
    };
    return { send, evaluate, on: (method, f) => listeners.set(method, f), close: () => ws.close() };
}

// Waits until the table shows its covers. The page may load once more while the app starts, which
// ends an evaluation that was waiting: then it waits again.
async function ready(cdp) {
    const shown = `document.querySelectorAll("[role=row] img").length > 5
        && [...document.images].every((i) => i.complete)`;
    for (let i = 0; i < 60; i++) {
        try {
            if (await cdp.evaluate(shown)) {
                await sleep(1000);
                if (await cdp.evaluate(shown)) return;
            }
        } catch {
            // The page is loading.
        }
        await sleep(500);
    }
    throw new Error("the table did not appear");
}

// The names in the account menu: the select in the label that starts with label.
function accounts(cdp, label) {
    return cdp.evaluate(`(() => {
        const box = [...document.querySelectorAll("label")]
            .find((l) => l.textContent.trim().startsWith(${JSON.stringify(label)}));
        const select = box?.querySelector("select");
        return select ? [...select.options].map((o) => o.textContent.trim()) : [];
    })()`);
}

// A pointer drawn into the page, as the recording has no system cursor, and a ring for a click.
const CURSOR = `(() => {
    const c = document.createElement("div");
    c.id = "demo-cursor";
    c.innerHTML = '<svg width="22" height="22" viewBox="0 0 22 22"><path d="M2 1 L2 17 L6.5 13 L9.5 20 L12.5 18.7 L9.6 12 L15.5 12 Z" fill="white" stroke="black" stroke-width="1.3" stroke-linejoin="round"/></svg>';
    Object.assign(c.style, { position: "fixed", left: "600px", top: "400px", zIndex: 2147483647,
        pointerEvents: "none", width: "22px", height: "22px" });
    document.body.appendChild(c);
    window.demoClick = (x, y) => {
        const r = document.createElement("div");
        Object.assign(r.style, { position: "fixed", left: x - 14 + "px", top: y - 14 + "px",
            width: "28px", height: "28px", borderRadius: "50%", border: "3px solid #ffd54a",
            zIndex: 2147483646, pointerEvents: "none",
            transition: "transform 350ms ease-out, opacity 350ms ease-out" });
        document.body.appendChild(r);
        requestAnimationFrame(() => { r.style.transform = "scale(1.8)"; r.style.opacity = "0"; });
        setTimeout(() => r.remove(), 400);
    };
})()`;

// Moves the drawn pointer and the real mouse together, and clicks.
function driver(cdp) {
    let at = { x: 600, y: 400 };
    const mouse = (type, x, y, extra = {}) =>
        cdp.send("Input.dispatchMouseEvent", { type, x, y, button: "left", ...extra });
    // The point to click in the first element that matches and whose text starts with text.
    const find = async (selector, text) => {
        const box = await cdp.evaluate(`(() => {
            const want = ${JSON.stringify(text ?? null)};
            const el = [...document.querySelectorAll(${JSON.stringify(selector)})]
                .find((e) => want === null || e.textContent.trim().startsWith(want));
            if (!el) return null;
            // A long list (the tags) may have it out of sight.
            el.scrollIntoView({ block: "nearest" });
            const r = el.getBoundingClientRect();
            return { x: r.x + Math.min(r.width / 2, 50), y: r.y + r.height / 2 };
        })()`);
        if (!box) throw new Error(`nothing matches ${selector} ${text ?? ""}`);
        return box;
    };
    const moveTo = async ({ x, y }, ms = 450) => {
        const steps = Math.max(1, Math.round(ms / 30));
        const from = at;
        for (let i = 1; i <= steps; i++) {
            const t = i / steps;
            const eased = t < 0.5 ? 2 * t * t : 1 - (-2 * t + 2) ** 2 / 2;
            const p = { x: from.x + (x - from.x) * eased, y: from.y + (y - from.y) * eased };
            await cdp.evaluate(
                `Object.assign(document.getElementById("demo-cursor").style, { left: "${p.x}px", top: "${p.y}px" })`,
            );
            await mouse("mouseMoved", p.x, p.y, { button: "none" });
            await sleep(30);
        }
        at = { x, y };
    };
    const click = async (selector, text, { shift = false } = {}) => {
        await moveTo(await find(selector, text));
        const modifiers = shift ? 8 : 0;
        await cdp.evaluate(`demoClick(${at.x}, ${at.y})`);
        await mouse("mousePressed", at.x, at.y, { clickCount: 1, modifiers });
        await sleep(60);
        await mouse("mouseReleased", at.x, at.y, { clickCount: 1, modifiers });
    };
    // A click scrolls what it needs into sight, which would cut off the covers on the left; and a
    // sort mark comes after the click, so it can lie beyond the edge although the title was in sight.
    const checkHeaders = async () => {
        const [left, marks] = await cdp.evaluate(`(() => {
            const table = document.querySelector(".table");
            const edge = table.getBoundingClientRect().left + table.clientWidth;
            const marks = [...table.querySelectorAll("[role=columnheader] .title + span")];
            const inSight = marks.filter((m) => m.getBoundingClientRect().right <= edge);
            return [table.scrollLeft, inSight.length];
        })()`);
        if (left > 0) throw new Error("the table scrolled sideways: see CLIP_SORT");
        if (marks !== CLIP_SORT.length) {
            throw new Error(
                `${marks} sort marks are in sight, not ${CLIP_SORT.length}: see CLIP_SORT`,
            );
        }
    };
    return { click, moveTo, checkHeaders };
}

// Every frame the page paints, with its time, until the returned function is called.
async function screencast(cdp, dir) {
    const frames = [];
    // A frame comes only when the page changes, so the time of the last one is not the end: the
    // end is measured on this clock, which the first frame ties to the page's.
    let offset;
    cdp.on("Page.screencastFrame", async ({ data, metadata, sessionId }) => {
        const file = path.join(dir, `${String(frames.length).padStart(5, "0")}.png`);
        fs.writeFileSync(file, Buffer.from(data, "base64"));
        offset ??= Date.now() / 1000 - metadata.timestamp;
        frames.push({ file, time: metadata.timestamp });
        await cdp.send("Page.screencastFrameAck", { sessionId });
    });
    await cdp.send("Page.startScreencast", { format: "png", maxWidth: 1200, maxHeight: 800 });
    return async () => {
        const end = Date.now() / 1000 - offset;
        await cdp.send("Page.stopScreencast");
        return { frames, end };
    };
}

// The frames as a GIF: each held until the next one, one palette for the whole clip, no
// metadata.
function gif(frames, end, dir, out, width, fps) {
    const entry = (f) => `file '${f.file.replaceAll("\\", "/")}'`;
    const list = frames.map(
        (f, i) => `${entry(f)}\nduration ${((frames[i + 1]?.time ?? end) - f.time).toFixed(3)}`,
    );
    // The concat demuxer uses the last duration only when the last file is listed once more.
    const listFile = path.join(dir, "frames.txt");
    fs.writeFileSync(listFile, `${list.join("\n")}\n${entry(frames.at(-1))}\n`);
    fs.mkdirSync(path.dirname(out), { recursive: true });
    const filter = [
        `fps=${fps},scale=${width}:-1:flags=lanczos,split[a][b]`,
        "[a]palettegen=stats_mode=full[p]",
        "[b][p]paletteuse=dither=sierra2_4a:diff_mode=rectangle",
    ].join(";");
    const r = spawnSync(
        "ffmpeg",
        [
            "-y",
            "-v",
            "error",
            "-f",
            "concat",
            "-safe",
            "0",
            "-i",
            listFile,
            "-vf",
            filter,
            "-map_metadata",
            "-1",
            "-fflags",
            "+bitexact",
            "-flags:v",
            "+bitexact",
            "-loop",
            "0",
            out,
        ],
        { stdio: "inherit" },
    );
    const error = ffmpegError(r);
    if (error) throw new Error(error);
}

/**
 * The columns the clip sorts by, as named in the locales (column.<id>). Both headers, with their sort
 * marks, must be in sight without scrolling the table sideways in every language: German, with the
 * widest columns, has room for no column after these.
 */
export const CLIP_SORT = ["rating", "players"];

/** The tag the clip filters by (Steam's tag Indie) and the game whose details it opens. */
export const CLIP_TAG = 492;
export const CLIP_GAME = 105600;

// The clip: sort by two columns, filter by a tag, switch to cards, open a game's details.
async function play(ui, text) {
    await sleep(1200);
    await ui.click("[role=columnheader] button.sort", text.sort[0]);
    await sleep(900);
    await ui.click("[role=columnheader] button.sort", text.sort[1], { shift: true });
    await sleep(1300);
    await ui.checkHeaders();
    await ui.click("button", text.tags);
    await sleep(600);
    await ui.click(".popover label", text.tag);
    await sleep(900);
    await ui.click("button", text.tagsChosen);
    await sleep(500);
    await ui.click("button", text.cards);
    await sleep(1100);
    await ui.click(".card strong", text.open);
    await sleep(2600);
}

async function main() {
    const o = options();
    const read = (...p) => JSON.parse(fs.readFileSync(path.join(root, ...p), "utf8"));
    const locale = read("locales", `${o.lang}.json`);
    const library = read("demo", "library.json");
    const name = (t) => t[o.lang] ?? t.en;
    const tag = name(library.tags.find((t) => t.id === CLIP_TAG).name);
    const text = {
        sort: CLIP_SORT.map((id) => locale[`column.${id}`]),
        tags: locale["tag_filter.none"],
        tag,
        tagsChosen: locale["tag_filter.any"].replace("{tags}", tag),
        cards: locale["toolbar.layout.cards"],
        open: name(library.games.find((g) => g.appid === CLIP_GAME).store.name),
    };
    const frames = path.join(o.work, "frames");
    fs.rmSync(frames, { recursive: true, force: true });
    for (const d of ["localappdata", "temp", "frames"]) {
        fs.mkdirSync(path.join(o.work, d), { recursive: true });
    }
    const covers = path.join(o.work, "covers");
    await downloadCovers(library, covers);
    const app = spawn(o.exe, [], {
        stdio: "ignore",
        env: {
            ...process.env,
            LOCALAPPDATA: path.join(o.work, "localappdata"),
            TEMP: path.join(o.work, "temp"),
            TMP: path.join(o.work, "temp"),
            BUY_AND_HOLD_DEMO_LANG: o.lang,
            BUY_AND_HOLD_DEMO_COVERS: covers,
            WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${o.port}`,
        },
    });
    console.log(`started the demo app, process ${app.pid}`);
    try {
        const cdp = await connect(o.port);
        await ready(cdp);
        checkDemo(await accounts(cdp, locale["toolbar.account"]), name(library.persona));
        await cdp.evaluate(CURSOR);
        const stop = await screencast(cdp, frames);
        await play(driver(cdp), text);
        const { frames: shots, end } = await stop();
        cdp.close();
        gif(shots, end, frames, o.out, o.width, o.fps);
        const size = (fs.statSync(o.out).size / 1e6).toFixed(2);
        console.log(
            `${o.out}: ${size} MB, ${(end - shots[0].time).toFixed(1)} s, ${shots.length} frames`,
        );
    } finally {
        spawnSync("taskkill", ["/PID", String(app.pid), "/T", "/F"], { stdio: "ignore" });
    }
}

// Records when run as a program, not when the tests import it. import.meta.main is in Node 24.2 and
// later; without it, the script would end without recording or saying so.
if (import.meta.main === undefined) {
    throw new Error(`Node ${process.versions.node} is too old: the recorder needs 24.2 or later`);
}
if (import.meta.main) {
    await main();
}
