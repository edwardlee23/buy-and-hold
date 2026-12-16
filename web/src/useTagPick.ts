import type { Run, Ui } from "./types";
import { useDraft } from "./useDraft";

/** 標籤在篩選裡的狀態：包含、排除，或不選（null）。 */
export type TagPick = "tag_ids" | "tag_excluded" | null;

/** 一個標籤的篩選狀態；工具列的標籤面板與詳細面板共用。 */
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
