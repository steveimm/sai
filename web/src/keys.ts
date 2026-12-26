import { setShowsNames, showView, switchBottom, switchLeft, switchSai } from "./panes.ts"
import { goToChange, selectedTab } from "./tabs.ts"
import { close } from "./unsaved.ts"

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
const isMac = navigator.platform.startsWith("Mac")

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
    // The documents need the text of CodeMirror, which the page does not load at the start.
    save: { keys: ["ctrl+s"], run: () => import("./documents.ts").then(({ saveSelected }) => saveSelected()) },
    mention: { keys: ["ctrl+l"], run: () => import("./mention.ts").then(({ mention }) => mention()) },
    // Firefox closes its own tab with ctrl+w, unless the user has cleared that.
    close: { keys: ["alt+w", "ctrl+w"], run: closeSelected },
    // VS Code has alt+f5, which many Linux desktops keep for themselves.
    nextChange: { keys: ["f7"], run: () => goToChange(1) },
    previousChange: { keys: ["shift+f7"], run: () => goToChange(-1) },
    back: { keys: isMac ? ["ctrl+-"] : ["alt+arrowleft"], run: () => goBy(-1) },
    forward: { keys: isMac ? ["ctrl+shift+_"] : ["alt+arrowright"], run: () => goBy(1) },
} satisfies Record<string, Action>

/** The name of a pressed key, such as `ctrl+shift+e`. */
export function nameOf(event: Pick<KeyboardEvent, "key" | "code" | "ctrlKey" | "altKey" | "shiftKey">): string {
    // Other layouts, input methods and alt on macOS give another character for a letter.
    const letter = /^Key([A-Z])$/.exec(event.code)?.[1]
    const key = letter && !/^[a-z]$/i.test(event.key) ? letter : event.key
    const held = [event.ctrlKey && "ctrl", event.altKey && "alt", event.shiftKey && "shift"]
    return [...held.filter(Boolean), key.toLowerCase()].join("+")
}

/** sai uses many keys itself, so only those that no program in a terminal can get are for the page there. */
export function actionFor(name: string, isInSai: boolean): Action | undefined {
    if (isInSai && !name.startsWith("ctrl+shift+") && !actions.sai.keys.includes(name)) return undefined
    return Object.values<Action>(actions).find((action) => action.keys.includes(name))
}

export function listenForKeys() {
    const press = (event: KeyboardEvent) => {
        const isInSai = document.activeElement?.closest(".sai") != null
        const action = actionFor(nameOf(event), isInSai)
        if (!action) return
        event.preventDefault()
        event.stopPropagation()
        action.run()
    }
    addEventListener("keydown", press, { capture: true })
}
