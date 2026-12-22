import { memo, useEffect, useState } from "react";
import { getAchievements } from "./api";
import { t, useLang } from "./i18n";
import type { Achievement, AchievementOrder } from "./types";

type Result = { id: number; items: Achievement[]; problem: string | null };

type Props = {
    id: number;
    completion?: string;
    /** See Details.achievement_lang. */
    namesIn: string | null;
    /** See Details.achievement_rates_at. */
    ratesAt: number | null;
};

/**
 * The achievement list in the details panel; not read while collapsed. The panel often redraws for
 * updates to other games, so memo keeps the list from redrawing with it.
 */
export const AchievementList = memo(({ id, completion, namesIn, ratesAt }: Props) => {
    const lang = useLang();
    const [open, setOpen] = useState(true);
    /** Kept for the next game, like open. */
    const [order, setOrder] = useState<AchievementOrder>("locked_first");
    const [result, setResult] = useState<Result | null>(null);

    // biome-ignore lint/correctness/useExhaustiveDependencies: a new completion means new unlocked achievements, namesIn that the names came in another language, ratesAt that their rates did, and the backend words the status in lang
    useEffect(() => {
        if (!open) return;
        let stopped = false;
        const show = (items: Achievement[], problem: string | null) => {
            if (!stopped) setResult({ id, items, problem });
        };
        getAchievements(id, order).then(
            (items) => show(items, null),
            (e) => show([], String(e)),
        );
        return () => {
            stopped = true;
        };
    }, [id, completion, namesIn, ratesAt, order, open, lang]);

    const shown = result?.id === id ? result : null;
    return (
        <details
            className="achievement-list"
            open={open}
            onToggle={(e) => setOpen(e.currentTarget.open)}
        >
            <summary>
                <h3>{t("achievements.title")}</h3>
            </summary>
            {/* On the line of the title, so the list stays in its place when the rates arrive. */}
            {open && shown?.items.some((a) => a.rate !== null) && (
                <select
                    aria-label={t("achievements.order")}
                    value={order}
                    onChange={(e) => setOrder(e.target.value as AchievementOrder)}
                >
                    <option value="locked_first">{t("achievements.locked_first")}</option>
                    <option value="rarest_first">{t("achievements.rarest_first")}</option>
                </select>
            )}
            {open && (shown ? <Content result={shown} order={order} /> : t("achievements.loading"))}
        </details>
    );
});

function Content({ result, order }: { result: Result; order: AchievementOrder }) {
    if (result.problem) return <p>{result.problem}</p>;
    return (
        // Rebuilt for each game, so hidden achievements that were shown are hidden again.
        <ul className={`achievements ${order}`} key={result.id}>
            {result.items.map((a) => (
                <li key={a.id}>
                    {a.secret ? (
                        <details>
                            <summary>{t("achievements.hidden")}</summary>
                            <Description item={a} />
                        </details>
                    ) : (
                        <Description item={a} />
                    )}
                    <div className="hint">
                        {a.status}
                        {a.rate !== null && ` · ${a.rate}`}
                    </div>
                </li>
            ))}
        </ul>
    );
}

function Description({ item }: { item: Achievement }) {
    return (
        <>
            <strong>{item.name}</strong>
            {item.rare && (
                <>
                    {" "}
                    <span className="mark">{t("achievements.rare")}</span>
                </>
            )}
            {item.desc && <div>{item.desc}</div>}
        </>
    );
}
