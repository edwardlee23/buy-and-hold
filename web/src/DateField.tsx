import { useLayoutEffect, useRef, useState } from "react";
import { useSavedCheck } from "./useDraft";

/** The first day the back end takes (FIRST_DAY in src/days.rs). */
const FIRST_DAY = "1970-01-01";

/**
 * A day, as YYYY-MM-DD, from 1970 to max. While it is typed the browser reports days nobody meant,
 * such as the year 2 on the way to 2026, so nothing is sent until Enter, until the field is left or
 * goes away, or before the app ends. Emptied it sends null; half a date and a day outside the range
 * revert.
 */
export function DateField({
    label,
    value,
    max,
    change,
}: {
    label: string;
    value: string | null;
    max: string;
    change: (day: string | null) => void;
}) {
    const input = useRef<HTMLInputElement>(null);
    /** next is the typed day, undefined when it is not valid. */
    const [edit, setEdit] = useState<{ text: string; next: string | null | undefined } | null>(
        null,
    );
    const held = edit !== null && edit.next !== undefined && edit.next !== value;
    const leave = useRef(() => {});
    leave.current = () => {
        if (held) change(edit.next ?? null);
        // Half a date reads as empty, so React would see nothing to put back.
        else if (input.current) input.current.value = value ?? "";
        setEdit(null);
    };
    // A click outside removes the field before it loses focus. A layout effect, as its cleanup runs
    // before the draft of the parent sends what is waiting.
    useLayoutEffect(() => () => leave.current(), []);
    // The window can close with the focus still in the field.
    useSavedCheck(
        () => !held,
        () => leave.current(),
    );
    return (
        <input
            ref={input}
            type="date"
            aria-label={label}
            min={FIRST_DAY}
            max={max}
            value={edit?.text ?? value ?? ""}
            onChange={(e) => {
                const { value: text, validity } = e.target;
                setEdit({ text, next: validity.valid ? text || null : undefined });
            }}
            onKeyDown={(e) => e.key === "Enter" && leave.current()}
            onBlur={() => leave.current()}
        />
    );
}
