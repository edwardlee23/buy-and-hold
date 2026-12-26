import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { enter, start } from "./test/start";

const undo = { type: "undo" };
const keys = { key: "z", ctrlKey: true };

test("Ctrl+Z undoes from the table, and only those keys do, once per press", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const table = screen.getByRole("grid");
    for (const other of [
        { ...keys, ctrlKey: false },
        { ...keys, shiftKey: true },
        { ...keys, altKey: true },
        { ...keys, metaKey: true },
        { ...keys, repeat: true },
        { ...keys, key: "y" },
    ]) {
        fireEvent.keyDown(table, other);
    }
    expect(backend.actions()).toEqual([]);
    // The page gets the capital letter with Caps Lock on. fireEvent returns false when the
    // browser's own undo is held back.
    expect(fireEvent.keyDown(table, { ...keys, key: "Z" })).toBe(false);
    fireEvent.keyDown(document.body, keys);
    await waitFor(() => expect(backend.actions()).toEqual([undo, undo]));
});

test("Ctrl+Z in a text field is the field's own undo", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const remark = await screen.findByRole("textbox", { name: "備註" }); // cjk-ok: zh-TW wording
    for (const field of [remark, screen.getByRole("searchbox")]) {
        field.focus();
        expect(fireEvent.keyDown(field, keys)).toBe(true);
    }
    expect(backend.actions()).toEqual([]);
});

test("Ctrl+Z right after a choice sends that first, and then takes it back", async () => {
    const { backend, user } = await start();
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const want = await screen.findByRole("radio", { name: "想玩" }); // cjk-ok: zh-TW wording
    fireEvent.click(want);
    fireEvent.keyDown(want, keys);
    await waitFor(() => expect(backend.actions()).toHaveLength(2));
    expect(backend.actions()).toMatchObject([
        { type: "save_note", change: { status: "want" } },
        undo,
    ]);
});

/** A dialog shows what it read when it opened, so its content would not follow. */
test("Ctrl+Z does nothing while a dialog is open", async () => {
    const { backend, user } = await start();
    await user.dblClick(screen.getByRole("gridcell", { name: "Game 1" }));
    const dialog = within(await screen.findByRole("dialog"));
    fireEvent.keyDown(dialog.getByRole("radio", { name: "想玩" }), keys); // cjk-ok: zh-TW wording
    await user.click(dialog.getByRole("button", { name: "關閉" })); // cjk-ok: zh-TW wording
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(backend.actions()).toEqual([]);
});

test("the saves of one open remark carry the same number, another editor's a new one", async () => {
    const { backend, user } = await start();
    const type = async (text: string, sent: number) => {
        const field = await screen.findByRole("textbox", { name: "備註" }); // cjk-ok: zh-TW wording
        enter(field, text);
        await waitFor(() => expect(backend.actions()).toHaveLength(sent));
    };
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    await type("a", 1);
    await type("b", 2);
    await user.click(screen.getByRole("gridcell", { name: "Game 2" }));
    await screen.findByRole("complementary", { name: /Game 2/ });
    await type("a", 3);
    const editors = backend.actions().map((a) => a.type === "save_note" && a.editor);
    expect(editors[0]).toEqual(expect.any(Number));
    expect(editors[1]).toBe(editors[0]);
    expect(editors[2]).toEqual(expect.any(Number));
    expect(editors[2]).not.toBe(editors[0]);
});
