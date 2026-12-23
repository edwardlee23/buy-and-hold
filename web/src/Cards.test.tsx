import { screen, within } from "@testing-library/react";
import { expect, test } from "vitest";
import { sampleRows, sampleUi } from "./test/backend";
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
        r.c[13] = "NT$ 80";
        r.c[14] = "-70%";
        r.s = "史低"; // cjk-ok: zh-TW sample state
    }
    const shown = { choice: "Wishlist", label: "願望清單" } as const; // cjk-ok: zh-TW sample state
    await start(sampleUi({ layout: "Cards", shown }), rows);
    const card = screen.getByRole("option", { name: /Game 1/ });
    expect(card.lastElementChild?.textContent).toBe("史低NT$ 80"); // cjk-ok: zh-TW sample state
    expect(card.textContent).not.toContain("-70%");
});

test("a card without reviews or status shows neither, and no label", async () => {
    const rows = sampleRows(1);
    for (const r of rows) {
        r.c[3] = "";
        r.c[11] = "";
    }
    await start(sampleUi({ layout: "Cards" }), rows);
    const card = screen.getByRole("option", { name: /Game 1/ });
    expect(card.textContent).not.toContain("評價"); // cjk-ok: zh-TW wording
    expect(card.textContent).toContain("分數 72"); // cjk-ok: zh-TW wording
    expect(card.textContent).not.toContain("·");
    expect(card.querySelector("[title]:not(.card)")).toBeNull();
});
