import { useState } from "react";
import { thumbUrl } from "./api";
import { t } from "./i18n";
import { focusList } from "./list";
import type { Row } from "./types";

type Image = Pick<Row, "id" | "t" | "x">;

/**
 * The game image; "…" while there is none yet, "no data" when none is expected for now. One can
 * still come after that, such as when the image server works again.
 */
export function Picture({ image }: { image: Image }) {
    const url = thumbUrl(image.id, image.t);
    // Remembers which version failed to load: a new download changes the version, so it is tried
    // again.
    const [broken, setBroken] = useState<string | null>(null);
    return broken === url ? (
        <span>{image.x ? t("value.no_data") : "…"}</span>
    ) : (
        <img key={url} src={url} alt="" onError={() => setBroken(url)} />
    );
}

/**
 * The table thumbnail. A click opens the game's page in the Steam library, or the store page in the
 * Steam app for a game not owned (row.w); on the keyboard, the context menu opens the store page.
 * Focus must stay on the list: after scrolling this row is removed, and focus here would vanish
 * with it.
 */
export function Thumb({ row, open }: { row: Row; open: () => void }) {
    const game = row.c[0] ?? "";
    const [hint, label] = row.w
        ? [t("thumb.store_hint"), t("thumb.store_open", { game })]
        : [t("thumb.hint"), t("thumb.open", { game })];
    return (
        <button
            type="button"
            className="thumb"
            tabIndex={-1}
            title={hint}
            aria-label={label}
            onMouseDown={(e) => {
                e.preventDefault();
                focusList();
            }}
            onClick={(e) => {
                // Do not select this row and open the details panel at the same time.
                e.stopPropagation();
                open();
            }}
            onDoubleClick={(e) => e.stopPropagation()}
        >
            <Picture image={row} />
        </button>
    );
}
