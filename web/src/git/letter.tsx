/** The letters of VS Code. */
const LETTERS: Record<string, { name: string; color?: string }> = {
    M: { name: "Modified" },
    T: { name: "Another type of file" },
    R: { name: "Renamed" },
    C: { name: "Copied" },
    A: { name: "Added", color: "green" },
    U: { name: "Untracked", color: "green" },
    D: { name: "Deleted", color: "red" },
    "!": { name: "Conflict", color: "red" },
}

/** How a file has changed, at the end of its row. */
export function Letter(props: { letter: string }) {
    const known = () => LETTERS[props.letter]
    return (
        <span class="letter" title={known()?.name} style={{ color: known()?.color && `var(--${known()?.color})` }}>
            {props.letter}
        </span>
    )
}
