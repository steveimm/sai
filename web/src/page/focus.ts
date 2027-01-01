import { isCode, isTerminal } from "./panes.ts"
import { isPhone } from "./phone.ts"
import { focusedGroup, focusTab, selectedTab } from "./tabs.ts"

/** The part of a group below its tabs and the path. */
export const textIn = (group: number) => `[data-group="${group}"] .views`
/** Whether the keys of the page are for what is around an element, such as a view of a file. */
export const isInFocusedGroup = (element: Element) => element.closest(textIn(focusedGroup())) !== null

/** Whether nothing has the focus that the user can see, such as after the pane with it was closed. */
export function isFocusLost(): boolean {
    const now = document.activeElement
    return !now || now === document.body || !now.checkVisibility()
}

/** Whether a view that had to wait may take the focus now: only while the user has not gone from this part of the page to another one. */
export const mayTakeFocus = (part: string) => isFocusLost() || document.activeElement?.closest(part) != null

/**
 * A click on a button or a border does not take the keys away from where they went before.
 * Only a name in a list gets the focus, and no copy of one at its top.
 */
export function listenForPresses() {
    const press = (event: MouseEvent) => {
        if ((event.target as Element).closest("button:not(.rows .name), .sticky, .border")) event.preventDefault()
    }
    addEventListener("mousedown", press, { capture: true })
}

/**
 * Gives a lost focus to the text. Without one, the middle gets it, where the keys of the page work, and not sai, which has its own.
 * On a phone, only a tap does that, because it opens the keyboard.
 */
export function keepFocus() {
    if (isPhone() || !isFocusLost()) return
    if (isTerminal()) return document.querySelector<HTMLElement>(".terminals .view:not([hidden]) textarea")?.focus()
    const tab = selectedTab()
    if (isCode() && tab) focusTab(tab)
    else document.querySelector<HTMLElement>(isCode() ? ".views" : ".sai textarea")?.focus()
}
