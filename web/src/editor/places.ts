import type { EditorState, StateEffect } from "@codemirror/state"
import type { Tab } from "../page/tabs.ts"

/** Where the user is in a file, with his cursors, what he can undo and how far he has scrolled. */
interface Place {
    state: EditorState
    scroll: StateEffect<unknown>
}

/** Each tab has its own, also those of the same file in two groups, and takes it along to another group. */
const places = new WeakMap<Tab, Place>()

export const placeOf = (tab: Tab) => places.get(tab)
export const keepPlace = (tab: Tab, place: Place) => places.set(tab, place)

/** A tab with another path is a new object. */
export function movePlace(from: Tab, to: Tab) {
    const place = places.get(from)
    if (place) places.set(to, place)
}
