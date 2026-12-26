import { EditorView } from "@codemirror/view"
import { beforeJump, goTo, openTab, type Place, previewTab, selectedTab, type Tab, tabs } from "./tabs.ts"

interface Spot {
    tab: Tab
    place?: Place
}

/** The places that the user has left by a jump, and where he is among them. */
let spots: Spot[] = []
let at = 0
let isMoving = false

/** The editor on screen. In a diff, it is the one with the text after the change. */
export function shownView(): EditorView | null {
    const editors = [...document.querySelectorAll<HTMLElement>(".middle .cm-editor:not(.cm-merge-a)")]
    const shown = editors.find((editor) => editor.clientWidth > 0)
    return shown ? EditorView.findFromDOM(shown) : null
}

function here(): Spot | undefined {
    const [tab, view] = [selectedTab(), shownView()]
    if (!tab || !view) return tab && { tab }
    const { head } = view.state.selection.main
    const line = view.state.doc.lineAt(head)
    return { tab, place: { line: line.number, column: head - line.from + 1 } }
}

const isSameSpot = (one: Spot | undefined, other: Spot) =>
    JSON.stringify(one?.tab) === JSON.stringify(other.tab) && one?.place?.line === other.place?.line

beforeJump(() => {
    const now = here()
    if (isMoving || !now) return
    // The places after this one are gone.
    spots = spots.slice(0, at)
    if (!isSameSpot(spots.at(-1), now)) spots.push(now)
    at = spots.length
})

/** Goes back to the place before the last jump, or forward again. */
export function go(by: 1 | -1) {
    const [now, next] = [here(), spots[at + by]]
    if (!next) return
    if (now) spots[at] = now
    at += by
    isMoving = true
    // A tab that the next file has taken comes back in the same way.
    const isOpen = tabs().some((tab) => isSameSpot({ tab }, { tab: next.tab }))
    goTo(next.tab, next.place, isOpen ? openTab : previewTab)
    isMoving = false
}
