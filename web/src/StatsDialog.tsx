import { useEffect, useId, useState } from "react";
import { getStats } from "./api";
import { BarChart, Total } from "./BarChart";
import { Dialog } from "./Dialog";
import { t, useLang } from "./i18n";
import type { Period, Stats, Unit } from "./types";

type Rolling = Exclude<Period, object>;

/** The texts of a period: its button, the window title, and the note about earlier playtime. */
const periods = (): Record<Rolling, { label: string; title: string; earlier: string }> => ({
    days30: {
        label: t("stats.period.days30"),
        title: t("stats.title.days30"),
        earlier: t("stats.earlier.days30"),
    },
    days90: {
        label: t("stats.period.days90"),
        title: t("stats.title.days90"),
        earlier: t("stats.earlier.days90"),
    },
    year: {
        label: t("stats.period.year"),
        title: t("stats.title.year"),
        earlier: t("stats.earlier.year"),
    },
    all: {
        label: t("stats.period.all"),
        title: t("stats.title.all"),
        earlier: t("stats.earlier.all"),
    },
});

const yearTexts = (year: number) => ({
    title: t("stats.title.calendar", { year }),
    earlier: t("stats.earlier.calendar", { year }),
});

const PERIODS: Rolling[] = ["days30", "days90", "year", "all"];

function chartTitle(unit: Unit): string {
    switch (unit) {
        case "day":
            return t("stats.total_per.day");
        case "week":
            return t("stats.total_per.week");
        case "month":
            return t("stats.total_per.month");
    }
}

/** Statistics of one period: total hours, the most played games and the finished ones. */
export function StatsDialog({ close }: { close: () => void }) {
    const lang = useLang();
    const [period, setPeriod] = useState<Period>("days30");
    /**
     * The contents shown now; when the period changes the old ones stay until the new ones arrive.
     */
    const [result, setResult] = useState<{ period: Period; stats: Stats } | null>(null);
    const [failure, setFailure] = useState<string | null>(null);
    // biome-ignore lint/correctness/useExhaustiveDependencies: the backend words the numbers in lang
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
    }, [period, lang]);
    const texts = periods();
    const current = result?.period ?? period;
    const shown = typeof current === "object" ? yearTexts(current.calendar) : texts[current];
    return (
        <Dialog title={shown.title} close={close}>
            <div className="inline">
                {PERIODS.map((p) => (
                    <button
                        key={p}
                        type="button"
                        aria-pressed={p === period}
                        onClick={() => setPeriod(p)}
                    >
                        {texts[p].label}
                    </button>
                ))}
                <select
                    aria-label={t("stats.period.calendar")}
                    value={typeof period === "object" ? period.calendar : ""}
                    onChange={(e) => setPeriod({ calendar: Number(e.target.value) })}
                >
                    <option value="" disabled>
                        {t("stats.period.calendar")}
                    </option>
                    {result?.stats.years.map((year) => (
                        <option key={year}>{year}</option>
                    ))}
                </select>
            </div>
            {failure && (
                <p className="error" role="alert">
                    {failure}
                </p>
            )}
            {result && (
                <>
                    <PlayTime stats={result.stats} earlier={shown.earlier} />
                    <Finished games={result.stats.finished} />
                </>
            )}
        </Dialog>
    );
}

function PlayTime({ stats, earlier }: { stats: Stats; earlier: string }) {
    if (stats.since === null) {
        return <p>{t("stats.none")}</p>;
    }
    const since = t("stats.since", { date: stats.since });
    const title = chartTitle(stats.unit);
    return (
        <>
            {stats.recorded && <Total time={stats.total} />}
            {stats.facts.map((fact) => (
                <p key={fact}>{fact}</p>
            ))}
            <p className="hint">
                {stats.earlier ? t("list.sentences", { first: since, second: earlier }) : since}
            </p>
            {stats.games.length > 0 && (
                <>
                    <h3>{title}</h3>
                    <BarChart title={title} unit={stats.unit} bars={stats.bars} />
                    <h3>{t("stats.top_games")}</h3>
                    <TopGames games={stats.games} />
                </>
            )}
        </>
    );
}

/** Apart from the play time, as the days are the user's own and may be from before the records. */
function Finished({ games }: { games: Stats["finished"] }) {
    const title = useId();
    if (games.length === 0) return <p className="hint">{t("stats.finished_none")}</p>;
    return (
        <>
            <h3 id={title}>{t("stats.finished", { count: games.length })}</h3>
            <ul className="finished" aria-labelledby={title}>
                {games.map((g) => (
                    <li key={g.id}>
                        <span>{g.name}</span>
                        <span>{g.date}</span>
                    </li>
                ))}
            </ul>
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
