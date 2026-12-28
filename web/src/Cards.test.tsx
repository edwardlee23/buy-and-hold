import { act, screen, waitFor, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { cellOf, sampleRows, sampleUi } from "./test/backend";
import { start } from "./test/start";

test("a card shows its values without field labels, which stay in the tooltip and the accessible name", async () => {
    await start(sampleUi({ layout: "Cards" }));
    const card = screen.getByRole("option", { name: /Game 2/ });
    const reviews = within(card).getByTitle("評價：95% · 極度好評（1,234 則）"); // cjk-ok: zh-TW wording
    const value = within(reviews).getByText("95% · 極度好評（1,234 則）"); // cjk-ok: zh-TW sample state
    expect(value.getAttribute("aria-hidden")).toBe("true");
    expect(card.textContent).toContain("分數 72 · 想玩＊"); // cjk-ok: zh-TW wording
    expect(card.textContent).not.toContain("分數："); // cjk-ok: zh-TW wording
    // The accessible name keeps the label.
    expect(screen.getByRole("option", { name: /^Game 2評價：95% · 極度好評/ })).toBe(card); // cjk-ok: zh-TW wording
});

test("a card draws its score as a bar along the picture, hidden from screen readers", async () => {
    const rows = sampleRows(2);
    delete rows[1]?.p;
    await start(sampleUi({ layout: "Cards" }), rows);
    const bar = screen.getByRole("option", { name: /Game 1/ }).querySelector(".picture .score-bar");
    expect(bar?.getAttribute("aria-hidden")).toBe("true");
    expect((bar?.firstChild as HTMLElement | null)?.style.width).toBe("72%");
    const unscored = screen.getByRole("option", { name: /Game 2/ });
    expect(unscored.querySelector(".score-bar")).toBeNull();
});

test("a card colours its reviews value by the rating class, and leaves it plain without one", async () => {
    const rows = sampleRows(2);
    if (rows[1]) delete rows[1].r;
    await start(sampleUi({ layout: "Cards" }), rows);
    const value = (name: RegExp) =>
        within(screen.getByRole("option", { name })).getByText("95% · 極度好評（1,234 則）"); // cjk-ok: zh-TW sample state
    expect(value(/Game 1/).className).toBe("review-positive");
    expect(value(/Game 2/).className).toBe("");
});

test("a wishlist card shows its price and the price's mark, not the discount", async () => {
    const rows = sampleRows(1);
    for (const r of rows) {
        r.c[cellOf("price")] = "NT$ 80";
        r.c[cellOf("discount")] = "-70%";
        r.s = "史低"; // cjk-ok: zh-TW sample state
    }
    const shown = { choice: "Wishlist", label: "願望清單" } as const; // cjk-ok: zh-TW sample state
    await start(sampleUi({ layout: "Cards", shown }), rows);
    const card = screen.getByRole("option", { name: /Game 1/ });
    expect(card.lastElementChild?.textContent).toBe("史低NT$ 80"); // cjk-ok: zh-TW sample state
    expect(card.textContent).not.toContain("-70%");
});

test("a wishlist card is higher than others by the line of its price", async () => {
    const { backend } = await start(sampleUi({ layout: "Cards" }), sampleRows(1));
    const height = () =>
        Number.parseFloat(screen.getByRole("option", { name: /Game 1/ }).style.height);
    const plain = height();
    backend.state.ui.shown = { choice: "Wishlist", label: "Wishlist" };
    await act(() => backend.changed(false));
    await waitFor(() => expect(height()).toBeCloseTo(plain + 22));
});

test("a card finds its values wherever the back end puts them, also of hidden columns", async () => {
    const shown = { choice: "Wishlist", label: "願望清單" } as const; // cjk-ok: zh-TW sample state
    const ui = sampleUi({ layout: "Cards", shown });
    const rows = sampleRows(1);
    const last = ui.columns.length - 2;
    // The texts in the opposite order, and only the columns that cannot be hidden are shown.
    ui.columns = ui.columns
        .map((c) => ({ ...c, cell: c.cell === null ? null : last - c.cell, shown: !c.can_hide }))
        .reverse();
    for (const r of rows) {
        r.c[cellOf("price")] = "NT$ 80";
        r.c.reverse();
    }
    await start(ui, rows);
    const card = screen.getByRole("option", { name: /^Game 1/ });
    expect(card.title).toBe("Game 1");
    expect(card.querySelector("strong")?.textContent).toBe("Game 1");
    expect(within(card).getByText("95% · 極度好評（1,234 則）")).toBeTruthy(); // cjk-ok: zh-TW sample state
    expect(card.textContent).toContain("分數 72 · 想玩＊"); // cjk-ok: zh-TW wording
    expect(card.lastElementChild?.textContent).toBe("NT$ 80");
});

test("a card without reviews or status shows neither, and no label", async () => {
    const rows = sampleRows(1);
    for (const r of rows) {
        r.c[cellOf("rating")] = "";
        r.c[cellOf("status")] = "";
    }
    await start(sampleUi({ layout: "Cards" }), rows);
    const card = screen.getByRole("option", { name: /Game 1/ });
    expect(card.textContent).not.toContain("評價"); // cjk-ok: zh-TW wording
    expect(card.textContent).toContain("分數 72"); // cjk-ok: zh-TW wording
    expect(card.textContent).not.toContain("·");
    expect(card.querySelector("[title]:not(.card)")).toBeNull();
});
