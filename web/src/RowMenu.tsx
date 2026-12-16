import {
    type KeyboardEvent as ReactKeyboardEvent,
    useEffect,
    useLayoutEffect,
    useRef,
    useState,
} from "react";
import type { Menu } from "./Table";
import type { Action } from "./types";

/** 列的右鍵選單；點外面、捲動或按 Esc、Tab 關閉，焦點回到開啟前的元素。 */
export function RowMenu({
    menu,
    many,
    run,
    editNote,
    editMany,
    close,
}: {
    menu: Menu;
    /** 點在多選的範圍內時是選取的款數，否則是 1。 */
    many: number;
    run: (a: Action) => void;
    editNote: (id: number) => void;
    editMany: () => void;
    close: () => void;
}) {
    const ref = useRef<HTMLDivElement>(null);
    const [at, setAt] = useState({ left: menu.x, top: menu.y });

    // 要在下面移動焦點之前記住。
    useLayoutEffect(() => {
        const from = document.activeElement as HTMLElement | null;
        return () => from?.focus({ preventScroll: true });
    }, []);

    useLayoutEffect(() => {
        const el = ref.current;
        if (!el) return;
        // 靠近視窗邊緣時往回移，選單才不會被切掉。
        const { width, height } = el.getBoundingClientRect();
        setAt({
            left: Math.max(0, Math.min(menu.x, window.innerWidth - width)),
            top: Math.max(0, Math.min(menu.y, window.innerHeight - height)),
        });
        el.querySelector("button")?.focus();
    }, [menu]);

    useEffect(() => {
        const outside = (e: Event) => {
            if (!ref.current?.contains(e.target as Node)) close();
        };
        const onKey = (e: KeyboardEvent) => {
            if (e.key === "Escape") close();
        };
        document.addEventListener("pointerdown", outside);
        document.addEventListener("scroll", close, true);
        document.addEventListener("keydown", onKey);
        return () => {
            document.removeEventListener("pointerdown", outside);
            document.removeEventListener("scroll", close, true);
            document.removeEventListener("keydown", onKey);
        };
    }, [close]);

    const onKeyDown = (e: ReactKeyboardEvent<HTMLDivElement>) => {
        if (e.key === "Tab") {
            e.preventDefault();
            close();
            return;
        }
        const items = [...e.currentTarget.querySelectorAll("button")];
        const i = items.indexOf(document.activeElement as HTMLButtonElement);
        const to = { ArrowDown: i + 1, ArrowUp: i - 1, Home: 0, End: -1 }[e.key];
        if (to === undefined) return;
        e.preventDefault();
        items.at(to % items.length)?.focus();
    };

    const { id } = menu;
    const item = (label: string, f: () => void) => (
        <button
            type="button"
            role="menuitem"
            className="item"
            onClick={() => {
                f();
                close();
            }}
        >
            {label}
        </button>
    );
    return (
        <div className="menu" role="menu" ref={ref} style={at} onKeyDown={onKeyDown}>
            {many > 1 && item(`設定 ${many} 款的狀態與自評…`, editMany)}
            {item(many > 1 ? "編輯這一款的註記…" : "編輯註記…", () => editNote(id))}
            {item("強制更新這一款", () => run({ type: "force", id }))}
            {item(many > 1 ? "在 Steam 應用程式開啟這一款" : "在 Steam 應用程式開啟", () =>
                run({ type: "open_steam", id }),
            )}
            {item(many > 1 ? "在瀏覽器開啟這一款的商店頁" : "在瀏覽器開啟商店頁", () =>
                run({ type: "open_store", id }),
            )}
        </div>
    );
}
