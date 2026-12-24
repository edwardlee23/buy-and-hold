import type { FilterItem, Run, Ui } from "./types";
import { useDraft } from "./useDraft";

/** A tag's state in the filter; null when it is not picked. */
export type TagPick = "included" | "excluded" | null;

/** item gives the filter item of a side; taking a tag off either side unpicks it. */
function usePick(
    side: { included: boolean; excluded: boolean },
    ui: Ui,
    run: Run,
    item: (excluded: boolean) => FilterItem,
) {
    const pick = side.included ? "included" : side.excluded ? "excluded" : null;
    return useDraft<TagPick>(pick, ui.version, (to) =>
        run({ type: "filter_item", item: item(to === "excluded"), on: to !== null }),
    );
}

/** One Steam tag's filter state; shared by the tag panel of the toolbar and the details panel. */
export function useTagPick(id: number, ui: Ui, run: Run) {
    const { tag_ids, tag_excluded } = ui.filter;
    const side = { included: tag_ids.includes(id), excluded: tag_excluded.includes(id) };
    return usePick(side, ui, run, (excluded) =>
        excluded ? { tag_excluded: id } : { tag_ids: id },
    );
}

/** The same for one of the user's own tags; the backend compares the names. */
export function useMyTagPick(name: string, ui: Ui, run: Run) {
    const side = ui.my_tags.find((tag) => tag.name === name) ?? {
        included: false,
        excluded: false,
    };
    return usePick(side, ui, run, (excluded) =>
        excluded ? { my_tags_excluded: name } : { my_tags: name },
    );
}
