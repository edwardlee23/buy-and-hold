import { Popover } from "./Popover";
import type { Action, Ui } from "./types";

export function SortBar({ ui, run }: { ui: Ui; run: (a: Action) => void }) {
    return (
        <div className="bar">
            <span>排序：</span>
            {ui.sort.map((k, i) => (
                // biome-ignore lint/a11y/useSemanticElements: 一層排序的幾個按鈕，不是表單欄位
                <span key={k.field} className="sort-key" role="group" aria-label={k.label}>
                    {i > 0 && (
                        <button
                            type="button"
                            className="small"
                            title="往前移"
                            onClick={() =>
                                run({ type: "move_sort", field: k.field, forward: true })
                            }
                        >
                            ←
                        </button>
                    )}
                    {i + 1}.{k.label}
                    {i < ui.sort.length - 1 && (
                        <button
                            type="button"
                            className="small"
                            title="往後移"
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
                        title="切換方向"
                        onClick={() => run({ type: "flip_sort", field: k.field })}
                    >
                        {k.descending ? "↓" : "↑"}
                    </button>
                    <button
                        type="button"
                        className="small"
                        title="移除這一層"
                        onClick={() => run({ type: "remove_sort", field: k.field })}
                    >
                        ✕
                    </button>
                </span>
            ))}
            {ui.sort_addable.length > 0 && (
                <Popover label="+ 加一層">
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
        </div>
    );
}
