import { type SubmitEvent, useState } from "react";
import { deleteKey, setKey } from "./api";
import { Dialog } from "./Dialog";

/** key 只往後端送，後端不會傳回；存好就關閉，畫面上不留。 */
export function KeyDialog({ hasKey, close }: { hasKey: boolean; close: () => void }) {
    const [key, setInput] = useState("");
    const [error, setError] = useState<string | null>(null);
    const finish = (p: Promise<void>) => p.then(close, (e) => setError(String(e)));
    const submit = (e: SubmitEvent) => {
        e.preventDefault();
        finish(setKey(key));
    };
    return (
        <Dialog title="Steam Web API key" close={close}>
            <p>{hasKey ? "已設定 key" : "尚未設定 key"}</p>
            <form onSubmit={submit}>
                <label className="block">
                    輸入新的 key
                    <input
                        type="password"
                        autoComplete="off"
                        value={key}
                        onChange={(e) => setInput(e.target.value)}
                    />
                </label>
                {error && (
                    <p className="error" role="alert">
                        {error}
                    </p>
                )}
                <div className="inline">
                    <button type="submit">儲存</button>
                    {hasKey && (
                        <button type="button" onClick={() => finish(deleteKey())}>
                            刪除
                        </button>
                    )}
                    <button type="button" onClick={close}>
                        取消
                    </button>
                </div>
            </form>
        </Dialog>
    );
}
