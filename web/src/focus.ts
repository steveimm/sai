import { isCode } from "./panes.ts"
import { focusTab, selectedTab } from "./tabs.ts"

/** Whether nothing has the focus that the user can see, such as after the pane with it was closed. */
export function isFocusLost(): boolean {
    const now = document.activeElement
    return !now || now === document.body || !now.checkVisibility()
}

/** Whether a view that had to wait may take the focus now: only while the user has not gone from this part of the page to another one. */
export const mayTakeFocus = (part: string) => isFocusLost() || document.activeElement?.closest(part) != null

/** Gives a lost focus to the text. Without one, the middle gets it, where the keys of the page work, and not sai, which has its own. */
export function keepFocus() {
    if (!isFocusLost()) return
    const tab = selectedTab()
    if (isCode() && tab) focusTab(tab)
    else document.querySelector<HTMLElement>(isCode() ? ".views" : ".sai textarea")?.focus()
}
