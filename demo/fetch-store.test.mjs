import assert from "node:assert/strict";
import fs from "node:fs";
import { test } from "node:test";
import {
    achievements,
    achievementsUrl,
    dlc,
    dlcLists,
    dlcUrl,
    facts,
    GAP_MS,
    isoDate,
    items,
    itemsUrl,
    LANGS,
    languages,
    namesUrl,
    news,
    newsUrl,
    PAUSE_MS,
    players,
    playersUrl,
    refused,
    TRIES,
    tagList,
    tagListUrl,
    tagNames,
    throttled,
} from "./fetch-store.mjs";

test("store dates in either English order become ISO dates", () => {
    assert.equal(isoDate("Feb 26, 2016"), "2016-02-26");
    assert.equal(isoDate("4 Sep, 2025"), "2025-09-04");
    assert.equal(isoDate("Sept 4, 2025"), "2025-09-04");
    assert.equal(isoDate("Coming soon"), null);
    assert.equal(isoDate("Foo 4, 2025"), null);
    assert.equal(isoDate(undefined), null);
});

test("supported languages become Steam's names, without marks or notes", () => {
    const text =
        "English<strong>*</strong>, French, Spanish - Latin America, Traditional Chinese<strong>*</strong>, Klingon<br><strong>*</strong>languages with full audio support";
    assert.deepEqual(languages(text), ["english", "french", "latam", "tchinese"]);
    assert.deepEqual(languages(undefined), []);
});

const en = {
    name: "A Game",
    release_date: { coming_soon: false, date: "Jan 2, 2020" },
    categories: [
        { id: 9, description: "Co-op" },
        { id: 2, description: "Single-player" },
    ],
    supported_languages: "English<strong>*</strong>, German",
    header_image:
        "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/10/header.jpg?t=1",
    price_overview: { initial: 1999, final: 999, discount_percent: 50 },
};
const tw = {
    name: "Game TW",
    price_overview: { initial: 42800, final: 42800, discount_percent: 0 },
};
const reviews = {
    review_count: 1000,
    percent_positive: 87,
    review_score: 8,
    review_score_label: "Very Positive",
};
const item = { reviews, tags: [492, 19], deck: 3 };

test("the demo's languages are the app's, each with a store of its own", () => {
    const locales = new URL("../locales/", import.meta.url);
    const app = fs.readdirSync(locales).map((file) => file.replace(".json", ""));
    assert.deepEqual(LANGS.map((l) => l.code).sort(), app.sort());
    assert.equal(LANGS[0].code, "en", "English stands in for the others");
    assert.equal(new Set(LANGS.map((l) => l.steam)).size, LANGS.length);
    assert.equal(new Set(LANGS.map((l) => l.region)).size, LANGS.length);
});

test("one game's facts come from the store of each language and GetItems", () => {
    const de = {
        name: "Ein Spiel",
        price_overview: { initial: 1950, final: 975, discount_percent: 50 },
    };
    assert.deepEqual(facts({ en, "zh-TW": tw, de, ko: null }, item), {
        // Not sold in Korea, and nothing at all from Japan: English stands in.
        name: { en: "A Game", "zh-TW": "Game TW", ja: "A Game", de: "Ein Spiel", ko: "A Game" },
        released: "2020-01-02",
        tags: [492, 19],
        categories: [2, 9],
        languages: ["english", "german"],
        controller: "none",
        deck: 3,
        reviews: 1000,
        positive: 87,
        score: 8,
        header: en.header_image,
        price: {
            US: { initial: 1999, final: 999, discount: 50 },
            TW: { initial: 42800, final: 42800, discount: 0 },
            DE: { initial: 1950, final: 975, discount: 50 },
        },
    });
});

test("missing parts are left out or empty", () => {
    const f = facts(
        { en: { ...en, controller_support: "full", price_overview: undefined }, "zh-TW": null },
        undefined,
    );
    assert.equal(f.name["zh-TW"], "A Game");
    assert.deepEqual(f.price, {});
    assert.deepEqual(f.tags, []);
    assert.equal(f.deck, 0);
    assert.equal(f.controller, "full");
    assert.equal("positive" in f || "reviews" in f || "score" in f, false);
    assert.equal(facts({ en }, { ...item, reviews: null }).reviews, undefined);
    const soon = facts(
        { en: { ...en, release_date: { coming_soon: true, date: "Coming soon" } } },
        item,
    );
    assert.equal(soon.released, null);
    const planned = facts(
        { en: { ...en, release_date: { coming_soon: true, date: "Mar 5, 2027" } } },
        item,
    );
    assert.equal(planned.released, null, "a planned day is not a release date");
});

test("the number of players now needs no key, and may be missing", async () => {
    const url =
        "https://api.steampowered.com/ISteamUserStats/GetNumberOfCurrentPlayers/v1/?appid=620";
    assert.equal(playersUrl(620), url);
    const reply = (r) => players(fake([r]).get, 620);
    assert.equal(
        await reply({ status: 200, body: { response: { player_count: 7, result: 1 } } }),
        7,
    );
    assert.equal(
        await reply({ status: 200, body: { response: { player_count: 7, result: 42 } } }),
        null,
    );
    assert.equal(await reply({ status: 404 }), null);
    await assert.rejects(reply({ status: 500 }), /HTTP 500/);
    assert.equal(facts({ en }, item, 7).players, 7);
    assert.equal(facts({ en }, item, 0).players, 0);
    assert.equal("players" in facts({ en }, item, null), false);
});

/** The text in English and Traditional Chinese, and the English one in the other languages. */
const inEach = (english, chinese) => ({
    en: english,
    "zh-TW": chinese,
    ja: english,
    de: english,
    ko: english,
});

test("achievements have every language and the share of players, without a key", () => {
    const url = new URL(achievementsUrl(620, "tchinese"));
    assert.equal(
        url.origin + url.pathname,
        "https://api.steampowered.com/IPlayerService/GetGameAchievements/v1/",
    );
    assert.equal(url.searchParams.has("key"), false);
    const reply = (...list) => ({ response: { achievements: list } });
    const a = {
        internal_name: "A",
        localized_name: " One ",
        localized_desc: "First",
        player_percent_unlocked: "4.9",
    };
    const b = {
        internal_name: "B",
        localized_name: "Two",
        hidden: true,
        player_percent_unlocked: "50.0",
    };
    const tw = { internal_name: "A", localized_name: "Eins", localized_desc: "\nErste" };
    assert.deepEqual(achievements({ en: reply(a, b), "zh-TW": reply(tw), ja: null }), [
        {
            id: "A",
            name: inEach("One", "Eins"),
            desc: inEach("First", "Erste"),
            hidden: false,
            rate: "4.9",
        },
        {
            id: "B",
            name: inEach("Two", "Two"),
            desc: inEach("", ""),
            hidden: true,
            rate: "50.0",
        },
    ]);
    assert.deepEqual(achievements({ en: { response: {} } }), []);
});

test("news keeps the title, date, feed and address of the developer's own items, newest first", () => {
    const url = new URL(newsUrl(620));
    assert.equal(
        url.origin + url.pathname,
        "https://api.steampowered.com/ISteamNews/GetNewsForApp/v2/",
    );
    assert.equal(url.searchParams.get("feeds"), "steam_community_announcements");
    assert.equal(url.searchParams.has("key"), false);
    const item = (patch) => ({
        gid: "1",
        title: " One ",
        url: "https://news.example/1",
        contents: "The article",
        feedlabel: "Announcements",
        date: 5,
        feedname: "steam_community_announcements",
        ...patch,
    });
    const newsitems = [
        item({}),
        item({ title: "Two", date: 9 }),
        item({ feedname: "magazine" }),
        item({ url: "http://news.example/1" }),
    ];
    const kept = { feed: "Announcements", url: "https://news.example/1" };
    assert.deepEqual(news({ appnews: { newsitems } }), [
        { title: "Two", date: 9, ...kept },
        { title: "One", date: 5, ...kept },
    ]);
    assert.deepEqual(news({}), []);
});

test("partial controller support comes from its field or from category 18", () => {
    const controller = (patch) => facts({ en: { ...en, ...patch } }, item).controller;
    assert.equal(controller({ controller_support: "partial" }), "partial");
    assert.equal(controller({ categories: [{ id: 18 }] }), "partial");
    assert.equal(controller({}), "none");
});

test("one keyless GetItems request gives reviews, tags and the Steam Deck category", () => {
    const url = new URL(itemsUrl([620, 413150]));
    assert.equal(
        url.origin + url.pathname,
        "https://api.steampowered.com/IStoreBrowseService/GetItems/v1/",
    );
    assert.deepEqual(JSON.parse(url.searchParams.get("input_json")), {
        ids: [{ appid: 620 }, { appid: 413150 }],
        context: { language: "english", country_code: "US" },
        data_request: { include_reviews: true, include_platforms: true, include_tag_count: 20 },
    });
    assert.equal(url.searchParams.has("key"), false);
    const reply = {
        response: {
            store_items: [
                {
                    appid: 620,
                    reviews: { summary_filtered: reviews },
                    tagids: [19, 492],
                    platforms: { steam_deck_compat_category: 3 },
                },
                { appid: 413150 },
                { appid: 10, reviews: { summary_filtered: {} } },
                { id: 5 },
            ],
        },
    };
    assert.deepEqual(
        [...items(reply)],
        [
            [620, { reviews, tags: [19, 492], deck: 3 }],
            [413150, { reviews: null, tags: [], deck: 0 }],
            [10, { reviews: null, tags: [], deck: 0 }],
        ],
    );
    assert.equal(items(null).size, 0);
});

test("tag names come from GetTagList in each language", () => {
    const url = new URL(tagListUrl("tchinese"));
    assert.equal(
        url.origin + url.pathname,
        "https://api.steampowered.com/IStoreService/GetTagList/v1/",
    );
    assert.equal(url.searchParams.get("language"), "tchinese");
    assert.equal(url.searchParams.has("key"), false);
    const names = tagNames({
        response: {
            tags: [
                { tagid: 19, name: "Action" },
                { tagid: 492, name: " Indie " },
                { tagid: 7, name: "" },
                { name: "x" },
            ],
        },
    });
    assert.deepEqual(
        [...names],
        [
            [19, "Action"],
            [492, "Indie"],
        ],
    );
    assert.equal(tagNames(undefined).size, 0);
    const zh = new Map([[492, "Indie TW"]]);
    assert.deepEqual(
        tagList([{ tags: [492, 19] }, { tags: [19, 5] }], { en: names, "zh-TW": zh }),
        [
            { id: 19, name: inEach("Action", "Action") },
            { id: 492, name: inEach("Indie", "Indie TW") },
        ],
    );
});

test("DLC lists and names are asked for as the app asks", () => {
    const input = (url) => JSON.parse(new URL(url).searchParams.get("input_json"));
    assert.deepEqual(input(dlcUrl([1, 2])).appids, [1, 2]);
    assert.equal(input(dlcUrl([1])).count, 5000);
    assert.deepEqual(input(namesUrl([3], "tchinese")).ids, [{ appid: 3 }]);
    assert.equal(input(namesUrl([3], "tchinese")).context.language, "tchinese");
    const reply = {
        response: { dlc_lists: [{ parent_appid: 1, dlc_appids: [3] }, { parent_appid: 2 }] },
    };
    assert.deepEqual(
        [...dlcLists([1, 2], reply)],
        [
            [1, [3]],
            [2, []],
        ],
    );
    assert.throws(() => dlcLists([1, 4], reply), /4: no list/);
    assert.throws(() => dlcLists([1], {}), /1: no list/);
});

test("DLC names come in batches, others only where they differ from English, and one without is left out", async () => {
    const ids = Array.from({ length: 60 }, (_, i) => i + 1);
    let asked = 0;
    const get = async (url) => {
        const input = JSON.parse(new URL(url).searchParams.get("input_json"));
        if (input.appids) {
            return {
                response: {
                    dlc_lists: [{ parent_appid: 100, dlc_appids: ids }, { parent_appid: 200 }],
                },
            };
        }
        asked++;
        assert.ok(input.ids.length <= 50);
        const chinese = input.context.language === "tchinese";
        const name = (id) => (id === 7 ? "" : id === 60 && chinese ? "Other" : ` N${id} `);
        return {
            response: {
                store_items: input.ids.map(({ appid }) => ({ id: appid, name: name(appid) })),
            },
        };
    };
    const found = await dlc(get, [100, 200]);
    assert.equal(asked, 2 * LANGS.length);
    assert.deepEqual(found.get(200), []);
    const list = found.get(100);
    assert.equal(list.length, 59);
    assert.deepEqual(list.slice(0, 2), [
        { id: 60, name: { en: "N60", "zh-TW": "Other" } },
        { id: 59, name: { en: "N59" } },
    ]);
    assert.ok(!list.some((d) => d.id === 7));
});

test("429, 403 and empty replies are waited out", () => {
    assert.equal(refused(429, undefined), true);
    assert.equal(refused(403, undefined), true);
    assert.equal(refused(200, null), true);
    assert.equal(refused(200, {}), false);
    assert.equal(refused(500, undefined), false);
});

/** A fake clock, sleep and fetch; replies are taken in turn. */
function fake(replies) {
    let time = 1_000_000;
    const log = [];
    // Sleeps end in the order of their end times, as real timers do.
    const sleep = async (ms) => {
        log.push(["sleep", ms]);
        const until = time + ms;
        await new Promise((r) => setTimeout(r, ms / 1000));
        time = Math.max(time, until);
    };
    const fetch = async (url) => {
        log.push(["get", new URL(url).host, time]);
        const r = replies.shift() ?? { status: 200, body: {} };
        return { ok: r.status === 200, status: r.status, json: async () => r.body };
    };
    return { log, get: throttled({ fetch, sleep, now: () => time }) };
}

test("requests to one host keep the gap; other hosts do not wait for it", async () => {
    const { log, get } = fake([]);
    await get("https://a.example/1");
    await get("https://a.example/2");
    await get("https://b.example/1");
    const gets = log.filter((e) => e[0] === "get");
    assert.equal(gets[1][2] - gets[0][2], GAP_MS);
    assert.equal(gets[2][2], gets[1][2], "another host goes at once");
    assert.deepEqual(
        log.filter((e) => e[0] === "sleep"),
        [["sleep", GAP_MS]],
    );
});

test("calls made at the same time to one host still go one gap apart", async () => {
    const { log, get } = fake([]);
    await get("https://a.example/0");
    await Promise.all([
        get("https://a.example/1"),
        get("https://a.example/2"),
        get("https://b.example/1"),
    ]);
    const gets = log.filter((e) => e[0] === "get");
    const a = gets.filter((g) => g[1] === "a.example").map((g) => g[2]);
    assert.deepEqual(
        a.map((time) => time - a[0]),
        [0, GAP_MS, 2 * GAP_MS],
    );
    assert.equal(gets.find((g) => g[1] === "b.example")?.[2], a[0], "another host goes at once");
});

test("a refusal pauses before the next try, and the tries are limited", async () => {
    const { log, get } = fake([
        { status: 429 },
        { status: 403 },
        { status: 200, body: null },
        { status: 200, body: { ok: 1 } },
    ]);
    assert.deepEqual(await get("https://a.example/x"), { ok: 1 });
    const gets = log.filter((e) => e[0] === "get");
    assert.equal(gets.length, 4);
    for (let i = 1; i < gets.length; i++)
        assert.ok(gets[i][2] - gets[i - 1][2] >= PAUSE_MS + GAP_MS);
    const never = fake(Array.from({ length: 10 }, () => ({ status: 429 })));
    await assert.rejects(never.get("https://a.example/y"), /refused 4 times/);
    assert.equal(never.log.filter((e) => e[0] === "get").length, TRIES);
    const broken = fake([{ status: 500 }]);
    await assert.rejects(broken.get("https://a.example/z"), /HTTP 500/);
    assert.equal(broken.log.filter((e) => e[0] === "sleep").length, 0);
});
