import { Columns } from "./Columns";
import { t } from "./i18n";
import { Popover } from "./Popover";
import type { Run, Ui } from "./types";

/** The sort levels, and at the end of the row the table's columns. */
export function SortBar({ ui, run }: { ui: Ui; run: Run }) {
    return (
        <div className="bar">
            <span>{t("sort.title")}</span>
            {ui.sort.map((k, i) => (
                // biome-ignore lint/a11y/useSemanticElements: the buttons of one sort level, not a form field
                <span key={k.field} className="sort-key" role="group" aria-label={k.label}>
                    {i > 0 && (
                        <button
                            type="button"
                            className="small"
                            title={t("sort.earlier")}
                            aria-label={t("sort.earlier")}
                            onClick={() =>
                                run({ type: "move_sort", field: k.field, forward: true })
                            }
                        >
                            ←
                        </button>
                    )}
                    {i + 1}.{k.label}
                    <button
                        type="button"
                        className="small sort-dir"
                        title={t("sort.flip")}
                        aria-label={t("sort.flip_named", { direction: k.direction })}
                        onClick={() => run({ type: "flip_sort", field: k.field })}
                    >
                        {k.direction}
                    </button>
                    {i < ui.sort.length - 1 && (
                        <button
                            type="button"
                            className="small"
                            title={t("sort.later")}
                            aria-label={t("sort.later")}
                            onClick={() =>
                                run({ type: "move_sort", field: k.field, forward: false })
                            }
                        >
                            →
                        </button>
                    )}
                    <button
                        type="button"
                        className="small"
                        title={t("sort.remove")}
                        aria-label={t("sort.remove")}
                        onClick={() => run({ type: "remove_sort", field: k.field })}
                    >
                        ✕
                    </button>
                </span>
            ))}
            {ui.sort_addable.length > 0 && (
                <Popover label={t("sort.add")}>
                    {(close) =>
                        ui.sort_addable.map((f) => (
                            <button
                                type="button"
                                className="item"
                                key={f.field}
                                onClick={() => {
                                    run({ type: "add_sort", field: f.field });
                                    close();
                                }}
                            >
                                {f.label}
                            </button>
                        ))
                    }
                </Popover>
            )}
            {ui.layout === "Table" && (
                <div className="end">
                    <Columns ui={ui} run={run} />
                </div>
            )}
        </div>
    );
}
