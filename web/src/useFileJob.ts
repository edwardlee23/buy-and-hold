import { useCallback, useState } from "react";

type Section = "all" | "notes";

/**
 * The job of the backup dialog, shared by both sections: one at a time. The state lives in the main
 * screen, so closing the dialog midway does not lose the result.
 */
export function useFileJob() {
    const [busy, setBusy] = useState(false);
    const [result, setResult] = useState<{ section: Section; message: string } | null>(null);
    /** work returns the result to show; the reason for a failure shows in the same place. */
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
