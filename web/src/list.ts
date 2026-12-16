import {
    type KeyboardEvent,
    type MouseEvent,
    type RefObject,
    useCallback,
    useLayoutEffect,
    useMemo,
    useRef,
    useState,
} from "react";
import type { Menu } from "./Table";
import type { Row } from "./types";

/** 列高固定，才能只建立可見範圍的列；要和 style.css 的 --row-height 相同。 */
export const ROW_HEIGHT = 50;
/** 可見範圍上下各多建幾列，快速捲動時才不會露白。 */
const OVERSCAN = 8;
/** 用鍵盤開右鍵選單時，離那一款左緣的距離；在表格的縮圖右邊。 */
const MENU_LEFT = 100;

/** 捲動位置對應的列範圍：[起, 迄)。 */
export function visibleRange(
    scrollTop: number,
    height: number,
    count: number,
    rowHeight = ROW_HEIGHT,
    overscan = OVERSCAN,
): [number, number] {
    const first = Math.floor(scrollTop / rowHeight) - overscan;
    const last = Math.ceil((scrollTop + height) / rowHeight) + overscan;
    const end = Math.min(count, Math.max(0, last));
    return [Math.min(end, Math.max(0, first)), end];
}

/** 按方向鍵後選到第幾個；不是方向鍵時為 null。還沒選時從第一個開始。 */
export function moveIndex(
    key: string,
    index: number,
    count: number,
    columns: number,
): number | null {
    const steps: Record<string, number> = {
        ArrowDown: columns,
        ArrowUp: -columns,
        Home: -count,
        End: count,
        // 表格只有一欄，左右鍵留給水平捲動。
        ...(columns > 1 && { ArrowRight: 1, ArrowLeft: -1 }),
    };
    const step = steps[key];
    if (step === undefined || count === 0) return null;
    if (index < 0) return key === "End" ? count - 1 : 0;
    return Math.min(count - 1, Math.max(0, index + step));
}

/** id 是鍵盤所在、詳細面板顯示的那一款；ids 是全部選取的；anchor 是 Shift 範圍的起點。 */
type Selected = { id: number | null; anchor: number | null; ids: ReadonlySet<number> };

const NONE: Selected = { id: null, anchor: null, ids: new Set() };
const only = (id: number): Selected => ({ id, anchor: id, ids: new Set([id]) });

/** 只留下還在清單裡的。id 留著：詳細面板仍顯示那一款。 */
function prune(s: Selected, rows: Row[]): Selected {
    const ids = rows.map((r) => r.id).filter((id) => s.ids.has(id));
    const anchor = rows.some((r) => r.id === s.anchor) ? s.anchor : null;
    if (ids.length === s.ids.size && anchor === s.anchor) return s;
    return { ...s, anchor, ids: new Set(ids) };
}

/** 選取的遊戲；表格與卡片共用，切換顯示方式後選取仍在。 */
export function useSelected(rows: Row[], account: number | null | undefined) {
    const [state, setState] = useState(NONE);
    const [seen, setSeen] = useState({ rows, account });
    const latest = useRef(rows);
    latest.current = rows;

    const actions = useMemo(
        () => ({
            select: (id: number) => setState(only(id)),
            /** 加入或移出選取。 */
            toggle: (id: number) =>
                setState((s) => {
                    const ids = new Set(prune(s, latest.current).ids);
                    if (!ids.delete(id)) ids.add(id);
                    return { id, anchor: id, ids };
                }),
            /** 改成選取起點到這一款。 */
            extend: (id: number) =>
                setState((s) => {
                    const all = latest.current.map((r) => r.id);
                    const from = s.anchor === null ? -1 : all.indexOf(s.anchor);
                    const to = all.indexOf(id);
                    if (from < 0 || to < 0) return only(id);
                    const ids = all.slice(Math.min(from, to), Math.max(from, to) + 1);
                    return { ...s, id, ids: new Set(ids) };
                }),
            all: () => setState((s) => ({ ...s, ids: new Set(latest.current.map((r) => r.id)) })),
            /** 取消多選，只留鍵盤所在的那一款；它已經移出選取時不再選回來。 */
            collapse: () =>
                setState((s) =>
                    s.id !== null && s.ids.has(s.id) ? only(s.id) : { ...NONE, id: s.id },
                ),
        }),
        [],
    );

    // 在畫面更新前就移出，不會有一瞬間能改到看不見的遊戲。只選一款時留著，
    // 清除篩選後仍是那一款。
    if (seen.rows !== rows || seen.account !== account) {
        setSeen({ rows, account });
        if (state.ids.size > 1) {
            if (seen.account !== account) actions.collapse();
            else setState(prune(state, rows));
        }
    }
    return useMemo(() => ({ id: state.id, ids: state.ids, ...actions }), [state, actions]);
}

export type Selection = ReturnType<typeof useSelected> & {
    /** 選取並開啟詳細面板。 */
    open: (id: number) => void;
    /** 點一款：Ctrl 加入或移出，Shift 選範圍，其餘開啟詳細面板。 */
    click: (e: MouseEvent, id: number) => void;
};

export function focusList() {
    document.querySelector<HTMLElement>(".table, .cards")?.focus({ preventScroll: true });
}

/**
 * 按住 Shift 點時，瀏覽器會選取中間的文字；Ctrl 快速點兩下會選取一個字。
 * 擋掉之後焦點要自己移到清單。
 */
export function modifiedDown(e: MouseEvent) {
    if (!e.shiftKey && !e.ctrlKey) return;
    e.preventDefault();
    focusList();
}

/** 捲動容器的捲動位置與大小。 */
export function useViewport(box: RefObject<HTMLDivElement | null>) {
    const [view, setView] = useState({ top: 0, width: 800, height: 800 });
    useLayoutEffect(() => {
        const el = box.current;
        if (!el) return;
        const read = () =>
            setView({ top: el.scrollTop, width: el.clientWidth, height: el.clientHeight });
        read();
        el.addEventListener("scroll", read, { passive: true });
        const observer = new ResizeObserver(read);
        observer.observe(el);
        return () => {
            el.removeEventListener("scroll", read);
            observer.disconnect();
        };
    }, [box]);
    return view;
}

/** 方向鍵移動（加 Shift 選範圍）、Ctrl＋A 全選、Enter 開面板、Shift＋F10 與選單鍵開右鍵選單，並讓選取的那一款留在畫面上。top 是第一列之前固定的高度（標題列）。 */
export function useSelection(
    box: RefObject<HTMLDivElement | null>,
    rows: Row[],
    selection: Selection,
    openMenu: (m: Menu) => void,
    { columns = 1, rowHeight = ROW_HEIGHT, top = 0 } = {},
) {
    const { id, select, extend, all, open } = selection;
    const index = useCallback(() => rows.findIndex((r) => r.id === id), [rows, id]);
    const latest = useRef(index);
    latest.current = index;

    const reveal = () => {
        const el = box.current;
        const i = latest.current();
        if (!el || i < 0) return;
        const y = Math.floor(i / columns) * rowHeight;
        if (y < el.scrollTop) el.scrollTop = y;
        else if (y + rowHeight + top > el.scrollTop + el.clientHeight)
            el.scrollTop = y + rowHeight + top - el.clientHeight;
    };
    // 只在選取或版面變了才捲動；背景更新重新排序時不動，免得畫面自己跳走。
    // biome-ignore lint/correctness/useExhaustiveDependencies: 同上
    useLayoutEffect(reveal, [id, columns, rowHeight, top]);

    const onContextMenu = (e: MouseEvent) => {
        const i = index();
        // 鍵盤叫出的選單由清單自己收到；滑鼠右鍵（button 是 2）由各款處理。
        if (e.target !== e.currentTarget || e.button === 2 || id === null || i < 0) return;
        e.preventDefault();
        reveal();
        // 捲動會關掉選單，所以等捲動的事件送完再開。
        requestAnimationFrame(() => {
            const el = box.current;
            if (!el) return;
            const at = el.getBoundingClientRect();
            const line = Math.floor(i / columns);
            openMenu({
                id,
                x: at.left + (i % columns) * (el.clientWidth / columns) + MENU_LEFT,
                y: at.top + top + (line + 0.5) * rowHeight - el.scrollTop,
            });
        });
    };

    const onKeyDown = (e: KeyboardEvent) => {
        // 焦點在欄標題等按鈕上時，Enter 是按那個按鈕。
        if (e.key === "Enter" && e.target === e.currentTarget && index() >= 0 && id !== null) {
            open(id);
            return;
        }
        if (e.altKey || e.metaKey) return;
        if (e.ctrlKey) {
            if (e.shiftKey || e.key.toLowerCase() !== "a") return;
            e.preventDefault();
            all();
            return;
        }
        const next = moveIndex(e.key, index(), rows.length, columns);
        const row = next === null ? undefined : rows[next];
        if (!row) return;
        e.preventDefault();
        (e.shiftKey ? extend : select)(row.id);
    };
    return { onKeyDown, onContextMenu };
}
