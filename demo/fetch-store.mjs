#!/usr/bin/env node
// Refreshes the public store facts of the demo's games in demo/library.json, from the sources the
// app itself uses, all public and without an API key (none is used):
// - the store's appdetails, in each language from the store that goes with it (LANGS): the name and
//   the price, and from the English one also the store categories, supported languages, controller
//   support, release date and the header image's address;
// - IStoreBrowseService/GetItems: the review summary, Steam's user tags and the Steam Deck
//   compatibility;
// - ISteamUserStats/GetNumberOfCurrentPlayers: the players in each game at that moment;
// - IPlayerService/GetGameAchievements, only for a game whose achievements the demo player has
//   (its "unlocked"): their names, descriptions and how many of all players have each;
// - ISteamNews/GetNewsForApp: the titles, dates and addresses of the developer's latest news, never
//   the articles; the newest one's date is the demo's last update, as Steam's own date is only in
//   Steam's local files;
// - IStoreBrowseService/GetDLCForAppsSolr and GetItems: which DLC each game has, and their names;
// - IStoreService/GetTagList: the tags' names.
// Names and descriptions are fetched in every language of the app; where Steam has no text in one,
// the English one stands in, as in the app.
// The requests keep to the app's throttle: one per 1.5 seconds per host, and a 60 second
// pause on HTTP 429 or 403, or an empty reply; library.json is written only when all succeeded.
//
//   node demo/fetch-store.mjs
//
// Needs Node 24.2 or later: without import.meta.main it would end without doing anything.
//
// The player's side of the library (play time, notes, collections, friends, wishlist dates) is
// invented and is left as it is.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const LIBRARY = path.join(here, "library.json");
const STORE = "https://store.steampowered.com";
const API = "https://api.steampowered.com";

/**
 * The languages of the app: their code (locales/), Steam's name, and the store region whose prices
 * the demo shows in that language (region in src/demo.rs). English is first.
 */
export const LANGS = [
    { code: "en", steam: "english", region: "US" },
    { code: "zh-TW", steam: "tchinese", region: "TW" },
    { code: "ja", steam: "japanese", region: "JP" },
    { code: "de", steam: "german", region: "DE" },
    { code: "ko", steam: "koreana", region: "KR" },
];

/** A text in every language: of gives the one for a language's code; English stands in for none. */
function texts(of) {
    const english = of("en");
    return Object.fromEntries(LANGS.map(({ code }) => [code, of(code) || english]));
}

/** What get(steam) resolves to for each language, by its code; one after the other. */
async function inEachLanguage(get) {
    const out = {};
    for (const { code, steam } of LANGS) out[code] = await get(steam);
    return out;
}

/** The time between two requests to one host, the pause after a refusal, and the tries. */
export const GAP_MS = 1500;
export const PAUSE_MS = 60_000;
export const TRIES = 4;
/** How many tags GetItems gives per game, as the app asks. */
const TAG_COUNT = 20;

const MONTHS = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];

/** An English store date ("Feb 26, 2016" or "26 Feb, 2016") as YYYY-MM-DD; null otherwise. */
export function isoDate(text) {
    const m =
        /^([A-Za-z]{3})[a-z]* (\d{1,2}), (\d{4})$/.exec(text ?? "") ??
        /^(\d{1,2}) ([A-Za-z]{3})[a-z]*, (\d{4})$/.exec(text ?? "");
    if (!m) return null;
    const [mon, day] = /^\d/.test(m[1]) ? [m[2], m[1]] : [m[1], m[2]];
    const month = MONTHS.indexOf(mon.toLowerCase()) + 1;
    if (month === 0) return null;
    return `${m[3]}-${String(month).padStart(2, "0")}-${day.padStart(2, "0")}`;
}

/** The store's English language names and Steam's own names for them (appinfo's). */
const LANGUAGE_NAMES = {
    English: "english",
    German: "german",
    French: "french",
    Italian: "italian",
    Korean: "koreana",
    "Spanish - Spain": "spanish",
    "Simplified Chinese": "schinese",
    "Traditional Chinese": "tchinese",
    Russian: "russian",
    Thai: "thai",
    Japanese: "japanese",
    "Portuguese - Portugal": "portuguese",
    Polish: "polish",
    Danish: "danish",
    Dutch: "dutch",
    Finnish: "finnish",
    Norwegian: "norwegian",
    Swedish: "swedish",
    Hungarian: "hungarian",
    Czech: "czech",
    Romanian: "romanian",
    Turkish: "turkish",
    "Portuguese - Brazil": "brazilian",
    Bulgarian: "bulgarian",
    Greek: "greek",
    Arabic: "arabic",
    Ukrainian: "ukrainian",
    "Spanish - Latin America": "latam",
    Vietnamese: "vietnamese",
    Indonesian: "indonesian",
    Malay: "malay",
};

/**
 * Steam's names of the languages in appdetails' supported_languages (English names with HTML
 * marks, such as "English<strong>*</strong>, French<br>..."); names it does not know are left out.
 */
export function languages(text) {
    let plain = (text ?? "").replace(/<br>.*$/s, "");
    // Repeated until nothing changes, so a mark split by another (such as "<<b>br>") is gone too.
    for (let before = ""; before !== plain; ) {
        before = plain;
        plain = plain.replace(/<[^>]*>/g, "");
    }
    plain = plain.replace(/\*/g, "");
    const names = plain
        .split(",")
        .map((s) => LANGUAGE_NAMES[s.trim()])
        .filter(Boolean);
    return [...new Set(names)];
}

/** A price_overview as cents before and after the discount; null for none. */
function price(p) {
    return p ? { initial: p.initial, final: p.final, discount: p.discount_percent } : null;
}

/** Store category 18: partial controller support. */
const PARTIAL_CONTROLLER = 18;

/**
 * The facts of one game from its appdetails by language code (see LANGS) and its GetItems entry
 * (see items). Only the English appdetails must be there: another language's are null when its store
 * does not have the game. item is undefined when GetItems has nothing on it. An unreleased game has
 * no release date. inGame is the number of players now, null when Steam has no count.
 */
export function facts(details, item, inGame = null) {
    const { en } = details;
    const prices = {};
    for (const { code, region } of LANGS) {
        const p = price(details[code]?.price_overview);
        if (p) prices[region] = p;
    }
    const categories = (en.categories ?? []).map((c) => c.id).sort((a, b) => a - b);
    const controller =
        en.controller_support === "full"
            ? "full"
            : en.controller_support === "partial" || categories.includes(PARTIAL_CONTROLLER)
              ? "partial"
              : "none";
    const reviews = item?.reviews;
    return {
        name: texts((code) => details[code]?.name),
        // Before the release the store may give the planned day.
        released: en.release_date?.coming_soon ? null : isoDate(en.release_date?.date),
        tags: item?.tags ?? [],
        categories,
        languages: languages(en.supported_languages),
        controller,
        deck: item?.deck ?? 0,
        ...(reviews && {
            reviews: reviews.review_count,
            positive: reviews.percent_positive,
            score: reviews.review_score,
        }),
        ...(inGame !== null && { players: inGame }),
        header: en.header_image,
        price: prices,
    };
}

/** The GetItems address of the review summaries, tags and platforms of these games. */
export function itemsUrl(appids) {
    const input = {
        ids: appids.map((appid) => ({ appid })),
        context: { language: "english", country_code: "US" },
        data_request: {
            include_reviews: true,
            include_platforms: true,
            include_tag_count: TAG_COUNT,
        },
    };
    return `${API}/IStoreBrowseService/GetItems/v1/?input_json=${encodeURIComponent(JSON.stringify(input))}`;
}

/**
 * A GetItems reply by appid: the review summary (null when it has none), the tag IDs in the
 * store's order, and the Steam Deck category (0 unknown, 1 unsupported, 2 playable, 3 verified).
 */
export function items(reply) {
    const out = new Map();
    for (const item of reply?.response?.store_items ?? []) {
        if (!item.appid) continue;
        const s = item.reviews?.summary_filtered;
        out.set(item.appid, {
            reviews: s?.review_count === undefined ? null : s,
            tags: item.tagids ?? [],
            deck: item.platforms?.steam_deck_compat_category ?? 0,
        });
    }
    return out;
}

/** The address of the number of players in a game now. */
export function playersUrl(appid) {
    return `${API}/ISteamUserStats/GetNumberOfCurrentPlayers/v1/?appid=${appid}`;
}

/**
 * The number of players in a game now, asked with get (see throttled); null when Steam has no
 * count: it answers HTTP 404, or a result other than 1.
 */
export async function players(get, appid) {
    try {
        const response = (await get(playersUrl(appid))).response;
        return response?.result === 1 ? response.player_count : null;
    } catch (e) {
        if (e.status === 404) return null;
        throw e;
    }
}

/** The address of a game's achievements in a Steam language (english, tchinese, ...). */
export function achievementsUrl(appid, language) {
    return `${API}/IPlayerService/GetGameAchievements/v1/?appid=${appid}&language=${language}`;
}

/**
 * The achievements in the GetGameAchievements replies by language code, in every language: the
 * percentage is a string, as in the source the app itself uses.
 */
export function achievements(replies) {
    const list = (code) => replies[code]?.response?.achievements ?? [];
    return list("en").map((a) => {
        const text = (key) =>
            texts((code) => {
                const same = list(code).find((b) => b.internal_name === a.internal_name);
                return (same?.[key] ?? "").trim();
            });
        return {
            id: a.internal_name,
            name: text("localized_name"),
            desc: text("localized_desc"),
            hidden: a.hidden === true,
            rate: a.player_percent_unlocked,
        };
    });
}

/** The address of the developer's own latest news of a game, as the app asks. */
export function newsUrl(appid) {
    return `${API}/ISteamNews/GetNewsForApp/v2/?appid=${appid}&count=5&maxlength=1&feeds=steam_community_announcements`;
}

/** What the demo keeps of a GetNewsForApp reply: no article text, and only https addresses. */
export function news(reply) {
    return (reply?.appnews?.newsitems ?? [])
        .filter(
            (n) => n.feedname === "steam_community_announcements" && n.url?.startsWith("https://"),
        )
        .map((n) => ({ title: n.title.trim(), date: n.date, feed: n.feedlabel, url: n.url }))
        .sort((a, b) => b.date - a.date);
}

/** The address of the lists of DLC of these games, as the app asks for one. */
export function dlcUrl(appids) {
    const input = {
        context: { language: "english", country_code: "TW" },
        appids,
        count: 5000,
    };
    return `${API}/IStoreBrowseService/GetDLCForAppsSolr/v1/?input_json=${encodeURIComponent(JSON.stringify(input))}`;
}

/** The appids of the DLC in a GetDLCForAppsSolr reply, by game; a game that is not in it is an error. */
export function dlcLists(appids, reply) {
    const lists = new Map((reply?.response?.dlc_lists ?? []).map((l) => [l.parent_appid, l]));
    return new Map(
        appids.map((id) => {
            if (!lists.has(id)) throw new Error(`${id}: no list of its DLC`);
            return [id, lists.get(id).dlc_appids ?? []];
        }),
    );
}

/** The GetItems address of the names of these apps in a Steam language (english, tchinese, ...). */
export function namesUrl(appids, language) {
    const input = {
        ids: appids.map((appid) => ({ appid })),
        context: { language, country_code: "TW" },
        data_request: {},
    };
    return `${API}/IStoreBrowseService/GetItems/v1/?input_json=${encodeURIComponent(JSON.stringify(input))}`;
}

/** How many names are asked for at once, as the app does. */
const NAMES = 50;

/**
 * The DLC of these games by game, asked with get (see throttled): id and name, the ones in other
 * languages only where they are not the English one. One without a name in the store is left out.
 */
export async function dlc(get, appids) {
    const lists = dlcLists(appids, await get(dlcUrl(appids)));
    const ids = [...new Set([...lists.values()].flat())];
    /** By language code: the names by appid. */
    const names = Object.fromEntries(LANGS.map(({ code }) => [code, new Map()]));
    for (let i = 0; i < ids.length; i += NAMES) {
        for (const { code, steam } of LANGS) {
            const reply = await get(namesUrl(ids.slice(i, i + NAMES), steam));
            for (const item of reply?.response?.store_items ?? []) {
                if (item.name?.trim()) names[code].set(item.id, item.name.trim());
            }
        }
    }
    const named = (id) => {
        const all = Object.entries(texts((code) => names[code].get(id)));
        const name = all.filter(([code, text]) => code === "en" || text !== all[0][1]);
        return { id, name: Object.fromEntries(name) };
    };
    const of = (list) => list.filter((id) => names.en.has(id)).sort((a, b) => b - a);
    return new Map([...lists].map(([game, list]) => [game, of(list).map(named)]));
}

/** The GetTagList address of the tag names in a Steam language (english, tchinese, ...). */
export function tagListUrl(language) {
    return `${API}/IStoreService/GetTagList/v1/?language=${language}`;
}

/** The tag names in a GetTagList reply, by tag ID. */
export function tagNames(reply) {
    const out = new Map();
    for (const t of reply?.response?.tags ?? []) {
        if (Number.isInteger(t.tagid) && t.name?.trim()) out.set(t.tagid, t.name.trim());
    }
    return out;
}

/** The tags the games have, named in every language; names has the tag names by language code. */
export function tagList(games, names) {
    const ids = [...new Set(games.flatMap((g) => g.tags))].sort((a, b) => a - b);
    return ids
        .filter((id) => names.en.has(id))
        .map((id) => ({ id, name: texts((code) => names[code]?.get(id)) }));
}

/** Whether a reply is a refusal to wait out: HTTP 429 or 403, or an empty body. */
export function refused(status, body) {
    return status === 429 || status === 403 || body === null;
}

/**
 * A JSON getter that keeps to the throttle: GAP_MS between two requests to one host, PAUSE_MS
 * after a refusal, and at most TRIES tries. Each request takes its slot before it waits, so calls
 * made at the same time still go one gap apart. fetch, sleep and now can be replaced for tests.
 */
export function throttled({
    fetch = globalThis.fetch,
    sleep = (ms) => new Promise((r) => setTimeout(r, ms)),
    now = Date.now,
} = {}) {
    /** The time of the latest request taken for each host, sent or still waiting. */
    const last = new Map();
    const reserve = (host) => {
        const at = Math.max(now(), (last.get(host) ?? -Infinity) + GAP_MS);
        last.set(host, at);
        return at - now();
    };
    return async (url) => {
        const host = new URL(url).host;
        for (let attempt = 0; attempt < TRIES; attempt++) {
            const wait = reserve(host);
            if (wait > 0) await sleep(wait);
            const r = await fetch(url, {
                headers: { "User-Agent": "buy-and-hold-demo-data" },
                signal: AbortSignal.timeout(60_000),
            });
            const body = r.ok ? await r.json().catch(() => null) : undefined;
            if (r.ok && !refused(r.status, body)) return body;
            if (!refused(r.status, body)) {
                throw Object.assign(new Error(`${url}: HTTP ${r.status}`), { status: r.status });
            }
            if (attempt + 1 === TRIES) break;
            console.log(`${url}: refused (HTTP ${r.status}); waiting 60 s`);
            await sleep(PAUSE_MS);
            last.set(host, Math.max(last.get(host), now()));
        }
        throw new Error(`${url}: refused ${TRIES} times`);
    };
}

async function main() {
    const get = throttled();
    const library = JSON.parse(fs.readFileSync(LIBRARY, "utf8"));
    const entries = [...library.games, ...library.wishlist];
    const found = items(await get(itemsUrl(entries.map((e) => e.appid))));
    const addOns = await dlc(
        get,
        entries.map((e) => e.appid),
    );
    const names = await inEachLanguage(async (steam) => tagNames(await get(tagListUrl(steam))));
    for (const entry of entries) {
        const details = {};
        for (const { code, steam, region } of LANGS) {
            const query = `appids=${entry.appid}&l=${steam}&cc=${region.toLowerCase()}`;
            const reply = (await get(`${STORE}/api/appdetails?${query}`))[String(entry.appid)];
            details[code] = reply?.success ? reply.data : null;
        }
        if (!details.en) throw new Error(`${entry.appid}: the store has no such game`);
        const inGame = await players(get, entry.appid);
        entry.store = facts(details, found.get(entry.appid), inGame);
        if (entry.unlocked) {
            entry.store.achievements = achievements(
                await inEachLanguage((steam) => get(achievementsUrl(entry.appid, steam))),
            );
        }
        entry.store.news = news(await get(newsUrl(entry.appid)));
        entry.store.dlc = addOns.get(entry.appid);
        console.log(`${entry.appid} ${details.en.name}`);
    }
    library.tags = tagList(
        entries.map((e) => e.store),
        names,
    );
    fs.writeFileSync(LIBRARY, `${JSON.stringify(library, null, 1)}\n`);
}

if (import.meta.main) {
    await main();
}
