import { act, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import { App } from "./App";
import { fakeBackend, sampleRows, sampleUi } from "./test/backend";

const PATH = "C:\\文件\\備份.json";

async function openDialog() {
    const backend = fakeBackend(sampleUi(), sampleRows(1));
    Object.assign(backend.replies, {
        backup_path: () => PATH,
        export_backup: () => "已備份",
        check_backup: () => ["帳號：2 個", "註記：3 款"],
        restore_backup: () => "已還原",
    });
    const user = userEvent.setup();
    render(<App />);
    await user.click(await screen.findByRole("button", { name: "備份…" }));
    const dialog = await screen.findByRole("dialog", { name: "備份與還原" });
    const all = within(within(dialog).getByRole("region", { name: "全部資料" }));
    const input = all.getByLabelText("檔案");
    await waitFor(() => expect((input as HTMLInputElement).value).toBe(PATH));
    return { backend, user, dialog: within(dialog), all, input };
}

test("備份全部資料，並提醒檔案裡有什麼", async () => {
    const { backend, user, all } = await openDialog();
    expect(all.getByText(/Steam 帳號代號.*請不要公開分享/)).toBeTruthy();
    await user.click(all.getByRole("button", { name: "備份" }));
    expect((await all.findByRole("status")).textContent).toBe("已備份");
    expect(backend.args("export_backup")).toEqual([{ path: PATH }]);
});

test("還原前先檢查檔案、顯示摘要；改了路徑要重新檢查", async () => {
    const { backend, user, all, input } = await openDialog();
    expect(all.queryByRole("button", { name: "還原" })).toBeNull();
    await user.click(all.getByRole("button", { name: "檢查檔案" }));
    const items = await all.findAllByRole("listitem");
    expect(items.map((i) => i.textContent)).toEqual(["帳號：2 個", "註記：3 款"]);
    expect(backend.count("restore_backup")).toBe(0);

    await user.type(input, "2");
    expect(all.queryByRole("button", { name: "還原" })).toBeNull();
    await user.click(all.getByRole("button", { name: "檢查檔案" }));
    expect(backend.args("check_backup").at(-1)).toEqual({ path: `${PATH}2` });
    await user.click(await all.findByRole("button", { name: "還原" }));
    expect((await all.findByRole("status")).textContent).toBe("已還原");
    expect(all.queryByRole("button", { name: "還原" })).toBeNull();
});

test("檔案不能用時顯示原因，不能還原", async () => {
    const { backend, user, all } = await openDialog();
    backend.replies.check_backup = () => {
        throw "這不是本程式的備份檔";
    };
    await user.click(all.getByRole("button", { name: "檢查檔案" }));
    expect((await all.findByRole("status")).textContent).toBe("這不是本程式的備份檔");
    expect(all.queryByRole("button", { name: "還原" })).toBeNull();
});

test("註記的匯出匯入在同一個視窗", async () => {
    const { backend, user, dialog } = await openDialog();
    backend.replies.export_notes = () => "已匯出 1 款";
    const notes = within(dialog.getByRole("region", { name: "只有目前帳號的註記" }));
    await user.click(notes.getByRole("button", { name: "匯出" }));
    expect((await notes.findByRole("status")).textContent).toBe("已匯出 1 款");
});

/** 讓 command 等到呼叫 done 才結束。 */
function pending() {
    let done = (_: { ok: string } | { error: string }) => {};
    const reply = () =>
        new Promise<string>((resolve, reject) => {
            done = (r) => ("ok" in r ? resolve(r.ok) : reject(r.error));
        });
    return { reply, finish: (r: Parameters<typeof done>[0]) => act(async () => done(r)) };
}

test.each([
    { error: "還原失敗，現有資料另存在 C:\\before-restore.json" },
    { ok: "已還原，原本的資料另存在 C:\\before-restore.json" },
])("還原途中關掉視窗，結果顯示在主畫面，可以關掉：%o", async (result) => {
    const { backend, user, all } = await openDialog();
    const { reply, finish } = pending();
    backend.replies.restore_backup = reply;
    await user.click(all.getByRole("button", { name: "檢查檔案" }));
    await user.click(await all.findByRole("button", { name: "還原" }));
    await user.click(screen.getByRole("button", { name: "關閉" }));
    expect(screen.queryByRole("alert")).toBeNull();
    await finish(result);
    expect(screen.getByRole("alert").textContent).toContain(Object.values(result)[0]);
    await user.click(screen.getByRole("button", { name: "關閉這則訊息" }));
    expect(screen.queryByRole("alert")).toBeNull();
});

test("處理途中關掉再開視窗，仍不能按，結果顯示在原本那一區", async () => {
    const { backend, user, all } = await openDialog();
    const { reply, finish } = pending();
    backend.replies.export_backup = reply;
    await user.click(all.getByRole("button", { name: "備份" }));
    await user.click(screen.getByRole("button", { name: "關閉" }));
    await user.click(screen.getByRole("button", { name: "備份…" }));
    const section = (name: string) => within(screen.getByRole("region", { name }));
    for (const name of ["備份", "檢查檔案", "匯出", "匯入"]) {
        const button = screen.getByRole("button", { name }) as HTMLButtonElement;
        expect(button.disabled, name).toBe(true);
    }
    await finish({ ok: "已備份" });
    expect(section("全部資料").getByRole("status").textContent).toBe("已備份");
    expect(section("只有目前帳號的註記").queryByRole("status")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
    // 已經在視窗裡看過，關掉後不再顯示。
    await user.click(screen.getByRole("button", { name: "關閉" }));
    expect(screen.queryByText(/已備份/)).toBeNull();
});

test.each([
    ["備份", "export_backup"],
    ["匯出", "export_notes"],
    ["匯入", "import_notes"],
])("連按「%s」只送一次，結果是第一次的", async (name, cmd) => {
    const { backend, user } = await openDialog();
    const { reply, finish } = pending();
    backend.replies[cmd] = reply;
    await screen.findByDisplayValue("C:\\文件\\註記.json");
    await user.dblClick(screen.getByRole("button", { name }));
    expect(backend.count(cmd)).toBe(1);
    await finish({ ok: "完成" });
    expect(screen.getByText("完成")).toBeTruthy();
});

test("開始新的工作時清掉上次的結果", async () => {
    const { backend, user, all } = await openDialog();
    await user.click(all.getByRole("button", { name: "備份" }));
    await all.findByText("已備份");
    const { reply, finish } = pending();
    backend.replies.export_backup = reply;
    await user.click(all.getByRole("button", { name: "備份" }));
    expect(all.queryByRole("status")).toBeNull();
    await finish({ ok: "又備份了一次" });
    expect(all.getByRole("status").textContent).toBe("又備份了一次");
});
