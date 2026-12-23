import { type CSSProperties, type KeyboardEvent, memo, useEffect, useState } from "react";
import { getDlc } from "./api";
import { t, useLang } from "./i18n";
import type { DlcList, Run } from "./types";

type Props = {
    id: number;
    /** See Details.dlc. */
    count: number;
    changes: number;
    run: Run;
};

/** Rows shown before the list scrolls. */
const ROOM = 8;

/**
 * The game's DLC in the details panel; not read while collapsed. As the achievement list, it does
 * not redraw for updates to other games.
 */
export const Dlc = memo(({ id, count, changes, run }: Props) => {
    const lang = useLang();
    const [open, setOpen] = useState(true);
    const [result, setResult] = useState<{ id: number; list: DlcList } | null>(null);

    // biome-ignore lint/correctness/useExhaustiveDependencies: changes means that the list may be another one, and the backend words it in lang
    useEffect(() => {
        if (!open) return;
        let stopped = false;
        getDlc(id).then(
            (list) => {
                if (!stopped) setResult({ id, list });
            },
            () => {},
        );
        return () => {
            stopped = true;
        };
    }, [id, changes, open, lang]);

    const list = result?.id === id ? result.list : null;
    // Room for what is on its way, so that nothing below moves when the names arrive.
    const rows = !list || list.awaited ? Math.min(count, ROOM) : 0;
    return (
        <details className="dlc-list" open={open} onToggle={(e) => setOpen(e.currentTarget.open)}>
            <summary>
                <h3>
                    {t("game_action.dlc")}
                    {list && list.items.length > 0 && ` (${list.items.length})`}
                </h3>
            </summary>
            {open && (
                <div
                    className={rows > 0 ? "dlc-room" : undefined}
                    style={{ "--rows": rows } as CSSProperties}
                >
                    {list?.note && <p>{list.note}</p>}
                    {list?.hints.map((hint) => (
                        <p className="hint" key={hint}>
                            {hint}
                        </p>
                    ))}
                    {list && list.items.length > 0 && <Items key={id} list={list} run={run} />}
                </div>
            )}
        </details>
    );
});

/** One stop for Tab, however long it is; the arrow keys, Home and End move inside. */
function Items({ list, run }: { list: DlcList; run: Run }) {
    const [at, setAt] = useState<number | null>(null);
    const named = list.items.filter((i) => i.name !== null);
    const stop = named.some((i) => i.id === at) ? at : named[0]?.id;
    const onKeyDown = (e: KeyboardEvent<HTMLUListElement>) => {
        const buttons = [...e.currentTarget.querySelectorAll("button")];
        const now = buttons.indexOf(e.target as HTMLButtonElement);
        const to = {
            ArrowDown: Math.min(now + 1, buttons.length - 1),
            ArrowUp: Math.max(now - 1, 0),
            Home: 0,
            End: buttons.length - 1,
        }[e.key];
        if (to === undefined) return;
        e.preventDefault();
        buttons[to]?.focus();
    };
    return (
        <ul
            className="dlc"
            aria-label={t("game_action.dlc")}
            aria-busy={list.awaited}
            onKeyDown={onKeyDown}
        >
            {list.items.map((item) => (
                <li key={item.id}>
                    {item.name === null ? (
                        <span>…</span>
                    ) : (
                        <button
                            type="button"
                            className="link"
                            title={item.name}
                            tabIndex={item.id === stop ? 0 : -1}
                            onFocus={() => setAt(item.id)}
                            onClick={() => run({ type: "open_steam", id: item.id })}
                        >
                            {item.name}
                        </button>
                    )}
                    {item.marks.map((mark) => (
                        <span className="mark" key={mark}>
                            {mark}
                        </span>
                    ))}
                </li>
            ))}
        </ul>
    );
}
