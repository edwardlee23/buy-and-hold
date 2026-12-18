import type { Run, Ui } from "./types";
import { useDraft } from "./useDraft";

/** A tag's state in the filter: included, excluded, or not picked (null). */
export type TagPick = "tag_ids" | "tag_excluded" | null;

/** One tag's filter state; shared by the tag panel of the toolbar and the details panel. */
export function useTagPick(id: number, ui: Ui, run: Run) {
    const { tag_ids, tag_excluded } = ui.filter;
    const pick = tag_ids.includes(id)
        ? "tag_ids"
        : tag_excluded.includes(id)
          ? "tag_excluded"
          : null;
    return useDraft<TagPick>(pick, ui.version, (to) =>
        run({
            type: "filter_item",
            item: to === "tag_excluded" ? { tag_excluded: id } : { tag_ids: id },
            on: to !== null,
        }),
    );
}
