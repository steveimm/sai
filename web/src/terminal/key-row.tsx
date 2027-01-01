import type { Terminal } from "@xterm/xterm"
import { For, Show } from "solid-js"
import { type createCtrl, type ExtraKey, sequenceOf } from "./extra-keys.ts"

interface Props {
    keys: ExtraKey[]
    /** With it, ctrl stands behind the first two keys. */
    ctrl?: ReturnType<typeof createCtrl>
    terminal: { xterm: Terminal; use: () => void }
}

/** Keys for the terminal above them, as if they were typed there. */
export default function KeyRow(props: Props) {
    const press = (key: ExtraKey) => {
        const { xterm, use } = props.terminal
        use()
        xterm.input(sequenceOf(key, xterm.modes.applicationCursorKeysMode))
    }
    return (
        <div class="key-row">
            <For each={props.keys}>
                {(key, index) => (
                    <>
                        <Show when={index() === 2 && props.ctrl}>
                            {(ctrl) => (
                                <button type="button" aria-pressed={ctrl().isHeld()} onClick={() => ctrl().press()}>
                                    ctrl
                                </button>
                            )}
                        </Show>
                        <button type="button" onClick={() => press(key)}>
                            {key}
                        </button>
                    </>
                )}
            </For>
        </div>
    )
}
