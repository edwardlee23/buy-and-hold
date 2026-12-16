import { useEffect, useState } from "react";
import { getStats } from "./api";
import { BarChart } from "./BarChart";
import { Dialog } from "./Dialog";
import type { Period, Stats } from "./types";

/** 期間、按鈕文字，以及「含更早」指的是什麼時候以前。 */
const PERIODS: [Period, string, string][] = [
    ["days30", "近 30 天", "30 天"],
    ["days90", "近 90 天", "90 天"],
    ["year", "近一年", "一年"],
    ["all", "開始記錄以來", ""],
];

/** 一段期間的遊玩統計：總時數與玩最多的遊戲。 */
export function StatsDialog({ close }: { close: () => void }) {
    const [period, setPeriod] = useState<Period>("days30");
    /** 目前顯示的內容；換期間時留著舊的，等新的到了才換。 */
    const [result, setResult] = useState<{ period: Period; stats: Stats } | null>(null);
    const [failure, setFailure] = useState<string | null>(null);
    useEffect(() => {
        let stopped = false;
        getStats(period).then(
            (stats) => {
                if (stopped) return;
                setResult({ period, stats });
                setFailure(null);
            },
            (e) => !stopped && setFailure(String(e)),
        );
        return () => {
            stopped = true;
        };
    }, [period]);
    const [, name, length] = PERIODS.find(([p]) => p === (result?.period ?? period)) ?? [];
    return (
        <Dialog title={`${name}遊玩統計`} close={close}>
            <div className="inline">
                {PERIODS.map(([p, label]) => (
                    <button
                        key={p}
                        type="button"
                        aria-pressed={p === period}
                        onClick={() => setPeriod(p)}
                    >
                        {label}
                    </button>
                ))}
            </div>
            {failure && (
                <p className="error" role="alert">
                    {failure}
                </p>
            )}
            {result && <Content stats={result.stats} length={length} />}
        </Dialog>
    );
}

function Content({ stats, length }: { stats: Stats; length?: string }) {
    if (stats.since === null) {
        return <p>還沒有紀錄。讀到 Steam 的遊玩資料後就會開始記錄。</p>;
    }
    return (
        <>
            <p>
                合計 <strong>{stats.total}</strong>
            </p>
            <p className="hint">
                從 {stats.since}{" "}
                開始記錄，之前的時數不知道是哪天玩的。程式沒開的日子，時數會算在下次開啟的那一天。
                {stats.earlier &&
                    `標示「含更早」的時數隔了很久才讀取，其中可能有 ${length}以前玩的。`}
            </p>
            {stats.games.length > 0 && (
                <>
                    <h3>{stats.unit}總時數</h3>
                    <BarChart title={`${stats.unit}總時數`} unit={stats.unit} bars={stats.bars} />
                    <h3>玩最多的遊戲</h3>
                    <TopGames games={stats.games} />
                </>
            )}
        </>
    );
}

function TopGames({ games }: { games: Stats["games"] }) {
    const max = games[0]?.minutes ?? 1;
    return (
        <ol className="top">
            {games.map((g) => (
                <li key={g.id}>
                    <span title={g.name}>{g.name}</span>
                    <span className="track">
                        <span style={{ width: `${(g.minutes / max) * 100}%` }} />
                    </span>
                    <span>{g.text}</span>
                </li>
            ))}
        </ol>
    );
}
