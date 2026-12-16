import { useState } from "react";
import { Filters } from "./Filters";
import { Popover } from "./Popover";
import type { Action, Choice, Run, Ui } from "./types";

export type DialogName = "key" | "score" | "backup" | "stats";

const LAYOUTS = [
    ["Table", "表格"],
    ["Cards", "卡片"],
] as const;

const choiceKey = (c: Choice) => JSON.stringify(c);

export function Toolbar({ ui, run, open }: { ui: Ui; run: Run; open: (d: DialogName) => void }) {
    return (
        <div className="bar">
            <label>
                帳號：
                <select
                    value={ui.account ?? ""}
                    onChange={(e) => run({ type: "account", id: Number(e.target.value) })}
                >
                    {ui.account === null && <option value="">（無帳號）</option>}
                    {ui.accounts.map((a) => (
                        <option key={a.id} value={a.id}>
                            {a.name}
                        </option>
                    ))}
                </select>
            </label>
            <Popover label={ui.view.title} className="wide">
                {(close) => <ViewMenu ui={ui} run={run} close={close} />}
            </Popover>
            <span>收藏：</span>
            <Popover label={ui.shown.label} name="收藏">
                {(close) =>
                    ui.collections.map((c) => (
                        <button
                            type="button"
                            className="item"
                            key={choiceKey(c.choice)}
                            aria-current={choiceKey(c.choice) === choiceKey(ui.shown.choice)}
                            disabled={c.reason !== null}
                            title={c.reason ?? undefined}
                            onClick={() => {
                                run({ type: "collection", choice: c.choice });
                                close();
                            }}
                        >
                            {c.label}
                        </button>
                    ))
                }
            </Popover>
            {/* biome-ignore lint/a11y/useSemanticElements: 兩個切換按鈕，不是表單欄位 */}
            <div className="inline" role="group" aria-label="顯示方式">
                {LAYOUTS.map(([layout, label]) => (
                    <button
                        type="button"
                        key={layout}
                        aria-pressed={ui.layout === layout}
                        onClick={() => run({ type: "layout", layout })}
                    >
                        {label}
                    </button>
                ))}
            </div>
            <span className="gap">篩選：</span>
            <Filters ui={ui} run={run} />
            <button
                type="button"
                className="gap"
                title="重讀本機的收藏與遊玩資料，並補過期的資料"
                onClick={() => run({ type: "refresh" })}
            >
                重新抓取
            </button>
            <button type="button" title="調整分數欄的權重與標籤偏好" onClick={() => open("score")}>
                分數設定…
            </button>
            <button
                type="button"
                title="備份或還原全部資料，或只匯出、匯入註記"
                onClick={() => open("backup")}
            >
                備份…
            </button>
            <button
                type="button"
                title="一段期間的遊玩時數與玩最多的遊戲"
                onClick={() => open("stats")}
            >
                統計…
            </button>
            <button type="button" onClick={() => open("key")}>
                API key…
            </button>
            {ui.progress && <span role="status">{ui.progress}</span>}
        </div>
    );
}

function ViewMenu({ ui, run, close }: { ui: Ui; run: Run; close: () => void }) {
    const [name, setName] = useState("");
    const { active, modified, names } = ui.view;
    const hasActive = active !== null;
    const view = (action: Extract<Action, { type: "view" }>["action"]) =>
        run({ type: "view", action });
    /** 名稱被拒絕時留著，等待期間又打的字也留著。 */
    const named = async (action: Parameters<typeof view>[0]) => {
        if ((await view(action)) !== null) setName((now) => (now === name ? "" : now));
    };
    return (
        <>
            {names.map((n) => (
                <button
                    type="button"
                    className="item"
                    key={n}
                    aria-current={n === active}
                    onClick={() => {
                        if (n !== active || modified) view({ Switch: n });
                        close();
                    }}
                >
                    {n}
                </button>
            ))}
            <div className="inline">
                <button
                    type="button"
                    disabled={!hasActive || !modified}
                    title="把目前的收藏、排序、篩選與分數設定存進這個檢視"
                    onClick={() => view("Save")}
                >
                    儲存
                </button>
                <button
                    type="button"
                    disabled={!hasActive || !modified}
                    title="回到這個檢視存檔時的狀態"
                    onClick={() => view("Revert")}
                >
                    還原
                </button>
                <button
                    type="button"
                    disabled={!hasActive}
                    title="刪除這個檢視；目前的狀態保留"
                    onClick={() => view("Delete")}
                >
                    刪除
                </button>
            </div>
            <input
                aria-label="檢視名稱"
                placeholder="檢視名稱"
                value={name}
                onChange={(e) => setName(e.target.value)}
            />
            <div className="inline">
                <button type="button" onClick={() => named({ SaveAs: name })}>
                    另存新檢視
                </button>
                <button type="button" disabled={!hasActive} onClick={() => named({ Rename: name })}>
                    重新命名
                </button>
            </div>
        </>
    );
}
