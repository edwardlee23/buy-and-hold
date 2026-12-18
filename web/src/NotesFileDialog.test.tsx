import { screen, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { start } from "./test/start";

test("notes export and import each go to their own command", async () => {
    const { backend, user } = await start();
    backend.replies.export_notes = () => "Exported";
    backend.replies.import_notes = () => "Imported";
    backend.replies.backup_path = () => "C:\\文件\\備份.json"; // cjk-ok: non-ASCII path sample
    await user.click(screen.getByRole("button", { name: "備份…" })); // cjk-ok: zh-TW wording
    const section = within(screen.getByRole("region", { name: "只有目前帳號的註記" })); // cjk-ok: zh-TW wording
    await section.findByDisplayValue("C:\\文件\\註記.json"); // cjk-ok: non-ASCII path sample
    await user.click(section.getByRole("button", { name: "匯出" })); // cjk-ok: zh-TW wording
    expect((await section.findByRole("status")).textContent).toBe("Exported");
    expect(backend.count("import_notes")).toBe(0);
    await user.click(section.getByRole("button", { name: "匯入" })); // cjk-ok: zh-TW wording
    await section.findByText("Imported");
    const path = "C:\\文件\\註記.json"; // cjk-ok: non-ASCII path sample
    expect(backend.args("export_notes")).toEqual([{ path }]);
    expect(backend.args("import_notes")).toEqual([{ path }]);
});
