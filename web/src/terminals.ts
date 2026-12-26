import { createSignal } from "solid-js"
import { isFocusLost } from "./focus.ts"
import { places } from "./languages.ts"
import { setBottomOpen, showMiddle, showsBottom } from "./panes.ts"
import { remembered } from "./remembered.ts"
import { request, terminals } from "./server.ts"
import type { Closed } from "./types/Closed.ts"
import type { CloseTerminal } from "./types/CloseTerminal.ts"
import type { Shell } from "./types/Shell.ts"

/** What the user has chosen in the pane at the bottom: `errors`, `places` or the ID of a terminal. */
const [chosen, setChosen] = remembered<string>("bottom-tab", "errors", (stored) => typeof stored === "string")
/** The terminal that has to take the focus. A new one is not in the list yet. */
const [wantsFocus, setWantsFocus] = createSignal<string>()
/** The program for which a terminal was not closed yet. */
const [asking, setAsking] = createSignal<{ id: string; running: string }>()
const [problem, setProblem] = createSignal<string>()

export { asking, problem, setAsking, setProblem, setWantsFocus, wantsFocus }

/** What the pane shows. The chosen one can be gone. */
export function shownTab(): string {
    const [tab, open] = [chosen(), terminals()]
    if (tab === "places" && places()) return tab
    if (tab === "errors" || tab === "places") return "errors"
    return (open.find(({ id }) => id === tab) ?? open.at(-1))?.id ?? "errors"
}

/** The terminal that was used last, for the key. */
let last = ""
/** What had the focus before the key has given it to a terminal. */
let before: Element | null = null
let isStarting = false

export function showTab(tab: string) {
    setChosen(tab)
    setBottomOpen(true)
}

export function showTerminal(id: string, takesFocus = true) {
    last = id
    setChosen(id)
    showMiddle()
    setBottomOpen(true)
    setWantsFocus(takesFocus ? id : undefined)
}

export async function startTerminal() {
    if (isStarting) return
    isStarting = true
    setProblem(undefined)
    const from = document.activeElement
    try {
        const { id } = await request<Shell>("POST", "/api/terminals/start")
        // The user can have gone elsewhere in the meantime.
        showTerminal(id, document.activeElement === from || isFocusLost())
    } catch (error) {
        setProblem((error as Error).message)
        setBottomOpen(true)
    }
    isStarting = false
}

/** Closes a terminal. When a program runs in it, the user is asked first. */
export async function closeTerminal(id: string, isSure = false) {
    setAsking(undefined)
    setProblem(undefined)
    try {
        const { running } = await request<Closed>("POST", "/api/terminals/close", { id, isSure } satisfies CloseTerminal)
        if (running) setAsking({ id, running })
    } catch (error) {
        setProblem((error as Error).message)
    }
}

/** Hides the pane, and gives the focus back to where it was. */
export function closeBottom() {
    setBottomOpen(false)
    if (before instanceof HTMLElement && before !== document.body && before.checkVisibility()) before.focus()
    before = null
}

/** Goes to the terminal and back. The first time, it starts one. */
export function switchTerminal() {
    const focused = document.activeElement
    if (showsBottom() && focused?.closest(".shell")) return closeBottom()
    before = focused
    const known = [shownTab(), last].find((tab) => terminals().some(({ id }) => id === tab)) ?? terminals().at(-1)?.id
    if (known) showTerminal(known)
    else startTerminal()
}

/** After a terminal has ended that was on screen, the next one takes its place, or the pane is closed. */
export function goOn(hadFocus: boolean) {
    if (terminals().length === 0) {
        setChosen("errors")
        if (hadFocus) closeBottom()
        else setBottomOpen(false)
    } else if (hadFocus) showTerminal(shownTab())
}
