import { useEffect } from "react";
import { requestNews } from "./api";
import { t } from "./i18n";
import type { News as GameNews, Run } from "./types";

/** The game's latest news in the details panel. Used with a key, so every game opened asks once. */
export function News({ id, news, run }: { id: number; news: GameNews; run: Run }) {
    useEffect(() => {
        requestNews(id).catch(() => {});
    }, [id]);
    return (
        <>
            <h3>{t("news.title")}</h3>
            {/* Room for a full list, which most games have, so that nothing below moves when it
                arrives. A shorter one gives the rest back: what is below moves up while the news is in
                view, and stays in its place once the news is scrolled away, as the browser scrolls
                along with it (also in the achievements by rarity: it follows their <details>). */}
            <div className={news.awaited ? "news-room" : undefined}>
                {news.note !== null && <p>{news.note}</p>}
                {news.items.length > 0 && (
                    <ul className="news">
                        {news.items.map((item) => (
                            <li key={item.id}>
                                {item.link ? (
                                    <button
                                        type="button"
                                        className="link"
                                        title={item.title}
                                        onClick={() =>
                                            run({ type: "open_news", id, item: item.id })
                                        }
                                    >
                                        {item.title}
                                    </button>
                                ) : (
                                    <span title={item.title}>{item.title}</span>
                                )}
                                <div className="hint">{item.about}</div>
                            </li>
                        ))}
                    </ul>
                )}
            </div>
        </>
    );
}
