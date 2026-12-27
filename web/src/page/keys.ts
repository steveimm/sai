import { close } from "../editor/unsaved.ts"
import { switchWrapping } from "../editor/wrapping.ts"
import { switchTerminal } from "../terminal/terminals.ts"
import { setShowsNames, showsNames, showView, switchBottom, switchLeft, switchSai } from "./panes.ts"
import { goToChange, selectedTab } from "./tabs.ts"

interface Action {
    /** The first one is shown to the user. */
    keys: string[]
    run: () => void
}

function closeSelected() {
    const tab = selectedTab()
    if (tab) close(tab)
}

const goBy = (by: 1 | -1) => import("./jumps.ts").then(({ go }) => go(by))

/** There, alt and an arrow go to the next word. */
export const isMac = navigator.platform.startsWith("Mac")
/** The key that CodeMirror calls `Mod`. */
export const mod = isMac ? "cmd" : "ctrl"

/** Every shortcut of the page. */
export const actions = {
    files: { keys: ["ctrl+shift+e"], run: () => showView("files") },
    search: { keys: ["ctrl+shift+f"], run: () => showView("search") },
    changes: { keys: ["ctrl+shift+g"], run: () => showView("changes") },
    languages: { keys: ["ctrl+shift+x"], run: () => showView("languages") },
    names: { keys: ["ctrl+p"], run: () => setShowsNames(true) },
    left: { keys: ["ctrl+b"], run: switchLeft },
    bottom: { keys: ["ctrl+j"], run: switchBottom },
    sai: { keys: ["ctrl+alt+b"], run: switchSai },
    terminal: { keys: ["ctrl+`"], run: switchTerminal },
    // The documents need the text of CodeMirror, which the page does not load at the start.
    save: { keys: ["ctrl+s"], run: () => import("../editor/documents.ts").then(({ saveSelected }) => saveSelected()) },
    mention: { keys: ["ctrl+l"], run: () => import("../editor/mention.ts").then(({ mention }) => mention()) },
    // Firefox closes its own tab with ctrl+w, unless the user has cleared that.
    close: { keys: ["alt+w", "ctrl+w"], run: closeSelected },
    // VS Code has alt+f5, which many Linux desktops keep for themselves.
    nextChange: { keys: ["f7"], run: () => goToChange(1) },
    previousChange: { keys: ["shift+f7"], run: () => goToChange(-1) },
    wrap: { keys: ["alt+z"], run: switchWrapping },
    back: { keys: isMac ? ["ctrl+-"] : ["alt+arrowleft"], run: () => goBy(-1) },
    forward: { keys: isMac ? ["ctrl+shift+_"] : ["alt+arrowright"], run: () => goBy(1) },
} satisfies Record<string, Action>

/** The key below `esc`, which gives an accent or another character in many layouts. */
const BELOW_ESCAPE = "Backquote"

/** The name of a pressed key, such as `ctrl+shift+e`. */
export function nameOf(event: Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "altKey" | "shiftKey">): string {
    // Other layouts, input methods and alt on macOS give another character for a letter.
    const letter = /^Key([A-Z])$/.exec(event.code)?.[1]
    const other = event.code === BELOW_ESCAPE ? "`" : event.key
    const key = letter && !/^[a-z]$/i.test(event.key) ? letter : other
    const held = [event.ctrlKey && "ctrl", event.altKey && "alt", event.shiftKey && "shift"]
    return [...held.filter(Boolean), key.toLowerCase()].join("+")
}

/** sai and other programs use many keys, so only those that no program in a terminal can get are for the page there. */
export function actionFor(name: string, isInTerminal: boolean): Action | undefined {
    const isForPage = name.startsWith("ctrl+shift+") || [actions.sai, actions.terminal].some(({ keys }) => keys.includes(name))
    if (isInTerminal && !isForPage) return undefined
    return Object.values<Action>(actions).find((action) => action.keys.includes(name))
}

/** After a list is closed, the editor has the focus again at once, but CodeMirror brings its selection back only 10 milliseconds later. */
const SELECTION_TIME = 20

export function listenForKeys() {
    const press = (event: KeyboardEvent) => {
        const isInTerminal = document.activeElement?.closest(".sai, .shell") != null
        const action = actionFor(nameOf(event), isInTerminal)
        if (!action) return
        event.preventDefault()
        // A question has to be answered first, also one above a list.
        if (document.querySelector("dialog[open]:not(.picker)")) return
        event.stopPropagation()
        // The same key again must not take what was typed.
        if (action === actions.names && showsNames()) return
        const list = document.querySelector<HTMLDialogElement>(".picker")
        if (!list) return action.run()
        list.requestClose()
        setTimeout(action.run, SELECTION_TIME)
    }
    addEventListener("keydown", press, { capture: true })
}
