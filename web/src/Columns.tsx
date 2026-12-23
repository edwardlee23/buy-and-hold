import { t } from "./i18n";
import { Popover } from "./Popover";
import type { Run, Ui } from "./types";

/** Which columns the table shows, and in what order; the back end decides what can be done. */
export function Columns({ ui, run }: { ui: Ui; run: Run }) {
    return (
        <Popover label={t("columns.title")}>
            {() => (
                <>
                    <ul className="columns">
                        {ui.columns.map((c) => (
                            <li key={c.id}>
                                <label title={c.can_hide ? undefined : t("columns.always_shown")}>
                                    <input
                                        type="checkbox"
                                        checked={c.shown}
                                        disabled={!c.can_hide}
                                        onChange={(e) =>
                                            run({
                                                type: "show_column",
                                                id: c.id,
                                                shown: e.target.checked,
                                            })
                                        }
                                    />
                                    {c.title}
                                </label>
                                {/* The columns that stay in place have none, so Tab does not stop there. */}
                                {(c.can_move_up || c.can_move_down) && (
                                    <>
                                        <Move
                                            label={t("columns.move_up", { column: c.title })}
                                            can={c.can_move_up}
                                            move={() =>
                                                run({ type: "move_column", id: c.id, up: true })
                                            }
                                        >
                                            ↑
                                        </Move>
                                        <Move
                                            label={t("columns.move_down", { column: c.title })}
                                            can={c.can_move_down}
                                            move={() =>
                                                run({ type: "move_column", id: c.id, up: false })
                                            }
                                        >
                                            ↓
                                        </Move>
                                    </>
                                )}
                            </li>
                        ))}
                    </ul>
                    <button
                        type="button"
                        title={t("columns.reset_hint")}
                        onClick={() => run({ type: "reset_columns" })}
                    >
                        {t("columns.reset")}
                    </button>
                </>
            )}
        </Popover>
    );
}

/** Not disabled at the end of the list: it would lose the focus of someone moving by keyboard. */
function Move({
    label,
    can,
    move,
    children,
}: {
    label: string;
    can: boolean;
    move: () => void;
    children: string;
}) {
    return (
        <button
            type="button"
            className="small"
            title={label}
            aria-label={label}
            aria-disabled={!can}
            onClick={() => {
                if (can) move();
            }}
        >
            {children}
        </button>
    );
}
