import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleDetails } from "./test/backend";
import { enter, start } from "./test/start";
import type { Action, Note, NoteChange } from "./types";

/**
 * The details panel of Game 1 open; the backend saves notes by the rules of NoteChange, an undo
 * brings back control.before, and both fail while fail is set.
 */
async function open() {
    const { backend, user } = await start();
    const control: { fail: boolean; before: NoteChange } = { fail: false, before: {} };
    const note: Note = { status: null, rating: null, text: "", finished_on: null };
    const save = (change: NoteChange) => {
        Object.assign(note, change);
        if (!note.text.trim()) note.text = "";
    };
    backend.replies.act = ({ action }) => {
        const a = action as Action;
        const ok = !control.fail;
        if (ok && (a.type === "save_note" || a.type === "bulk_note")) save(a.change);
        if (ok && a.type === "undo") save(control.before);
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
    expect(note).toMatchObject({ status: null, rating: 2, text: "A long rewritten review" });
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
    expect(note).toMatchObject({ status: "playing", rating: null, text: "x" });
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
    expect(note).toMatchObject({ status: "playing", rating: null, text: "x" });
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
    expect(note).toMatchObject({ status: null, rating: null, text: "" });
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
    expect(note).toMatchObject({ status: null, rating: 2, text: "AB" });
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
    expect(note).toMatchObject({ status: null, rating: 2, text: "" });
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

const DAY = "玩完日期"; // cjk-ok: zh-TW wording

const undo = () => fireEvent.keyDown(screen.getByRole("grid"), { key: "z", ctrlKey: true });

/** The panel of a game with that note; day is its finish date field. */
async function openFinished(finished_on: string | null) {
    const opened = await open();
    opened.save({ status: "finished", finished_on });
    await opened.refresh();
    return { ...opened, day: opened.panel.getByLabelText<HTMLInputElement>(DAY) };
}

test("the finish date shows only for a finished game, and the back end fills it in", async () => {
    const { user, save, sent, refresh, panel, backend } = await open();
    expect(panel.queryByLabelText(DAY)).toBeNull();
    await user.click(panel.getByRole("radio", { name: "玩完" })); // cjk-ok: zh-TW wording
    await sent(1);
    expect(backend.actions()[0]).toMatchObject({ change: { status: "finished" } });
    expect(backend.actions()[0], "no date of its own").not.toHaveProperty("change.finished_on");
    save({ finished_on: "2026-12-16" });
    await refresh();
    expect(panel.getByLabelText<HTMLInputElement>(DAY).value).toBe("2026-12-16");
    await user.click(panel.getByRole("radio", { name: "玩到一半" })); // cjk-ok: zh-TW wording
    expect(panel.queryByLabelText(DAY)).toBeNull();
});

test("a finish date is sent when its field is left or on Enter, and only a valid new one", async () => {
    const { user, note, sent, backend, day } = await openFinished("2026-12-16");
    /** Longer than the pause after which other fields send. */
    const pause = () => act(() => new Promise((done) => setTimeout(done, 300)));
    // Before 1970, the year still being typed, after today, and the same day again.
    for (const bad of ["1969-12-31", "0002-05-03", "2026-12-17", "2026-12-16"]) {
        fireEvent.change(day, { target: { value: bad } });
        fireEvent.blur(day);
        await pause();
        expect(day.value, bad).toBe("2026-12-16");
        expect(backend.actions(), bad).toEqual([]);
    }
    fireEvent.change(day, { target: { value: "2009-05-03" } });
    await pause();
    expect(backend.actions(), "still typing").toEqual([]);
    fireEvent.blur(day);
    await sent(1);
    expect(note.finished_on).toBe("2009-05-03");
    fireEvent.change(day, { target: { value: "2010-05-03" } });
    act(() => day.focus());
    await user.keyboard("{Enter}");
    await sent(2);
    expect(backend.actions()[1]).toMatchObject({ change: { finished_on: "2010-05-03" } });
});

test("a finish date that was typed follows a later change made elsewhere", async () => {
    const { note, save, sent, refresh, day } = await openFinished("2026-12-16");
    fireEvent.change(day, { target: { value: "2009-05-03" } });
    fireEvent.blur(day);
    await sent(1);
    expect(note.finished_on).toBe("2009-05-03");
    await refresh();
    // "Undo", for example.
    save({ finished_on: "2026-12-16" });
    await refresh();
    expect(day.value).toBe("2026-12-16");
});

test("a finish date changed and put back before the field is left is not sent", async () => {
    const { backend, day } = await openFinished("2026-12-16");
    fireEvent.change(day, { target: { value: "2009-05-03" } });
    fireEvent.change(day, { target: { value: "2026-12-16" } });
    fireEvent.blur(day);
    // Longer than the pause after which other fields send.
    await act(() => new Promise((done) => setTimeout(done, 300)));
    expect(backend.actions()).toEqual([]);
});

test("a finish date being typed is saved when the panel closes", async () => {
    const { user, note, sent, day, panel } = await openFinished(null);
    expect(day.value).toBe("");
    fireEvent.change(day, { target: { value: "2009-05-03" } });
    fireEvent.click(panel.getByRole("button", { name: "關閉" })); // cjk-ok: zh-TW wording
    await waitFor(() => expect(screen.queryByRole("complementary")).toBeNull());
    await sent(1);
    expect(note.finished_on).toBe("2009-05-03");
    expect(user).toBeTruthy();
});

test("a finish date can be cleared with its button or by emptying the field", async () => {
    const { user, note, save, sent, refresh, panel, day } = await openFinished("2026-12-16");
    const clear = () => panel.queryByRole("button", { name: "清除日期" }); // cjk-ok: zh-TW wording
    await user.click(clear() as HTMLElement);
    await sent(1);
    expect(note.finished_on).toBeNull();
    expect(note.status).toBe("finished");
    await refresh();
    expect(day.value).toBe("");
    expect(clear(), "nothing to clear").toBeNull();
    save({ finished_on: "2026-12-10" });
    await refresh();
    fireEvent.change(day, { target: { value: "" } });
    fireEvent.blur(day);
    await sent(2);
    expect(note.finished_on).toBeNull();
});

/**
 * Empties a date field as Chromium does with the keyboard: only the first part deleted gives an
 * event, while the rest of the day is still there and not valid. rest deletes the other parts.
 */
function deleteFirstPart(day: HTMLInputElement) {
    Object.defineProperty(day, "validity", { configurable: true, value: { valid: false } });
    fireEvent.change(day, { target: { value: "" } });
    return { rest: () => Reflect.deleteProperty(day, "validity") };
}

test("a finish date emptied part by part is removed, and half a date reverts", async () => {
    const { note, sent, backend, day } = await openFinished("2026-12-16");
    const half = deleteFirstPart(day);
    fireEvent.blur(day);
    half.rest();
    expect(day.value).toBe("2026-12-16");
    await act(() => new Promise((done) => setTimeout(done, 300)));
    expect(backend.actions()).toEqual([]);
    deleteFirstPart(day).rest();
    fireEvent.blur(day);
    await sent(1);
    expect(note.finished_on).toBeNull();
});

test.each([
    ["typed", "closing"],
    ["typed", "flush"],
    ["emptied", "closing"],
    ["emptied", "flush"],
] as const)("a finish date being %s is sent before the app ends: %s", async (edit, how) => {
    const { backend, note, day } = await openFinished("2026-12-16");
    if (edit === "typed") fireEvent.change(day, { target: { value: "2009-05-03" } });
    else deleteFirstPart(day).rest();
    await act(() => backend[how]());
    if (how === "closing") await waitFor(() => expect(backend.count("finish_close")).toBe(1));
    else await waitFor(() => expect(backend.args("flushed")).toEqual([{ ok: true }]));
    expect(note.finished_on).toBe(edit === "typed" ? "2009-05-03" : null);
});

test("the note dialog does not know the finish date, so it does not show it", async () => {
    const { user, dialog } = await open();
    await user.dblClick(screen.getByRole("gridcell", { name: "Game 1" }));
    await screen.findByRole("dialog");
    await user.click(dialog().getByRole("radio", { name: "玩完" })); // cjk-ok: zh-TW wording
    expect(dialog().queryByLabelText(DAY)).toBeNull();
});

/**
 * A finished game whose three fields were saved once, and then not saved: undo takes back the saves,
 * and every field holds input that no undo can bring back.
 */
async function openUnsaved() {
    const opened = await openFinished("2026-12-16");
    const { control, note, panel, day, text, user, sent, refresh } = opened;
    const type = async (stars: string, date: string, remark: string, sends: number) => {
        await user.click(panel.getByRole("radio", { name: stars }));
        await sent(sends + 1);
        fireEvent.change(day, { target: { value: date } });
        fireEvent.blur(day);
        await sent(sends + 2);
        enter(text, remark);
        await sent(sends + 3);
        await refresh();
    };
    control.before = { rating: null, finished_on: "2026-12-16", text: "" };
    await type("★★", "2026-12-10", "First.", 0);
    expect(note).toMatchObject({ rating: 2, finished_on: "2026-12-10", text: "First." });
    control.fail = true;
    await type("★★★★", "2026-12-11", " Second.", 3);
    control.fail = false;
    const shown = () => ({
        rating: opened.checked("★★★★") ? 4 : null,
        finished_on: day.value,
        text: text.value,
    });
    return { ...opened, shown };
}
const unsaved = { rating: 4, finished_on: "2026-12-11", text: "First. Second." };

test("undo keeps the input that was not saved, and the next change sends it", async () => {
    const { user, note, sent, refresh, panel, shown } = await openUnsaved();
    expect(shown()).toEqual(unsaved);
    undo();
    await sent(7);
    await refresh();
    expect(note).toMatchObject({ rating: null, finished_on: "2026-12-16", text: "" });
    expect(shown()).toEqual(unsaved);
    await user.click(panel.getByRole("radio", { name: "玩到一半" })); // cjk-ok: zh-TW wording
    await sent(8);
    expect(note).toEqual({ status: "playing", ...unsaved });
});

test("undo keeps the unsaved input when the panel sees the undone note before the answer", async () => {
    const { backend, sent, refresh, shown } = await openUnsaved();
    const release = backend.hold("act");
    undo();
    await sent(7);
    await refresh();
    expect(shown()).toEqual(unsaved);
    await act(async () => release());
    expect(shown()).toEqual(unsaved);
});

test("input whose save fails before the panel shows an undo stays too", async () => {
    const { control, note, sent, refresh, text } = await open();
    enter(text, "First.");
    await sent(1);
    await refresh();
    control.before = { text: "" };
    undo();
    await sent(2);
    await act(async () => {});
    control.fail = true;
    enter(text, " Second.");
    await sent(3);
    // The panel reads the note only now.
    await refresh();
    expect(note.text).toBe("");
    expect(text.value).toBe("First. Second.");
});

test("an undo shows in a saved field beside one that was not saved", async () => {
    const { user, control, sent, refresh, panel, text, checked } = await open();
    await user.click(panel.getByRole("radio", { name: "★★" }));
    await sent(1);
    await refresh();
    control.fail = true;
    enter(text, "Unsaved");
    await sent(2);
    await refresh();
    control.fail = false;
    control.before = { rating: null };
    undo();
    await sent(3);
    await refresh();
    expect(checked("★★")).toBe(false);
    expect(text.value).toBe("Unsaved");
});

test.each([
    ["done", false],
    ["failed", true],
])("after an undo that was %s, a change made elsewhere replaces unsaved input", async (_, fail) => {
    const { control, save, sent, refresh, shown } = await openUnsaved();
    control.fail = fail;
    undo();
    await sent(7);
    await refresh();
    expect(shown()).toEqual(unsaved);
    save({ rating: 1, finished_on: "2026-12-01", text: "Elsewhere" });
    await refresh();
    expect(shown()).toEqual({ rating: null, finished_on: "2026-12-01", text: "Elsewhere" });
});

test("a change made elsewhere replaces unsaved input after an undo seen before its answer", async () => {
    const { backend, save, sent, refresh, shown } = await openUnsaved();
    const release = backend.hold("act");
    undo();
    await sent(7);
    await refresh();
    await act(async () => release());
    expect(shown()).toEqual(unsaved);
    save({ rating: 1, finished_on: "2026-12-01", text: "Elsewhere" });
    await refresh();
    expect(shown()).toEqual({ rating: null, finished_on: "2026-12-01", text: "Elsewhere" });
});

test("a change made elsewhere during an undo that fails replaces unsaved input", async () => {
    const { backend, control, save, sent, refresh, shown } = await openUnsaved();
    control.fail = true;
    const release = backend.hold("act");
    undo();
    await sent(7);
    save({ rating: 1, finished_on: "2026-12-01", text: "Elsewhere" });
    await refresh();
    expect(shown()).toEqual(unsaved);
    await act(async () => release());
    await refresh();
    expect(shown()).toEqual({ rating: null, finished_on: "2026-12-01", text: "Elsewhere" });
});
