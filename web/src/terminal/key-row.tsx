import { For } from "solid-js"
import { type ExtraKey, sequenceOf } from "./extra-keys.ts"
import type { createTerminal } from "./terminal.ts"

const KEYS: (ExtraKey | "ctrl")[] = ["esc", "tab", "ctrl", "↑", "↓", "←", "→"]

/** Keys for the terminal above them, as if they were typed there. */
export default function KeyRow(props: { terminal: ReturnType<typeof createTerminal> }) {
    const press = (key: ExtraKey | "ctrl") => {
        const { xterm, use, ctrl } = props.terminal
        if (key === "ctrl") return ctrl.press()
        use()
        xterm.input(sequenceOf(key, xterm.modes.applicationCursorKeysMode, ctrl.take()))
    }
    return (
        <div class="key-row">
            <For each={KEYS}>
                {(key) => (
                    <button
                        type="button"
                        aria-pressed={key === "ctrl" ? props.terminal.ctrl.isHeld() : undefined}
                        onClick={() => press(key)}
                    >
                        {key}
                    </button>
                )}
            </For>
        </div>
    )
}
