import { memo, useEffect, useState } from "react";
import { getAchievements } from "./api";
import type { Achievement } from "./types";

type Result = { id: number; items: Achievement[]; problem: string | null };

/** 詳細面板的成就清單；收合時不讀檔。面板常因別款更新而重畫，用 memo 讓清單不跟著畫。 */
export const AchievementList = memo(({ id, completion }: { id: number; completion?: string }) => {
    const [open, setOpen] = useState(true);
    const [result, setResult] = useState<Result | null>(null);

    // biome-ignore lint/correctness/useExhaustiveDependencies: 完成度變了表示有新解鎖的成就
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
    }, [id, completion, open]);

    return (
        <details open={open} onToggle={(e) => setOpen(e.currentTarget.open)}>
            <summary>
                <h3>成就</h3>
            </summary>
            {open && (result?.id === id ? <Content result={result} /> : "讀取中…")}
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
                            <summary>隱藏的成就</summary>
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
