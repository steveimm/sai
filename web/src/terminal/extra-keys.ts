import { createSignal } from "solid-js"

const ARROWS = { "↑": "A", "↓": "B", "→": "C", "←": "D" }

/** The keys that the keyboard of a phone does not have. */
export type ExtraKey = "esc" | "tab" | keyof typeof ARROWS

/** What a terminal sends for a key. A program can ask for other arrow keys. */
export function sequenceOf(key: ExtraKey, hasApplicationArrows: boolean): string {
    if (key === "esc") return "\x1b"
    if (key === "tab") return "\t"
    return `\x1b${hasApplicationArrows ? "O" : "["}${ARROWS[key]}`
}

/** A ctrl key that is held for the next letter, and only for this one. */
export function createCtrl() {
    const [isHeld, setHeld] = createSignal(false)
    return {
        isHeld,
        press: () => setHeld(!isHeld()),
        /** Answers of the terminal to a program come the same way, and no letter stands alone in one. */
        apply: (keys: string) => {
            if (!isHeld() || !/^[a-z]$/i.test(keys)) return keys
            setHeld(false)
            return String.fromCharCode(keys.charCodeAt(0) & 0x1f)
        },
    }
}
