import { useState } from "react";
import { thumbUrl } from "./api";
import { t } from "./i18n";
import { focusList } from "./list";
import type { Row } from "./types";

type Image = Pick<Row, "id" | "t" | "x">;

/** 遊戲的圖；還沒有時顯示「…」，確定沒有時顯示「無資料」。 */
export function Picture({ image }: { image: Image }) {
    const url = thumbUrl(image.id, image.t);
    // 記住載入失敗的是哪個版本：重新下載後版本會變，就會再試一次。
    const [broken, setBroken] = useState<string | null>(null);
    return broken === url ? (
        <span>{image.x ? t("value.no_data") : "…"}</span>
    ) : (
        <img key={url} src={url} alt="" onError={() => setBroken(url)} />
    );
}

/**
 * 表格的縮圖。點一下在 Steam 應用程式開啟商店頁；鍵盤用右鍵選單裡的同一項。
 * 焦點要留在清單：捲動後這一列會移除，焦點在這裡就會跟著不見。
 */
export function Thumb({ row, open }: { row: Row; open: () => void }) {
    return (
        <button
            type="button"
            className="thumb"
            tabIndex={-1}
            title={t("thumb.hint")}
            aria-label={t("thumb.open", { game: row.c[0] ?? "" })}
            onMouseDown={(e) => {
                e.preventDefault();
                focusList();
            }}
            onClick={(e) => {
                // 不要同時選取這一列、開啟詳細面板。
                e.stopPropagation();
                open();
            }}
            onDoubleClick={(e) => e.stopPropagation()}
        >
            <Picture image={row} />
        </button>
    );
}
