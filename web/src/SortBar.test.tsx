import { screen, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { start } from "./test/start";

test("each sort control has a name and a hint, and the direction is in words", async () => {
    await start();
    const first = within(screen.getByRole("group", { name: "好評%" })); // cjk-ok: zh-TW wording
    const second = within(screen.getByRole("group", { name: "名稱" })); // cjk-ok: zh-TW wording
    const names = (group: typeof first) =>
        group
            .getAllByRole("button")
            .map((b) => [b.textContent, b.getAttribute("aria-label") ?? "", b.title]);
    expect(names(first)).toEqual([
        ["由高到低", "由高到低。切換方向", "切換方向"], // cjk-ok: zh-TW wording
        ["→", "往後移", "往後移"], // cjk-ok: zh-TW wording
        ["✕", "移除這一層", "移除這一層"], // cjk-ok: zh-TW wording
    ]);
    expect(names(second)).toEqual([
        ["←", "往前移", "往前移"], // cjk-ok: zh-TW wording
        ["A 到 Z", "A 到 Z。切換方向", "切換方向"], // cjk-ok: zh-TW wording
        ["✕", "移除這一層", "移除這一層"], // cjk-ok: zh-TW wording
    ]);
    expect(first.getByRole("button", { name: "由高到低。切換方向" })).toBeTruthy(); // cjk-ok: zh-TW wording
    expect(second.getByRole("button", { name: "往前移" })).toBeTruthy(); // cjk-ok: zh-TW wording
});
