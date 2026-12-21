/**
 * How full the score is, drawn as a thin bar: the one column that is the app's own idea stands
 * out from the plain numbers. The number itself is in the text next to it, so the bar is hidden
 * from screen readers. Nothing is drawn for a game without a score.
 */
export function ScoreBar({ share }: { share: number | undefined }) {
    if (share === undefined) return null;
    return (
        <span className="score-bar" aria-hidden="true">
            <span style={{ width: `${share}%` }} />
        </span>
    );
}
