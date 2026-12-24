import { act, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleDetails } from "./test/backend";
import { enter, start } from "./test/start";
import type { Action, Note, NoteChange } from "./types";

/**
 * The details panel of Game 1 open; the backend saves notes by the rules of NoteChange, and saving
 * fails while fail is set.
 */
async function open() {
    const { backend, user } = await start();
    const control = { fail: false };
    const note: Note = { status: null, rating: null, text: "" };
    const save = (change: NoteChange) => {
        Object.assign(note, change);
        if (!note.text.trim()) note.text = "";
    };
    backend.replies.act = ({ action }) => {
        const a = action as Action;
        const ok = !control.fail;
        if (ok && (a.type === "save_note" || a.type === "bulk_note")) save(a.change);
        return { version: backend.version(), ok };
    };
    backend.replies.get_details = () => {
        const details = { ...sampleDetails(1), version: backend.version() };
        if (details.note) details.note.note = { ...note };
        return details;
    };
    backend.replies.get_note = () => ({
        account: 1,
        id: 1,
        name: "Game 1",
        note: { ...note },
        tags: [],
    });
    /** Waits until the nth action is sent; refresh then makes the panel fetch its data again. */
    const sent = (n: number) => waitFor(() => expect(backend.actions()).toHaveLength(n));
    const refresh = async () => {
        const before = backend.count("get_details");
        await act(() => backend.changed(true));
        await waitFor(() => expect(backend.count("get_details")).toBe(before + 1));
        await act(async () => {});
    };
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    const dialog = () => within(screen.getByRole("dialog"));
    const text = panel.getByRole("textbox", { name: "備註" }) as HTMLTextAreaElement; // cjk-ok: zh-TW wording
    const checked = (name: string) =>
        (panel.getByRole("radio", { name }) as HTMLInputElement).checked;
    const bulk = async (name: string) => {
        act(() => screen.getByRole("grid").focus());
        await user.keyboard("{Control>}a{/Control}");
        await user.click(screen.getByRole("button", { name: "設定狀態、自評與標籤…" })); // cjk-ok: zh-TW wording
        await user.click(dialog().getByRole("radio", { name }));
        await user.click(dialog().getByRole("button", { name: "套用到 2 款" })); // cjk-ok: zh-TW wording
    };
    return {
        backend,
        user,
        control,
        note,
        save,
        sent,
        refresh,
        panel,
        dialog,
        text,
        checked,
        bulk,
    };
}

test("a comment that was not saved and was rewritten in the notes dialog is not sent in its old form after a rating change", async () => {
    const { user, control, note, sent, refresh, panel, dialog, text } = await open();
    control.fail = true;
    enter(text, "old");
    await sent(1);
    await refresh();
    control.fail = false;
    await user.dblClick(screen.getByRole("gridcell", { name: "Game 1" }));
    await screen.findByRole("dialog");
    enter(dialog().getByRole("textbox", { name: "備註" }), "A long rewritten review"); // cjk-ok: zh-TW wording
    await user.click(dialog().getByRole("button", { name: "關閉" })); // cjk-ok: zh-TW wording
    await waitFor(() => expect(note.text).toBe("A long rewritten review"));
    await refresh();
    expect(text.value).toBe("A long rewritten review");
    await user.click(panel.getByRole("radio", { name: "★★" }));
    await waitFor(() => expect(note.rating).toBe(2));
    expect(note).toEqual({ status: null, rating: 2, text: "A long rewritten review" });
});

test("a status that was not saved and was changed by multi-selection is not sent in its old form after typing a comment", async () => {
    const { user, control, note, sent, refresh, panel, text, checked, bulk } = await open();
    control.fail = true;
    await user.click(panel.getByRole("radio", { name: "想玩" })); // cjk-ok: zh-TW wording
    await sent(1);
    control.fail = false;
    await bulk("玩到一半"); // cjk-ok: zh-TW wording
    await sent(2);
    await refresh();
    expect(checked("玩到一半")).toBe(true); // cjk-ok: zh-TW wording
    await user.type(text, "x");
    await sent(3);
    expect(note).toEqual({ status: "playing", rating: null, text: "x" });
});

test("a saved status is not sent again, even before the panel fetches its data again", async () => {
    const { backend, user, note, sent, refresh, panel, text, checked, bulk } = await open();
    await user.click(panel.getByRole("radio", { name: "想玩" })); // cjk-ok: zh-TW wording
    await sent(1);
    await refresh();
    await bulk("玩到一半"); // cjk-ok: zh-TW wording
    await sent(2);
    await user.type(text, "x");
    await sent(3);
    expect(backend.actions()[2]).toMatchObject({ change: { text: "x" } });
    expect(note).toEqual({ status: "playing", rating: null, text: "x" });
    await refresh();
    expect(checked("玩到一半")).toBe(true); // cjk-ok: zh-TW wording
});

test.each([
    ["想玩", "玩到一半"], // cjk-ok: zh-TW wording
    ["★★", "★★★★"],
])('a saved "%s" changed to "%s" elsewhere updates the panel', async (from, to) => {
    const { user, sent, refresh, panel, checked, bulk } = await open();
    await user.click(panel.getByRole("radio", { name: from }));
    await sent(1);
    await refresh();
    await bulk(to);
    await sent(2);
    await refresh();
    expect(checked(to)).toBe(true);
});

test('picking "not set" for status or rating clears it', async () => {
    const { user, note, save, sent, refresh, panel, backend } = await open();
    save({ status: "want", rating: 2 });
    await refresh();
    for (const [group, field] of [
        ["狀態", "status"], // cjk-ok: zh-TW wording
        ["自評", "rating"], // cjk-ok: zh-TW wording
    ] as const) {
        const box = within(panel.getByRole("group", { name: group }));
        const before = backend.actions().length;
        await user.click(box.getByRole("radio", { name: "未設定" })); // cjk-ok: zh-TW wording
        await sent(before + 1);
        expect(backend.actions().at(-1)).toMatchObject({ change: { [field]: null } });
    }
    expect(note).toEqual({ status: null, rating: null, text: "" });
});

test("the last save succeeded and saving fails before the panel updates: the input stays after the update and is sent with the next change", async () => {
    const { user, control, note, sent, refresh, panel, text } = await open();
    await user.type(text, "A");
    await sent(1);
    control.fail = true;
    await user.type(text, "B");
    await sent(2);
    // By now the backend value has changed from empty to "A", saved by this panel, not changed
    // elsewhere.
    await refresh();
    expect(text.value).toBe("AB");
    control.fail = false;
    await user.click(panel.getByRole("radio", { name: "★★" }));
    await sent(3);
    expect(note).toEqual({ status: null, rating: 2, text: "AB" });
});

test("changing the next field while the previous one is still saving: nothing is sent again, and the input stays if the previous one fails", async () => {
    const { backend, user, control, note, sent, refresh, panel, text } = await open();
    control.fail = true;
    const release = backend.hold("act");
    enter(text, "Review");
    await sent(1);
    await user.click(panel.getByRole("radio", { name: "★★" }));
    // Wait until the rating is queued too, then make the comment's save fail.
    await act(() => new Promise((done) => setTimeout(done, 200)));
    control.fail = false;
    await act(async () => release());
    await sent(2);
    expect(backend.actions()[1]).toMatchObject({ change: { rating: 2 } });
    expect(note).toEqual({ status: null, rating: 2, text: "" });
    await refresh();
    expect(text.value).toBe("Review");
});

test("typing on before the save returns: the newly typed text stays after the result and is sent too", async () => {
    const { backend, user, note, sent, text } = await open();
    const release = backend.hold("act");
    await user.type(text, "A");
    await sent(1);
    await user.type(text, "B");
    await act(async () => release());
    expect(text.value).toBe("AB");
    await sent(2);
    expect(note.text).toBe("AB");
});

test("before an update, a note not sent yet is saved and reported", async () => {
    const { backend, note, text } = await open();
    enter(text, "Review");
    await act(() => backend.flush());
    await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: true }]));
    expect(note.text).toBe("Review");
});

test("before an update, a note that fails to save is reported and the input stays", async () => {
    const { backend, control, sent, text } = await open();
    control.fail = true;
    enter(text, "Review");
    await act(() => backend.flush());
    await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: false }]));
    expect(text.value).toBe("Review");
    await sent(1);
    // Sent again at the next try, without a change in between, and still unsaved.
    await act(() => backend.flush());
    await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: false }, { ok: false }]));
    await sent(2);
    expect(text.value).toBe("Review");
});

test("before an update, a note whose save failed earlier is sent again and saved", async () => {
    const { backend, control, note, sent, text } = await open();
    control.fail = true;
    enter(text, "Review");
    await sent(1);
    await act(async () => {});
    control.fail = false;
    await act(() => backend.flush());
    await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: true }]));
    expect(note.text).toBe("Review");
    expect(text.value).toBe("Review");
});

test.each([
    ["saved", false],
    ["given up when it fails again", true],
])("when the window closes, a note whose save failed is sent once more: %s", async (_, fail) => {
    const { backend, control, note, sent, text } = await open();
    control.fail = true;
    enter(text, "A long review");
    await sent(1);
    await act(async () => {});
    control.fail = fail;
    const release = backend.hold("act");
    await act(() => backend.closing());
    await sent(2);
    expect(backend.count("finish_close"), "waits for the save").toBe(0);
    await act(async () => release());
    await waitFor(() => expect(backend.count("finish_close")).toBe(1));
    expect(note.text).toBe(fail ? "" : "A long review");
    expect(backend.actions()).toHaveLength(2);
});

test("after a failed save with no further change, closing the panel does not resend by itself", async () => {
    const { backend, user, control, sent, panel, text } = await open();
    control.fail = true;
    await user.type(text, "A");
    await sent(1);
    await act(async () => {});
    await user.click(panel.getByRole("button", { name: "關閉" })); // cjk-ok: zh-TW wording
    expect(screen.queryByRole("complementary")).toBeNull();
    await act(() => new Promise((done) => setTimeout(done, 50)));
    expect(backend.actions()).toHaveLength(1);
});
