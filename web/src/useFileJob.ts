import { useCallback, useState } from "react";

type Section = "all" | "notes";

/**
 * 備份視窗的工作，兩區共用：一次只做一件。狀態放在主畫面，處理途中關掉視窗，
 * 結果也不會遺失。
 */
export function useFileJob() {
    const [busy, setBusy] = useState(false);
    const [result, setResult] = useState<{ section: Section; message: string } | null>(null);
    /** work 回傳要顯示的結果；失敗的原因也顯示在同一個地方。 */
    const start = useCallback(async (section: Section, work: () => Promise<string | null>) => {
        setBusy(true);
        setResult(null);
        const message = await work().catch(String);
        if (message !== null) setResult({ section, message });
        setBusy(false);
    }, []);
    const clear = useCallback(() => setResult(null), []);
    return { busy, result, start, clear };
}

export type FileJob = ReturnType<typeof useFileJob>;
