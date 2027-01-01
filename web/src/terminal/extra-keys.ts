import { createSignal } from "solid-js"

const ARROWS = { "↑": "A", "↓": "B", "→": "C", "←": "D" }

/** The keys besides ctrl that the keyboard of a phone does not have. */
export type ExtraKey = "esc" | "tab" | keyof typeof ARROWS

/** What a terminal sends for a key. A program can ask for other arrow keys, and ctrl changes only these. */
export function sequenceOf(key: ExtraKey, hasApplicationArrows: boolean, hasCtrl: boolean): string {
    if (key === "esc") return "\x1b"
    if (key === "tab") return "\t"
    const start = hasCtrl ? "[1;5" : hasApplicationArrows ? "O" : "["
    return `\x1b${start}${ARROWS[key]}`
}

/** A ctrl key that is held for the next key, and only for this one. */
export function createCtrl() {
    const [isHeld, setHeld] = createSignal(false)
    const take = () => {
        const wasHeld = isHeld()
        setHeld(false)
        return wasHeld
    }
    return {
        isHeld,
        press: () => setHeld(!isHeld()),
        /** Returns whether it was held, and lets it go. */
        take,
        /** For what the keyboard types. Answers of the terminal to a program come the same way, and are longer than one character. */
        apply: (keys: string) => {
            if ([...keys].length !== 1 || !take()) return keys
            return /[ @-_a-z]/.test(keys) ? String.fromCharCode(keys.charCodeAt(0) & 0x1f) : keys
        },
    }
}
