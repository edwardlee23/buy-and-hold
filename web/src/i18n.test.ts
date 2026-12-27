import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { around, lookup, SLOT, setLang, startLang, t } from "./i18n";

const SAMPLE = {
    en: {
        games: { one: "{count} game", other: "{count} games" },
        named: "{name} in {place}",
        english_only: "Only {name}",
    },
    "zh-TW": { games: { other: "{count} 款" }, named: "{place}的{name}" }, // cjk-ok: zh-TW sample without plurals
    ja: {},
    de: { games: { one: "{count} Spiel", other: "{count} Spiele" } },
    ko: {},
};

// The same rules as in src/i18n.rs.
test("plurals follow the count", () => {
    const shown = (lang: "en" | "zh-TW" | "de") =>
        [0, 1, 2].map((count) => lookup(SAMPLE, lang, "games", { count }));
    expect(shown("en")).toEqual(["0 games", "1 game", "2 games"]);
    expect(shown("zh-TW")).toEqual(["0 款", "1 款", "2 款"]); // cjk-ok: zh-TW sample
    expect(shown("de")).toEqual(["0 Spiele", "1 Spiel", "2 Spiele"]);
    expect(lookup(SAMPLE, "en", "games", { level: 1, count: "3" })).toBe("3 games");
    expect(lookup(SAMPLE, "en", "games", { count: "1" })).toBe("1 game");
});

test("values are filled in once", () => {
    const params = { name: "{place}", place: "$& {x}" };
    expect(lookup(SAMPLE, "en", "named", params)).toBe("{place} in $& {x}");
    expect(lookup(SAMPLE, "zh-TW", "named", params)).toBe("$& {x}的{place}"); // cjk-ok: zh-TW sample
    expect(lookup(SAMPLE, "en", "named", { name: "a" })).toBe("a in {place}");
    expect(lookup(SAMPLE, "en", "named")).toBe("{name} in {place}");
    // Not the things that every object has.
    expect(lookup({ ...SAMPLE, en: { a: "{constructor}" } }, "en", "a", {})).toBe("{constructor}");
});

test("a missing text falls back to English, then to the key", () => {
    expect(lookup(SAMPLE, "ko", "english_only", { name: "x" })).toBe("Only x");
    expect(lookup(SAMPLE, "ko", "no.such.key")).toBe("no.such.key");
    expect(lookup(SAMPLE, "ko", "constructor")).toBe("constructor");
});

test("the language decides the texts and the language of the page", () => {
    setLang("en");
    expect(t("bulk.selected", { count: 1 })).toBe("1 game selected");
    expect(t("bulk.selected", { count: 2 })).toBe("2 games selected");
    expect(document.documentElement.lang).toBe("en");
    setLang("ja");
    expect(t("bulk.selected", { count: 1 })).toBe("1 本を選択中"); // cjk-ok: ja wording
    expect(document.documentElement.lang).toBe("ja");
});

test("the questions about many games name the button that takes the change back", () => {
    for (const lang of ["en", "zh-TW", "ja", "de", "ko"] as const) {
        setLang(lang);
        for (const count of [1, 2]) {
            expect(t("bulk.warning", { count })).toContain(t("toolbar.undo"));
            expect(t("my_tags.delete_ask", { tag: "Deck", count })).toContain(t("toolbar.undo"));
        }
    }
});

test("around gives the text on both sides of a value", () => {
    setLang("en");
    expect(around(t("filter.hours_min", { value: SLOT }))).toEqual([
        "Playtime: at least ",
        " hours",
    ]);
    setLang("de");
    expect(around(t("filter.year_from", { value: SLOT }))).toEqual(["Erschienen ab ", ""]);
});

test("an unknown key does not compile", () => {
    // @ts-expect-error: checked by tsc, which also reads the tests
    const key: Parameters<typeof t>[0] = "no.such.key";
    expect([key].map((k) => t.call(null, k))).toEqual(["no.such.key"]);
});

beforeEach(() => {
    window.startLang = undefined;
});

afterEach(() => {
    window.startLang = undefined;
});

test("the page starts in the language that the program tells it", async () => {
    expect(startLang()).toBe("en");
    window.startLang = "fr";
    expect(startLang()).toBe("en");
    window.startLang = "ko";
    expect(startLang()).toBe("ko");
    vi.resetModules();
    const fresh = await import("./i18n");
    expect(document.documentElement.lang).toBe("ko");
    expect(fresh.lookup(SAMPLE, "en", "x")).toBe("x");
});
