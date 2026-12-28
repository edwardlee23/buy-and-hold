import { useLayoutEffect, useRef, useState } from "react";
import { useSavedCheck } from "./useDraft";

/** The first day the back end takes (FIRST_DAY in src/days.rs). */
const FIRST_DAY = "1970-01-01";

/**
 * A day, as YYYY-MM-DD, from 1970 to max. While it is typed the browser reports days nobody meant,
 * such as the year 2 on the way to 2026, so nothing is sent until Enter, until the field is left or
 * goes away, or before the app ends. Emptied it sends null; half a date and a day outside the range
 * revert.
 *
 * What is sent is read from the field at that moment, not from its last event: when a day is deleted
 * part by part, Chromium reports only the first part, while the rest is still there and not valid.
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
    /** The text of the last event since the field was left, null when there was none. */
    const [text, setText] = useState<string | null>(null);
    /** The new day in the field, null when it was emptied, undefined when there is nothing to send. */
    const held = () => {
        const field = input.current;
        if (text === null || !field?.validity.valid) return undefined;
        const day = field.value || null;
        return day === value ? undefined : day;
    };
    const leave = useRef(() => {});
    leave.current = () => {
        const day = held();
        if (day !== undefined) change(day);
        // Half a date reads as empty, so React would see nothing to put back.
        else if (input.current) input.current.value = value ?? "";
        setText(null);
    };
    // A click outside removes the field before it loses focus. A layout effect, as its cleanup runs
    // before the draft of the parent sends what is waiting.
    useLayoutEffect(() => () => leave.current(), []);
    // The window can close with the focus still in the field.
    useSavedCheck(
        () => held() === undefined,
        () => leave.current(),
    );
    return (
        <input
            ref={input}
            type="date"
            aria-label={label}
            min={FIRST_DAY}
            max={max}
            value={text ?? value ?? ""}
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && leave.current()}
            onBlur={() => leave.current()}
        />
    );
}
