import { act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import { App } from "./App";
import { setLang } from "./i18n";
import { fakeBackend, sampleRows, sampleUi } from "./test/backend";
import type { MigrationReport } from "./types";

const REPORT: MigrationReport = {
    notes: 12,
    play_records: 345,
    price_records: 67,
    damaged: [],
    key_failed: false,
};

/** Opens the app while old data waits for a decision. */
async function pending(
    report: Partial<MigrationReport> = {},
    move = "搬移", // cjk-ok: zh-TW wording
) {
    const backend = fakeBackend(sampleUi(), sampleRows(2));
    Object.assign(backend.replies, {
        get_migration: () => "pending",
        run_migration: () => ({ ...REPORT, ...report }),
        skip_migration: () => null,
    });
    const user = userEvent.setup();
    render(<App />);
    await screen.findByRole("button", { name: move });
    return { backend, user };
}

const click = (user: ReturnType<typeof userEvent.setup>, name: string) =>
    user.click(screen.getByRole("button", { name }));

test("only the migration is shown until the user decides", async () => {
    const { backend } = await pending();
    expect(screen.getByRole("region", { name: "搬移舊資料" })).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(screen.getByText(/舊資料會留在原處.*之後不會再詢問/)).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(screen.queryByRole("grid")).toBeNull();
    expect(backend.count("get_ui")).toBe(0);
    expect(backend.count("run_migration")).toBe(0);
});

test("after the migration the counts are shown, then the normal screen", async () => {
    const { backend, user } = await pending();
    const release = backend.hold("run_migration");
    await click(user, "搬移"); // cjk-ok: zh-TW wording
    expect(screen.getByRole("status").textContent).toContain("搬移中"); // cjk-ok: zh-TW wording
    for (const name of [
        "搬移", // cjk-ok: zh-TW wording
        "略過", // cjk-ok: zh-TW wording
    ]) {
        expect(screen.getByRole<HTMLButtonElement>("button", { name }).disabled).toBe(true);
    }
    await act(async () => release());
    const done = await screen.findByText(/12 筆註記/); // cjk-ok: zh-TW wording
    expect(done.textContent).toContain("345 筆遊玩紀錄"); // cjk-ok: zh-TW wording
    expect(done.textContent).toContain("67 筆價格紀錄"); // cjk-ok: zh-TW wording
    expect(screen.queryByText(/API key/)).toBeNull();
    expect(screen.queryByText(/損壞/)).toBeNull(); // cjk-ok: zh-TW wording
    await click(user, "開始使用"); // cjk-ok: zh-TW wording
    expect(await screen.findByRole("grid")).toBeTruthy();
    expect(backend.count("run_migration")).toBe(1);
});

test("damaged items and a missing key are named", async () => {
    const { user } = await pending({ damaged: ["history", "cache"], key_failed: true });
    await click(user, "搬移"); // cjk-ok: zh-TW wording
    const history = await screen.findByText(/遊玩與價格紀錄：/); // cjk-ok: zh-TW wording
    expect(history.textContent).toContain(".bak");
    expect(screen.getByText(/快取：/).textContent).not.toContain(".bak"); // cjk-ok: zh-TW wording
    expect(screen.getByText(/重新輸入/).textContent).toContain("API key"); // cjk-ok: zh-TW wording
});

test("a failure shows the reason and can be retried", async () => {
    const { backend, user } = await pending();
    const works = backend.replies.run_migration;
    backend.replies.run_migration = () => Promise.reject("old version running");
    await click(user, "搬移"); // cjk-ok: zh-TW wording
    expect((await screen.findByRole("alert")).textContent).toContain("old version running");
    if (works) backend.replies.run_migration = works;
    await click(user, "重試"); // cjk-ok: zh-TW wording
    await screen.findByText(/12 筆註記/); // cjk-ok: zh-TW wording
    expect(screen.queryByRole("alert")).toBeNull();
});

test("skipping after a failure opens the normal screen", async () => {
    const { backend, user } = await pending();
    backend.replies.run_migration = () => Promise.reject("the disk is full");
    await click(user, "搬移"); // cjk-ok: zh-TW wording
    await screen.findByRole("alert");
    await click(user, "略過"); // cjk-ok: zh-TW wording
    expect(await screen.findByRole("grid")).toBeTruthy();
    expect(backend.count("skip_migration")).toBe(1);
});

test("a failed skip shows the reason and stays", async () => {
    const { backend, user } = await pending();
    backend.replies.skip_migration = () => Promise.reject("cannot create folder");
    await click(user, "略過"); // cjk-ok: zh-TW wording
    expect((await screen.findByRole("alert")).textContent).toContain("cannot create folder");
    expect(screen.getByRole("button", { name: "搬移" })).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(screen.queryByRole("grid")).toBeNull();
});

test("the window can be closed while the migration is pending", async () => {
    const { backend } = await pending();
    await act(() => backend.closing());
    await waitFor(() => expect(backend.count("finish_close")).toBe(1));
});

test("the reason is shown when the backend does not answer", async () => {
    const backend = fakeBackend(sampleUi(), sampleRows(2));
    backend.replies.get_migration = () => Promise.reject("no response");
    render(<App />);
    expect(await screen.findByText(/無法連上程式後端：no response/)).toBeTruthy(); // cjk-ok: zh-TW wording
});

test("before there is any state the window is in the language of the start", async () => {
    setLang("en");
    const { user } = await pending({ notes: 1, damaged: ["settings", "thumbs"] }, "Move");
    expect(screen.getByRole("heading", { name: "Move the old data" })).toBeTruthy();
    expect(screen.getByText(/^“Skip” starts with empty data/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Skip" })).toBeTruthy();
    await click(user, "Move");
    const done = await screen.findByText(/^The data was moved\./);
    expect(done.textContent).toContain("Notes: 1; playtime records: 345; price records: 67.");
    expect(screen.getByText(/^Settings: the defaults are used; .*\.bak/)).toBeTruthy();
    expect(screen.getByText("Images: they will be downloaded again.")).toBeTruthy();
});

test("the failure of the backend is told in the language of the start", async () => {
    setLang("de");
    const backend = fakeBackend(sampleUi(), sampleRows(2));
    backend.replies.get_migration = () => Promise.reject("x");
    render(<App />);
    expect(screen.getByText("Wird geladen …")).toBeTruthy();
    expect(await screen.findByText("Das Backend der App ist nicht erreichbar: x")).toBeTruthy();
});
