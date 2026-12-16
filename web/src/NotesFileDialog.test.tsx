import { screen, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { start } from "./test/start";

test("註記匯出與匯入各自送到對應的 command", async () => {
    const { backend, user } = await start();
    backend.replies.export_notes = () => "已匯出";
    backend.replies.import_notes = () => "已匯入";
    backend.replies.backup_path = () => "C:\\文件\\備份.json";
    await user.click(screen.getByRole("button", { name: "備份…" }));
    const section = within(screen.getByRole("region", { name: "只有目前帳號的註記" }));
    await section.findByDisplayValue("C:\\文件\\註記.json");
    await user.click(section.getByRole("button", { name: "匯出" }));
    expect((await section.findByRole("status")).textContent).toBe("已匯出");
    expect(backend.count("import_notes")).toBe(0);
    await user.click(section.getByRole("button", { name: "匯入" }));
    await section.findByText("已匯入");
    const path = "C:\\文件\\註記.json";
    expect(backend.args("export_notes")).toEqual([{ path }]);
    expect(backend.args("import_notes")).toEqual([{ path }]);
});
