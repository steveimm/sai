import { close } from "../editor/unsaved.ts"
import { switchWrapping } from "../editor/wrapping.ts"
import { closeMenu } from "../parts/menu.ts"
import { switchTerminal } from "../terminal/terminals.ts"
import { isTerminal, setAround, setMode, setShowsNames, showsNames, showView, switchBottom, switchLeft, switchSai } from "./panes.ts"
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

export const isMac = navigator.platform.startsWith("Mac")
/** The key for shortcuts, which CodeMirror calls `Mod`. On macOS, ctrl moves the cursor and deletes in a text. */
export const mod = isMac ? "cmd" : "ctrl"
/** The key with this label on a Mac deletes to the left. */
export const deleteKey = isMac ? "fn+delete" : "delete"
export const holdsMod = (event: Pick<KeyboardEvent | MouseEvent, "ctrlKey" | "metaKey">) => (isMac ? event.metaKey : event.ctrlKey)

/** Every shortcut of the page. */
export const actions = {
    // Firefox switches to its own tabs with these keys, with alt on Linux and cmd on macOS, and the page keeps the first three.
    codeMode: { keys: [`${isMac ? "cmd" : "alt"}+1`], run: () => setMode("code") },
    chatMode: { keys: [`${isMac ? "cmd" : "alt"}+2`], run: () => setMode("chat") },
    terminalMode: { keys: [`${isMac ? "cmd" : "alt"}+3`], run: () => setMode("terminal") },
    files: { keys: [`${mod}+shift+e`], run: () => showView("files") },
    search: { keys: [`${mod}+shift+f`], run: () => showView("search") },
    // On macOS too, as in VS Code, because cmd goes to the match before with this key there.
    changes: { keys: ["ctrl+shift+g"], run: () => showView("changes") },
    languages: { keys: [`${mod}+shift+x`], run: () => showView("languages") },
    names: { keys: [`${mod}+p`], run: () => setShowsNames(true) },
    left: { keys: [`${mod}+b`], run: switchLeft },
    bottom: { keys: [`${mod}+j`], run: switchBottom },
    sai: { keys: [`${mod}+alt+b`], run: switchSai },
    // On macOS too, where cmd with this key switches between windows.
    terminal: { keys: ["ctrl+`"], run: switchTerminal },
    // The documents need the text of CodeMirror, which the page does not load at the start.
    save: { keys: [`${mod}+s`], run: () => import("../editor/documents.ts").then(({ saveSelected }) => saveSelected()) },
    mention: { keys: [`${mod}+l`], run: () => import("../editor/mention.ts").then(({ mention }) => mention()) },
    // Firefox closes its own tab with the second one, unless the user has cleared that.
    close: { keys: ["alt+w", `${mod}+w`], run: closeSelected },
    // VS Code has alt+f5, which many Linux desktops keep for themselves.
    nextChange: { keys: ["f7"], run: () => goToChange(1) },
    previousChange: { keys: ["shift+f7"], run: () => goToChange(-1) },
    wrap: { keys: ["alt+z"], run: switchWrapping },
    // On macOS, alt and an arrow go to the next word.
    back: { keys: isMac ? ["ctrl+-"] : ["alt+arrowleft"], run: () => goBy(-1) },
    forward: { keys: isMac ? ["ctrl+shift+_"] : ["alt+arrowright"], run: () => goBy(1) },
} satisfies Record<string, Action>

/** The key below `esc`, which gives an accent or another character in many layouts. */
const BELOW_ESCAPE = "Backquote"

/** The name of a pressed key, such as `ctrl+shift+e`. */
export function nameOf(event: Pick<KeyboardEvent, "key" | "code" | "metaKey" | "ctrlKey" | "altKey" | "shiftKey">): string {
    // Other layouts, input methods and alt on macOS give another character for a letter or a digit.
    // No shortcut has ctrl and a digit, so with ctrl the key keeps its character, such as - on Digit6.
    const fromCode = /^Key([A-Z])$/.exec(event.code)?.[1] ?? (event.ctrlKey ? undefined : /^Digit(\d)$/.exec(event.code)?.[1])
    // A digit of the numpad gets its own name, because alt with one types a character on Windows.
    const numpad = /^Numpad(\d)$/.exec(event.code)?.[1]
    const other = event.code === BELOW_ESCAPE ? "`" : event.key
    const key = numpad ? `numpad${numpad}` : fromCode && !/^[a-z0-9]$/i.test(event.key) ? fromCode : other
    const held = [event.metaKey && "cmd", event.ctrlKey && "ctrl", event.altKey && "alt", event.shiftKey && "shift"]
    return [...held.filter(Boolean), key.toLowerCase()].join("+")
}

/**
 * sai and other programs use many keys, so the page takes only those with cmd there, or with ctrl and shift on other systems.
 * Those in `own` are for the page too, although a program could use them.
 */
export function actionFor(name: string, isInTerminal: boolean): Action | undefined {
    const modes: Action[] = [actions.codeMode, actions.chatMode, actions.terminalMode]
    const own: Action[] = [actions.sai, actions.terminal, actions.changes, ...modes]
    const isForPage = name.startsWith(isMac ? "cmd+" : "ctrl+shift+") || own.some(({ keys }) => keys.includes(name))
    if (isInTerminal && !isForPage) return undefined
    const { terminal, names, files, search, changes, languages } = actions
    const available: Action[] = isTerminal() ? [terminal, names, files, search, changes, languages, ...modes] : Object.values(actions)
    return available.find((action) => action.keys.includes(name))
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
        // It gives the focus back, which the action can need.
        setAround(undefined)
        closeMenu()
        const list = document.querySelector<HTMLDialogElement>(".picker")
        if (!list) return action.run()
        list.requestClose()
        setTimeout(action.run, SELECTION_TIME)
    }
    addEventListener("keydown", press, { capture: true })
}
