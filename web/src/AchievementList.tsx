import { memo, useEffect, useState } from "react";
import { getAchievements } from "./api";
import { t, useLang } from "./i18n";
import type { Achievement } from "./types";

type Result = { id: number; items: Achievement[]; problem: string | null };

type Props = {
    id: number;
    completion?: string;
    /** See Details.achievement_lang. */
    namesIn: string | null;
};

/** 詳細面板的成就清單；收合時不讀檔。面板常因別款更新而重畫，用 memo 讓清單不跟著畫。 */
export const AchievementList = memo(({ id, completion, namesIn }: Props) => {
    const lang = useLang();
    const [open, setOpen] = useState(true);
    const [result, setResult] = useState<Result | null>(null);

    // biome-ignore lint/correctness/useExhaustiveDependencies: a new completion means new unlocked achievements, namesIn that the names came in another language, and the backend words the status in lang
    useEffect(() => {
        if (!open) return;
        let stopped = false;
        const show = (items: Achievement[], problem: string | null) => {
            if (!stopped) setResult({ id, items, problem });
        };
        getAchievements(id).then(
            (items) => show(items, null),
            (e) => show([], String(e)),
        );
        return () => {
            stopped = true;
        };
    }, [id, completion, namesIn, open, lang]);

    return (
        <details open={open} onToggle={(e) => setOpen(e.currentTarget.open)}>
            <summary>
                <h3>{t("achievements.title")}</h3>
            </summary>
            {open && (result?.id === id ? <Content result={result} /> : t("achievements.loading"))}
        </details>
    );
});

function Content({ result }: { result: Result }) {
    if (result.problem) return <p>{result.problem}</p>;
    return (
        // 換一款遊戲就重建，看過的隱藏成就才會恢復隱藏。
        <ul className="achievements" key={result.id}>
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
                    <div className="hint">{a.status}</div>
                </li>
            ))}
        </ul>
    );
}

function Description({ item }: { item: Achievement }) {
    return (
        <>
            <strong>{item.name}</strong>
            {item.desc && <div>{item.desc}</div>}
        </>
    );
}
