import { act, cleanup, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { expect, test } from "vitest";
import { App } from "./App";
import { fakeBackend, sampleRows, sampleUi } from "./test/backend";

const PATH = "C:\\文件\\備份.json"; // cjk-ok: non-ASCII path sample

const AUTOMATIC = [
    { path: "C:\\data\\backups\\b.json", date: "2026-12-26 09:30" },
    { path: "C:\\data\\backups\\a.json", date: "2026-12-25 10:00" },
];

async function openDialog(automatic: () => typeof AUTOMATIC = () => []) {
    const backend = fakeBackend(sampleUi(), sampleRows(1));
    Object.assign(backend.replies, {
        backup_path: () => PATH,
        automatic_backups: automatic,
        export_backup: () => "Backed up",
        check_backup: () => ["Accounts: 2", "Notes: 3 games"],
        restore_backup: () => "Restored",
    });
    const user = userEvent.setup();
    render(<App />);
    await user.click(await screen.findByRole("button", { name: "備份…" })); // cjk-ok: zh-TW wording
    const dialog = await screen.findByRole("dialog", { name: "備份與還原" }); // cjk-ok: zh-TW wording
    const all = within(within(dialog).getByRole("region", { name: "全部資料" })); // cjk-ok: zh-TW wording
    const input = all.getByLabelText("檔案"); // cjk-ok: zh-TW wording
    await waitFor(() => expect((input as HTMLInputElement).value).toBe(PATH));
    return { backend, user, dialog: within(dialog), all, input };
}

test("backs up all data and tells what the file holds", async () => {
    const { backend, user, all } = await openDialog();
    expect(all.getByText(/Steam 帳號代號.*目標價.*好友.*請不要公開分享/)).toBeTruthy(); // cjk-ok: zh-TW wording
    await user.click(all.getByRole("button", { name: "備份" })); // cjk-ok: zh-TW wording
    expect((await all.findByRole("status")).textContent).toBe("Backed up");
    expect(backend.args("export_backup")).toEqual([{ path: PATH }]);
});

test("checks the file and shows a summary before restoring; a changed path needs a new check", async () => {
    const { backend, user, all, input } = await openDialog();
    expect(all.queryByRole("button", { name: "還原" })).toBeNull(); // cjk-ok: zh-TW wording
    await user.click(all.getByRole("button", { name: "檢查檔案" })); // cjk-ok: zh-TW wording
    const items = await all.findAllByRole("listitem");
    expect(items.map((i) => i.textContent)).toEqual(["Accounts: 2", "Notes: 3 games"]);
    expect(backend.count("restore_backup")).toBe(0);

    await user.type(input, "2");
    expect(all.queryByRole("button", { name: "還原" })).toBeNull(); // cjk-ok: zh-TW wording
    await user.click(all.getByRole("button", { name: "檢查檔案" })); // cjk-ok: zh-TW wording
    expect(backend.args("check_backup").at(-1)).toEqual({ path: `${PATH}2` });
    await user.click(await all.findByRole("button", { name: "還原" })); // cjk-ok: zh-TW wording
    expect((await all.findByRole("status")).textContent).toBe("Restored");
    expect(all.queryByRole("button", { name: "還原" })).toBeNull(); // cjk-ok: zh-TW wording
});

test("picking an automatic backup fills in its path for the check", async () => {
    const { backend, user, all, input } = await openDialog(() => AUTOMATIC);
    const menu = await all.findByRole<HTMLSelectElement>("combobox", { name: "自動備份" }); // cjk-ok: zh-TW wording
    expect([...menu.options].map((o) => o.text)).toEqual([
        "選擇日期…", // cjk-ok: zh-TW wording
        "2026-12-26 09:30",
        "2026-12-25 10:00",
    ]);
    expect(menu.selectedIndex).toBe(0);
    await user.click(all.getByRole("button", { name: "檢查檔案" })); // cjk-ok: zh-TW wording
    await all.findByRole("button", { name: "還原" }); // cjk-ok: zh-TW wording

    await user.selectOptions(menu, "2026-12-25 10:00");
    expect((input as HTMLInputElement).value).toBe(AUTOMATIC[1]?.path);
    expect(menu.selectedIndex).toBe(2);
    expect(all.queryByRole("button", { name: "還原" })).toBeNull(); // cjk-ok: zh-TW wording
    await user.click(all.getByRole("button", { name: "檢查檔案" })); // cjk-ok: zh-TW wording
    expect(backend.args("check_backup").at(-1)).toEqual({ path: AUTOMATIC[1]?.path });

    await user.type(input, "2");
    expect(menu.selectedIndex, "another file now").toBe(0);
});

test("another file cannot be chosen while one is checked", async () => {
    const { backend, user, all, input } = await openDialog(() => AUTOMATIC);
    const menu = await all.findByRole<HTMLSelectElement>("combobox", { name: "自動備份" }); // cjk-ok: zh-TW wording
    const release = backend.hold("check_backup");
    await user.click(all.getByRole("button", { name: "檢查檔案" })); // cjk-ok: zh-TW wording
    await user.type(input, "2");
    await user.selectOptions(menu, "2026-12-25 10:00");
    expect((input as HTMLInputElement).value).toBe(PATH);
    await act(async () => release());
    // The path shown is that of the summary.
    expect(await all.findByRole("button", { name: "還原" })).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(backend.args("check_backup")).toEqual([{ path: PATH }]);
    await user.type(input, "2");
    expect((input as HTMLInputElement).value).toBe(`${PATH}2`);
});

test("without automatic backups there is no menu; a problem with the list is shown", async () => {
    const { all } = await openDialog();
    expect(all.queryByRole("combobox")).toBeNull();
    cleanup();
    const failed = await openDialog(() => {
        throw "The folder cannot be read";
    });
    expect(await failed.all.findByText("The folder cannot be read")).toBeTruthy();
    expect(failed.all.queryByRole("combobox")).toBeNull();
});

test("an unusable file shows the reason and cannot be restored", async () => {
    const { backend, user, all } = await openDialog();
    backend.replies.check_backup = () => {
        throw "Not a backup of this app";
    };
    await user.click(all.getByRole("button", { name: "檢查檔案" })); // cjk-ok: zh-TW wording
    expect((await all.findByRole("status")).textContent).toBe("Not a backup of this app");
    expect(all.queryByRole("button", { name: "還原" })).toBeNull(); // cjk-ok: zh-TW wording
});

test("notes export and import are in the same dialog", async () => {
    const { backend, user, dialog } = await openDialog();
    backend.replies.export_notes = () => "Exported 1 game";
    const notes = within(dialog.getByRole("region", { name: "只有目前帳號的註記" })); // cjk-ok: zh-TW wording
    await user.click(notes.getByRole("button", { name: "匯出" })); // cjk-ok: zh-TW wording
    expect((await notes.findByRole("status")).textContent).toBe("Exported 1 game");
});

/** Makes a command wait until done is called. */
function pending() {
    let done = (_: { ok: string } | { error: string }) => {};
    const reply = () =>
        new Promise<string>((resolve, reject) => {
            done = (r) => ("ok" in r ? resolve(r.ok) : reject(r.error));
        });
    return { reply, finish: (r: Parameters<typeof done>[0]) => act(async () => done(r)) };
}

test.each([
    { error: "Restore failed; the current data was saved in C:\\before-restore.json" },
    { ok: "Restored; the previous data was saved in C:\\before-restore.json" },
])("dialog closed mid-restore: result on the main screen, closable: %o", async (result) => {
    const { backend, user, all } = await openDialog();
    const { reply, finish } = pending();
    backend.replies.restore_backup = reply;
    await user.click(all.getByRole("button", { name: "檢查檔案" })); // cjk-ok: zh-TW wording
    await user.click(await all.findByRole("button", { name: "還原" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "關閉" })); // cjk-ok: zh-TW wording
    expect(screen.queryByRole("alert")).toBeNull();
    await finish(result);
    expect(screen.getByRole("alert").textContent).toContain(Object.values(result)[0]);
    await user.click(screen.getByRole("button", { name: "關閉這則訊息" })); // cjk-ok: zh-TW wording
    expect(screen.queryByRole("alert")).toBeNull();
});

test("closed and reopened during a job, the buttons stay disabled and the result shows in its own section", async () => {
    const { backend, user, all } = await openDialog();
    const { reply, finish } = pending();
    backend.replies.export_backup = reply;
    await user.click(all.getByRole("button", { name: "備份" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "關閉" })); // cjk-ok: zh-TW wording
    await user.click(screen.getByRole("button", { name: "備份…" })); // cjk-ok: zh-TW wording
    const section = (name: string) => within(screen.getByRole("region", { name }));
    for (const name of [
        "備份", // cjk-ok: zh-TW wording
        "檢查檔案", // cjk-ok: zh-TW wording
        "匯出", // cjk-ok: zh-TW wording
        "匯入", // cjk-ok: zh-TW wording
    ]) {
        const button = screen.getByRole("button", { name }) as HTMLButtonElement;
        expect(button.disabled, name).toBe(true);
    }
    await finish({ ok: "Backed up" });
    expect(section("全部資料").getByRole("status").textContent).toBe("Backed up"); // cjk-ok: zh-TW wording
    expect(section("只有目前帳號的註記").queryByRole("status")).toBeNull(); // cjk-ok: zh-TW wording
    expect(screen.queryByRole("alert")).toBeNull();
    // Already seen in the dialog, so not shown again after closing.
    await user.click(screen.getByRole("button", { name: "關閉" })); // cjk-ok: zh-TW wording
    expect(screen.queryByText(/Backed up/)).toBeNull();
});

test.each([
    ["備份", "export_backup"], // cjk-ok: zh-TW wording
    ["匯出", "export_notes"], // cjk-ok: zh-TW wording
    ["匯入", "import_notes"], // cjk-ok: zh-TW wording
] as const)("pressing %s repeatedly sends it once; the first result shows", async (name, cmd) => {
    const { backend, user } = await openDialog();
    const { reply, finish } = pending();
    backend.replies[cmd] = reply;
    await screen.findByDisplayValue("C:\\文件\\註記.json"); // cjk-ok: non-ASCII path sample
    await user.dblClick(screen.getByRole("button", { name }));
    expect(backend.count(cmd)).toBe(1);
    await finish({ ok: "Done" });
    expect(screen.getByText("Done")).toBeTruthy();
});

test("starting a new job clears the last result", async () => {
    const { backend, user, all } = await openDialog();
    await user.click(all.getByRole("button", { name: "備份" })); // cjk-ok: zh-TW wording
    await all.findByText("Backed up");
    const { reply, finish } = pending();
    backend.replies.export_backup = reply;
    await user.click(all.getByRole("button", { name: "備份" })); // cjk-ok: zh-TW wording
    expect(all.queryByRole("status")).toBeNull();
    await finish({ ok: "Backed up again" });
    expect(all.getByRole("status").textContent).toBe("Backed up again");
});
