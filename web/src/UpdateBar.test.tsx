import { act, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { App } from "./App";
import { fakeBackend, sampleRows, sampleUi } from "./test/backend";
import { start } from "./test/start";

const english = () => start(sampleUi({ lang: "en" }));
const offer = { version: "1.1.0", notes: "<b>Faster</b> start\nFewer crashes" };
const bar = () => screen.getByRole("region", { name: "Update" });
const button = (name: string) => within(bar()).getByRole<HTMLButtonElement>("button", { name });

test("a new version shows its number and notes as plain text", async () => {
    const { backend } = await english();
    expect(screen.queryByRole("region", { name: "Update" })).toBeNull();
    await act(() => backend.update({ state: "available", ...offer }));
    expect(within(bar()).getByText("Version 1.1.0 is available")).toBeTruthy();
    const notes = within(bar()).getByText(/Faster/);
    expect(notes.textContent).toBe("<b>Faster</b> start\nFewer crashes");
    expect(notes.querySelector("b")).toBeNull();
    for (const name of ["Update now", "Later", "Skip this version"])
        expect(button(name).disabled).toBe(false);
});

test("long notes push neither the buttons nor the progress and the reason of a failure away", async () => {
    const { backend } = await english();
    const beforeNotes = (e: Element | null) => {
        const notes = bar().querySelector(".notes") as Element;
        expect(e?.compareDocumentPosition(notes)).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    };
    await act(() => backend.update({ state: "downloading", ...offer, done: 512, total: 1024 }));
    beforeNotes(button("Update now"));
    beforeNotes(bar().querySelector("progress"));
    await act(() => backend.update({ state: "failed", ...offer, message: "no space" }));
    beforeNotes(within(bar()).getByRole("alert"));
});

test("a version found before the page listened is shown at the start", async () => {
    const backend = fakeBackend(sampleUi({ lang: "en" }), sampleRows(2));
    backend.replies.get_update = () => ({ state: "available", ...offer });
    render(<App />);
    expect(await screen.findByText("Version 1.1.0 is available")).toBeTruthy();
    expect(backend.count("get_update")).toBe(1);
});

test("an event that comes before the start state wins", async () => {
    const backend = fakeBackend(sampleUi({ lang: "en" }), sampleRows(2));
    backend.replies.get_update = () => ({ state: "available", ...offer });
    const release = backend.hold("get_update");
    render(<App />);
    await screen.findByRole("searchbox", { name: "Search by name" });
    await act(() => backend.update({ state: "available", version: "1.2.0" }));
    await act(async () => release());
    await waitFor(() => expect(backend.count("get_update")).toBe(1));
    expect(screen.getByText("Version 1.2.0 is available")).toBeTruthy();
    expect(screen.queryByText("Version 1.1.0 is available")).toBeNull();
});

test("without notes only the version is shown", async () => {
    const { backend } = await english();
    await act(() => backend.update({ state: "available", version: "1.1.0" }));
    expect(bar().querySelectorAll("p")).toHaveLength(1);
});

test("update now asks the backend once, and the download shows its progress", async () => {
    const { backend, user } = await english();
    await act(() => backend.update({ state: "available", ...offer }));
    await user.click(button("Update now"));
    expect(button("Update now").disabled).toBe(true);
    await user.click(button("Update now"));
    expect(backend.count("install_update")).toBe(1);
    expect(backend.args("install_update")).toEqual([{}]);
    await act(() => backend.update({ state: "downloading", ...offer, done: 512, total: 1024 }));
    expect(within(bar()).getByRole("status").textContent).toBe("Downloading… 50%");
    const progress = bar().querySelector("progress");
    expect([progress?.value, progress?.max]).toEqual([512, 1024]);
    for (const name of ["Update now", "Later", "Skip this version"])
        expect(button(name).disabled).toBe(true);
    await act(() => backend.update({ state: "downloading", ...offer, done: 3 * 1024 * 1024 }));
    expect(within(bar()).getByRole("status").textContent).toBe("Downloading… 3.0 MB");
    expect(backend.actions()).toEqual([]);
});

test("a download larger than announced stays at 100%", async () => {
    const { backend } = await english();
    await act(() => backend.update({ state: "downloading", ...offer, done: 1500, total: 1000 }));
    expect(within(bar()).getByRole("status").textContent).toBe("Downloading… 100%");
    expect(bar().querySelector("progress")?.value).toBe(1000);
});

test("later hides the bar until the next check", async () => {
    const { backend, user } = await english();
    await act(() => backend.update({ state: "available", ...offer }));
    await user.click(button("Later"));
    expect(screen.queryByRole("region", { name: "Update" })).toBeNull();
    expect(backend.actions()).toEqual([]);
    expect(backend.count("install_update")).toBe(0);
    await act(() => backend.update({ state: "available", ...offer }));
    expect(bar()).toBeTruthy();
});

test("skip this version is saved and hides the bar", async () => {
    const { backend, user } = await english();
    await act(() => backend.update({ state: "available", ...offer }));
    await user.click(button("Skip this version"));
    expect(backend.actions()).toEqual([{ type: "skip_update", version: "1.1.0" }]);
    expect(screen.queryByRole("region", { name: "Update" })).toBeNull();
    expect(backend.count("install_update")).toBe(0);
});

test("a failed update shows the reason and can be tried again", async () => {
    const { backend, user } = await english();
    await act(() => backend.update({ state: "available", ...offer }));
    await user.click(button("Update now"));
    await act(() => backend.update({ state: "failed", ...offer, message: "Disk full" }));
    expect(within(bar()).getByRole("alert").textContent).toBe("Disk full");
    expect(within(bar()).getByText("Version 1.1.0 is available")).toBeTruthy();
    expect(button("Update now").disabled).toBe(false);
    await user.click(button("Update now"));
    expect(backend.count("install_update")).toBe(2);
});

test("an update the backend refuses shows why", async () => {
    const { backend, user } = await english();
    backend.replies.install_update = () => {
        throw new Error("refused");
    };
    await act(() => backend.update({ state: "available", ...offer }));
    await user.click(button("Update now"));
    await waitFor(() => expect(within(bar()).getByRole("alert").textContent).toMatch(/refused/));
    expect(button("Update now").disabled).toBe(false);
});

test("a failed check is shown with a close button", async () => {
    const { backend, user } = await english();
    await act(() => backend.update({ state: "failed", message: "Could not check: offline" }));
    const alert = screen.getByText("Could not check: offline");
    expect(screen.queryByRole("region", { name: "Update" })).toBeNull();
    await user.click(within(alert).getByRole("button", { name: "Close this message" }));
    expect(screen.queryByText("Could not check: offline")).toBeNull();
});

test("a check that finds nothing says so", async () => {
    const { backend, user } = await english();
    await act(() => backend.update({ state: "none" }));
    const status = screen.getByText("You have the latest version");
    await user.click(within(status).getByRole("button", { name: "Close this message" }));
    expect(screen.queryByText("You have the latest version")).toBeNull();
});

test("while installing, the window is covered and the field being typed in loses focus", async () => {
    const { backend } = await english();
    const search = screen.getByRole<HTMLInputElement>("searchbox", { name: "Search by name" });
    search.focus();
    await act(() => backend.update({ state: "available", ...offer }));
    await act(() => backend.update({ state: "installing", ...offer }));
    expect(document.activeElement).not.toBe(search);
    const dialog = screen.getByRole<HTMLDialogElement>("dialog", { name: "Update" });
    expect(dialog.open).toBe(true);
    expect(within(dialog).getByRole("status").textContent).toBe(
        "Installing the update. The app closes and starts again.",
    );
    const cancel = new Event("cancel", { cancelable: true });
    dialog.dispatchEvent(cancel);
    expect(cancel.defaultPrevented).toBe(true);
    // A click on the cover leaves the focus on the page's body.
    for (const target of [dialog, document.body])
        expect(fireEvent.keyDown(target, { key: "Escape" }), "prevented").toBe(false);
    expect(fireEvent.keyDown(dialog, { key: "Tab" }), "other keys").toBe(true);
    // On failure the window is free again, and the reason is shown.
    await act(() => backend.update({ state: "failed", ...offer, message: "Not saved" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(within(bar()).getByRole("alert").textContent).toBe("Not saved");
    expect(fireEvent.keyDown(document.body, { key: "Escape" }), "not prevented").toBe(true);
    fireEvent.change(search, { target: { value: "x" } });
    expect(search.value).toBe("x");
});

test.each([
    ["en", "Downloading… 3.5 MB"],
    ["de", "Wird heruntergeladen … 3,5 MB"],
] as const)("the size of a download follows the language: %s", async (lang, text) => {
    const { backend } = await start(sampleUi({ lang }));
    await act(() => backend.update({ state: "downloading", ...offer, done: 3_670_016 }));
    expect(screen.getByText(/ MB$/).textContent).toBe(text);
});
