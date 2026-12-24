import { act, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleDetails } from "./test/backend";
import { start } from "./test/start";
import type { News } from "./types";

const evil = '<img src="x" onerror="alert(1)">';
const arrived: News = {
    items: [
        { id: "12", title: evil, about: "2026-12-01 · Announcements", link: true },
        { id: "11", title: "No address", about: "2026-11-01 · Announcements", link: false },
    ],
    note: null,
    awaited: false,
};

const openPanel = async (news: News) => {
    const { backend, user } = await start();
    const reply = { news };
    backend.replies.get_details = ({ id }) => ({ ...sampleDetails(Number(id)), ...reply });
    await user.click(screen.getByRole("gridcell", { name: "Game 1" }));
    const panel = within(await screen.findByRole("complementary"));
    return { backend, user, panel, reply };
};

test("the news is asked for once per opened game, and has its room before it arrives", async () => {
    const waiting = { items: [], note: "Loading…", awaited: true };
    const { backend, user, panel, reply } = await openPanel(waiting);
    const room = () => document.querySelector(".news-room");
    expect(panel.getByText("Loading…")).toBeTruthy();
    expect(room()).toBeTruthy();
    reply.news = arrived;
    await act(() => backend.changed(true));
    expect(await panel.findByText("No address")).toBeTruthy();
    expect(panel.queryByText("Loading…")).toBeNull();
    expect(room(), "no blank space is left").toBeNull();
    expect(backend.args("request_news")).toEqual([{ id: 1 }]);
    await user.click(screen.getByRole("gridcell", { name: "Game 2" }));
    await waitFor(() => expect(backend.args("request_news")).toEqual([{ id: 1 }, { id: 2 }]));
    expect(room(), "known at once").toBeNull();
});

test("titles are plain text, and an item is opened by its id", async () => {
    const { backend, user, panel } = await openPanel(arrived);
    await user.click(panel.getByRole("button", { name: evil }));
    await waitFor(() =>
        expect(backend.actions()).toEqual([{ type: "open_news", id: 1, item: "12" }]),
    );
    expect(document.querySelector("img[onerror]")).toBeNull();
    expect(panel.getByText("2026-12-01 · Announcements")).toBeTruthy();
    expect(panel.queryByRole("button", { name: "No address" })).toBeNull();
});

test("the news is asked for again when it is due again while the panel stays open", async () => {
    const waiting = { items: [], note: "Loading…", awaited: true };
    const { backend, panel, reply } = await openPanel(waiting);
    const show = async (news: News, text: string) => {
        reply.news = news;
        await act(() => backend.changed(true));
        await panel.findByText(text);
    };
    await show({ items: [], note: "Not fetched", awaited: false }, "Not fetched");
    expect(backend.args("request_news")).toEqual([{ id: 1 }]);
    await show(waiting, "Loading…");
    await waitFor(() => expect(backend.args("request_news")).toEqual([{ id: 1 }, { id: 1 }]));
    await show({ ...waiting, note: "Still loading…" }, "Still loading…");
    expect(backend.count("request_news"), "once for each wait").toBe(2);
});
