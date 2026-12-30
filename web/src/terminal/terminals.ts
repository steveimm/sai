import { createEffect, createSignal, on } from "solid-js"
import { places } from "../language/languages.ts"
import { mayTakeFocus } from "../page/focus.ts"
import { isTerminal, mode, setBottomOpen, showMiddle, showsBottom } from "../page/panes.ts"
import { createAttempt } from "../parts/attempt.ts"
import { isText, remembered } from "../remembered.ts"
import { request, terminals } from "../server.ts"
import type { Closed } from "../types/Closed.ts"
import type { CloseTerminal } from "../types/CloseTerminal.ts"
import type { Shell } from "../types/Shell.ts"

/** The chosen list or shell in Code, and the shell to return to even while the list is open. */
let [chosen, setChosen] = createSignal("errors") as ReturnType<typeof remembered<string>>
let [last, setLast] = createSignal("") as ReturnType<typeof remembered<string>>
const [wantsFocus, setWantsFocus] = createSignal<string>()
const [asking, setAsking] = createSignal<{ id: string; running: string }>()
const { attempt, problem, setProblem } = createAttempt()

export { asking, problem, setAsking, setProblem, setWantsFocus, wantsFocus }

export function restoreTerminals(folder: string) {
    ;[chosen, setChosen] = remembered(`bottom-tab ${folder}`, "errors", isText)
    ;[last, setLast] = remembered(`shell ${folder}`, "", isText)
}

function selectedShell() {
    const open = terminals() ?? []
    return open.find(({ id }) => id === last())?.id ?? open.at(-1)?.id
}

/** Terminal and Code show the same shell, unless Code shows a list. */
export function shownTab(): string {
    if (isTerminal()) return selectedShell() ?? ""
    const tab = chosen()
    if (tab === "places" && places()) return tab
    if (tab === "errors" || tab === "places") return "errors"
    return selectedShell() ?? "errors"
}

/** Wait for the first list. Only entering Terminal can start a shell, closing the last one takes the user back to Code. */
export function followMode() {
    createEffect(
        on([isTerminal, terminals], ([full, open], previous) => {
            if (!open) return
            const [wasFull, before] = previous ?? []
            const id = selectedShell()
            // Keep the fallback when another tab opens a shell. A newly chosen ID can still be on its way.
            const wasKnown = !before?.length || !last() || before.some((shell) => shell.id === last())
            if (id && id !== last() && wasKnown) setLast(id)

            if (!full) return
            if (id) {
                if (!wasFull || !before?.length) setWantsFocus(id)
            } else if (!wasFull || !before) startTerminal()
            else if (before.length) showMiddle()
        }),
    )
}

/** What had the focus before the key has given it to a terminal. */
let before: Element | null = null
let isStarting = false

export function showTab(tab: string) {
    setChosen(tab)
    if (tab !== "errors" && tab !== "places") setLast(tab)
    setBottomOpen(true)
}

export function showTerminal(id: string, takesFocus = true) {
    if (isTerminal()) setLast(id)
    else {
        showMiddle()
        showTab(id)
    }
    setWantsFocus(takesFocus ? id : undefined)
}

export async function startTerminal() {
    if (isStarting) return
    isStarting = true
    const from = document.activeElement
    const [startedIn, tab, selected] = [mode(), chosen(), last()]
    const shell = await attempt(() => request<Shell>("POST", "/api/terminals/start"))
    isStarting = false

    // An answer to an earlier click must not change the mode or move the focus.
    if (mode() !== startedIn || chosen() !== tab || (last() !== selected && last() !== shell?.id)) return
    if (shell) showTerminal(shell.id, document.activeElement === from || mayTakeFocus(".terminals"))
    else if (!isTerminal()) setBottomOpen(true)
}

/** Closes a terminal. When a program runs in it, the user is asked first. */
export async function closeTerminal(id: string, isSure = false) {
    setAsking(undefined)
    const closed = await attempt(() => request<Closed>("POST", "/api/terminals/close", { id, isSure } satisfies CloseTerminal))
    if (closed?.running) setAsking({ id, running: closed.running })
}

/** Hides the pane, and gives the focus back to where it was. */
export function closeBottom() {
    setBottomOpen(false)
    if (before instanceof HTMLElement && before !== document.body && before.checkVisibility()) before.focus()
    before = null
}

/** Goes to the terminal and back. The first time, it starts one. */
export function switchTerminal() {
    if (isTerminal()) return showMiddle()
    const focused = document.activeElement
    if (showsBottom() && focused?.closest(".shell")) return closeBottom()
    before = focused
    const known = selectedShell()
    if (known) showTerminal(known)
    else startTerminal()
}

/** After a terminal has ended that was on screen, the next one takes its place, or the pane is closed. */
export function goOn(hadFocus: boolean) {
    if (terminals()?.length === 0) {
        if (isTerminal()) return showMiddle()
        if (chosen() === "errors" || chosen() === "places") return
        setChosen("errors")
        if (hadFocus) closeBottom()
        else setBottomOpen(false)
    } else if (hadFocus && shownTab() === selectedShell()) setWantsFocus(shownTab())
}
