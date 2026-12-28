import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import {
    sampleAchievements,
    sampleDetails,
    sampleHistory,
    sampleRows,
    sampleStats,
    sampleUi,
} from "./test/backend";
import { start } from "./test/start";
import type { Lang } from "./types";

type Backend = Awaited<ReturnType<typeof start>>["backend"];

/** The backend has another language now, for example from a restored backup. */
async function switchTo(backend: Backend, lang: Lang, withRows = false) {
    backend.state.ui.lang = lang;
    await act(() => backend.changed(withRows));
    await waitFor(() => expect(document.documentElement.lang).toBe(lang));
}

test("the language menu shows each language in its own name and sends the choice", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "設定…" })); // cjk-ok: zh-TW wording
    const dialog = within(screen.getByRole("dialog", { name: "設定" })); // cjk-ok: zh-TW wording
    const menu = dialog.getByRole<HTMLSelectElement>("combobox", { name: "語言" }); // cjk-ok: zh-TW wording
    expect(menu.value).toBe("system");
    expect([...menu.options].map((o) => o.text)).toEqual([
        "跟隨系統", // cjk-ok: zh-TW wording
        "English",
        "繁體中文", // cjk-ok: language name in its own language
        "日本語", // cjk-ok: language name in its own language
        "Deutsch",
        "한국어", // cjk-ok: language name in its own language
    ]);
    await user.selectOptions(menu, "Deutsch");
    await act(() => backend.changed(true));
    // The same window, now in German.
    expect(await screen.findByRole("dialog", { name: "Einstellungen" })).toBeTruthy();
    expect(dialog.getByRole("combobox", { name: "Sprache" })).toBe(menu);
    expect(menu.value).toBe("de");
    expect(menu.options[0]?.text).toBe("Wie System");
    expect(menu.options[2]?.text).toBe("繁體中文"); // cjk-ok: language name in its own language
    expect(screen.getByRole("button", { name: "Neu abrufen" })).toBeTruthy();
    await user.selectOptions(menu, "Wie System");
    expect(backend.actions()).toEqual([
        { type: "language", choice: "de" },
        { type: "language", choice: "system" },
    ]);
});

test("the store region menu sends the choice and leaves the language as it is", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("button", { name: "設定…" })); // cjk-ok: zh-TW wording
    const dialog = within(screen.getByRole("dialog", { name: "設定" })); // cjk-ok: zh-TW wording
    const menu = dialog.getByRole<HTMLSelectElement>("combobox", { name: "商店地區" }); // cjk-ok: zh-TW wording
    expect(menu.value).toBe("TW");
    expect([...menu.options].map((o) => o.text)).toEqual([
        "台灣（NT$）", // cjk-ok: zh-TW sample state
        "美國（$）", // cjk-ok: zh-TW sample state
        "歐元區（€）", // cjk-ok: zh-TW sample state
    ]);
    await user.selectOptions(menu, "美國（$）"); // cjk-ok: zh-TW sample state
    await act(() => backend.changed(true));
    expect(menu.value).toBe("US");
    const language = dialog.getByRole<HTMLSelectElement>("combobox", { name: "語言" }); // cjk-ok: zh-TW wording
    expect(language.value).toBe("system");
    expect(backend.actions()).toEqual([{ type: "region", region: "US" }]);
});

test("automatic backups can be turned off", async () => {
    const { backend, user } = await start(sampleUi({ lang: "en" }));
    await user.click(screen.getByRole("button", { name: "Settings…" }));
    const dialog = within(screen.getByRole("dialog", { name: "Settings" }));
    const box = dialog.getByRole<HTMLInputElement>("checkbox", {
        name: "Make a backup automatically once a day",
    });
    expect(box.checked).toBe(true);
    await user.click(box);
    expect(backend.actions()).toEqual([{ type: "automatic_backup", on: false }]);
    backend.state.ui.settings.automatic_backup = false;
    await act(() => backend.changed(false));
    expect(box.checked).toBe(false);
});

test("automatic update checks can be turned off, and a check can be asked for", async () => {
    const { backend, user } = await start(sampleUi({ lang: "en" }));
    await user.click(screen.getByRole("button", { name: "Settings…" }));
    const dialog = within(screen.getByRole("dialog", { name: "Settings" }));
    const auto = dialog.getByRole<HTMLInputElement>("checkbox", {
        name: "Check for updates automatically",
    });
    expect(auto.checked).toBe(true);
    await user.click(auto);
    expect(backend.actions()).toEqual([{ type: "auto_check", on: false }]);
    backend.state.ui.settings.auto_check = false;
    await act(() => backend.changed(false));
    expect(auto.checked).toBe(false);
    const release = backend.hold("check_update");
    const check = dialog.getByRole<HTMLButtonElement>("button", { name: "Check for updates now" });
    await user.click(check);
    expect(check.disabled).toBe(true);
    await act(async () => release());
    await waitFor(() => expect(check.disabled).toBe(false));
    expect(backend.args("check_update")).toEqual([{}]);
});

test("a new language changes the texts on screen but keeps a note being typed", async () => {
    const { backend, user } = await start(sampleUi(), sampleRows(200));
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary", { name: "詳細資料：Game 1" })); // cjk-ok: zh-TW wording
    const note = panel.getByRole<HTMLTextAreaElement>("textbox", { name: "備註" }); // cjk-ok: zh-TW wording
    // While an input method composes, the pause sends nothing, however slowly the keys go: the fake
    // backend keeps no notes, so a fetch after a save would show its empty comment instead. The
    // composition lasts to the end of the test (setup.ts ends it).
    fireEvent.compositionStart(note);
    await user.type(note, "half a sen");
    const search = screen.getByRole<HTMLInputElement>("searchbox", { name: "搜尋名稱" }); // cjk-ok: zh-TW wording
    await user.type(search, "ab");
    note.focus();
    const grid = screen.getByRole("grid", { name: "遊戲清單" }); // cjk-ok: zh-TW wording
    grid.scrollTop = 500;
    fireEvent.scroll(grid);
    expect(backend.actions()).toEqual([]);

    await switchTo(backend, "en");
    expect(screen.getByRole("textbox", { name: "Text" })).toBe(note);
    expect(note.value).toBe("half a sen");
    expect(document.activeElement).toBe(note);
    expect(screen.getByRole("searchbox", { name: "Search by name" })).toBe(search);
    expect(search.value).toBe("ab");
    expect(screen.getByRole("grid", { name: "List of games" })).toBe(grid);
    expect(grid.scrollTop).toBe(500);
    expect(screen.getByRole("complementary", { name: "Details: Game 1" })).toBeTruthy();
    expect(panel.getByRole("button", { name: "Fetch data again" })).toBeTruthy();
    expect(screen.queryByText("重新抓取")).toBeNull(); // cjk-ok: zh-TW wording
    await user.type(note, "tence");
    expect(note.value).toBe("half a sentence");
});

test("an open window stays open with what was typed in it", async () => {
    const { backend, user } = await start();
    await user.dblClick(screen.getByRole("gridcell", { name: "Game 2" }));
    const dialog = await screen.findByRole("dialog", { name: "編輯註記：Game 2" }); // cjk-ok: zh-TW wording
    const note = within(dialog).getByRole<HTMLTextAreaElement>("textbox");
    await user.type(note, "abc");
    await switchTo(backend, "ko", true);
    expect(screen.getByRole("dialog", { name: "메모 편집: Game 2" })).toBe(dialog); // cjk-ok: ko wording
    expect(within(dialog).getByRole("textbox", { name: "내용" })).toBe(note); // cjk-ok: ko wording
    expect(note.value).toBe("abc");
});

test.each(["Table", "Cards"] as const)("%s: the rows change without new rows", async (layout) => {
    const { backend } = await start(sampleUi({ layout }));
    await switchTo(backend, "en");
    if (layout === "Table") {
        const picture = screen.getByRole("button", { name: "Open Game 1 in the Steam library" });
        expect(picture.title).toBe("Click to open the game in the Steam library");
    } else {
        expect(screen.getAllByText("Reviews: 95% · 極度好評（1,234 則）")).toHaveLength(2); // cjk-ok: zh-TW sample state
        expect(screen.getAllByText("Score 72 · 想玩＊")).toHaveLength(2); // cjk-ok: zh-TW sample state
    }
});

test("texts that the backend words are fetched again", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    await panel.findAllByText("未解鎖"); // cjk-ok: zh-TW sample state
    backend.replies.get_details = () => ({ ...sampleDetails(1), score: "Reviews: 90 points" });
    backend.replies.get_achievements = () =>
        sampleAchievements().map((a) => ({ ...a, status: "Locked" }));
    await switchTo(backend, "en");
    expect(await panel.findByText("Reviews: 90 points")).toBeTruthy();
    expect(await panel.findAllByText("Locked")).toHaveLength(3);
    expect(panel.getByText("Hidden achievement")).toBeTruthy();

    await user.click(screen.getByRole("button", { name: "Statistics…" }));
    const dialog = await screen.findByRole("dialog", { name: "Statistics for the last 30 days" });
    await within(dialog).findByText("3.5 小時"); // cjk-ok: zh-TW sample state
    backend.replies.get_stats = () => ({ ...sampleStats(), total: "3,5 Std." });
    await switchTo(backend, "de");
    expect(await within(dialog).findByText("3,5 Std.")).toBeTruthy();
    expect(dialog.getAttribute("aria-label")).toBe("Spielstatistik der letzten 30 Tage");
});

test("statistics and history in English and German", async () => {
    const { backend, user } = await start(sampleUi({ lang: "en" }));
    const { play, price } = sampleHistory();
    if (!play || !price) throw new Error("the sample has both");
    backend.replies.get_details = () => ({
        ...sampleDetails(1),
        history: { play: { ...play, earlier: true, total: "3.0 hours" }, price },
    });
    backend.replies.get_stats = () => ({ ...sampleStats(), earlier: true, total: "3.5 hours" });
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const history = within(await screen.findByRole("region", { name: "History" }));
    expect(history.getByText("3.0 hours").parentElement?.textContent).toBe("Total: 3.0 hours");
    expect(history.getByText(/on which days earlier playtime was\. Times marked/)).toBeTruthy();
    expect(
        history.getByRole("img", { name: /^Bar chart: Playtime per week\. Most: / }),
    ).toBeTruthy();
    expect(history.getByText("Table of playtime per week")).toBeTruthy();
    expect(history.getByRole("img", { name: /^Step chart of the price\./ })).toBeTruthy();

    await user.click(screen.getByRole("button", { name: "Statistics…" }));
    const stats = within(await screen.findByRole("dialog"));
    expect(await stats.findByText(/next opened\. Times marked .* 30 days ago\.$/)).toBeTruthy();
    expect(stats.getByRole("heading", { name: "Total playtime per day" })).toBeTruthy();
    await user.click(stats.getByRole("button", { name: "All recorded" }));
    expect(await stats.findByText(/some of it may be from before recording began\.$/)).toBeTruthy();
    await switchTo(backend, "de");
    expect(stats.getByText("3.5 hours").parentElement?.textContent).toBe("Gesamt: 3.5 hours");
    expect(
        stats.getByRole("img", { name: /^Balkendiagramm: Gesamte Spielzeit pro Tag\./ }),
    ).toBeTruthy();
});

test("the number of selected games in English and German", async () => {
    const { backend, user } = await start(sampleUi({ lang: "en" }));
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    await user.keyboard("{Control>}");
    await user.click(screen.getByRole("gridcell", { name: "Game 2" }));
    await user.keyboard("{/Control}");
    expect(screen.getByText("2 games selected")).toBeTruthy();
    await user.click(screen.getByRole("button", { name: "Set status, rating and tags…" }));
    const dialog = within(screen.getByRole("dialog"));
    expect(dialog.getByText(/^What was set before for these 2 games is replaced/)).toBeTruthy();
    expect(dialog.getByRole("button", { name: "Apply to 2 games" })).toBeTruthy();
    await switchTo(backend, "de");
    expect(dialog.getByRole("button", { name: "Auf 2 Spiele anwenden" })).toBeTruthy();
    expect(dialog.getAllByRole("radio", { name: "Nicht ändern" })).toHaveLength(2);
});

test("the production code has no Chinese, Japanese or Korean texts", () => {
    const files = import.meta.glob<string>("./**/*.{ts,tsx}", {
        query: "?raw",
        import: "default",
        eager: true,
    });
    const found = Object.entries(files)
        .filter(([path]) => !/\.test\.|\/test\//.test(path))
        .flatMap(([path, source]) => {
            const code = source.replace(/\/\*[\s\S]*?\*\/|\/\/.*/g, "");
            const cjk =
                /[^"\n]*[\p{Script=Han}\p{Script=Hangul}\p{Script=Hiragana}\p{Script=Katakana}][^"\n]*/gu;
            return (code.match(cjk) ?? []).map((text) => `${path}: ${text}`);
        });
    // The names of the languages are the same in every language.
    expect(found).toEqual(
        ["繁體中文", "日本語", "한국어"].map((n) => `./SettingsDialog.tsx: ${n}`), // cjk-ok: language names in their own language
    );
});
