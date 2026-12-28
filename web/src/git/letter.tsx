import { LETTERS } from "./marks.ts"

/** How a file has changed, at the end of its row. */
export function Letter(props: { letter: string }) {
    const known = () => LETTERS[props.letter]
    return (
        <span class="letter" title={known()?.name} style={{ color: known() && `var(--${known()?.color})` }}>
            {props.letter}
        </span>
    )
}
