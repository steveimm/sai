import { createSignal } from "solid-js"
import { closeTab, focusedGroup, openTab, type Tab, tabs } from "../page/tabs.ts"
import { isText, storedItem, storeItem } from "../remembered.ts"
import { checkBeforeReload } from "../server.ts"

/** A text that is not saved. It is still there after a reload, but only in this tab of the browser, so no other one can replace it. */
interface Draft {
    text: string
    separator: string
    /** That of the file from which the text comes. */
    hash: string
}

/** The paths of all files with unsaved text, also of those that nobody has looked at since the page was loaded. */
const [unsaved, setUnsaved] = createSignal<ReadonlySet<string>>(new Set())
/** The tab whose unsaved text would be lost, and its group. The user has to decide before it is closed. */
const [closing, setClosing] = createSignal<{ tab: Tab; group: number }>()

export { closing, setClosing, unsaved }

// A reload would keep the text, but Firefox does not ask before it closes a page that nobody has touched since.
checkBeforeReload(() => unsaved().size === 0)

let prefix = ""

/** Comes before all others here, as `restoreTabs` does for the tabs. */
export function restoreUnsaved(folder: string) {
    prefix = `unsaved ${folder}\n`
    const keys = Object.keys(sessionStorage).filter((key) => key.startsWith(prefix))
    setUnsaved(new Set(keys.map((key) => key.slice(prefix.length))))
    // Its tab is missing when the browser had no room for the list of tabs.
    for (const path of unsaved()) if (!tabs().some((tab) => isEditable(tab) && tab.path === path)) openTab({ kind: "file", path })
    addEventListener("beforeunload", (event) => {
        if (tabs().some(hasUnsavedText)) event.preventDefault()
    })
}

export function markUnsaved(path: string) {
    if (!unsaved().has(path)) setUnsaved(new Set(unsaved()).add(path))
}

export function forgetDraft(path: string) {
    if (!unsaved().has(path)) return
    sessionStorage.removeItem(prefix + path)
    setUnsaved(new Set([...unsaved()].filter((other) => other !== path)))
}

/** Removes the stored draft, and keeps the note that the text is unsaved. */
export function dropDraft(path: string) {
    sessionStorage.removeItem(prefix + path)
}

export function draftOf(path: string): Draft | undefined {
    const draft = storedItem("sessionStorage", prefix + path) as Partial<Draft> | null
    const isValid = [draft?.text, draft?.separator, draft?.hash].every(isText)
    return isValid ? (draft as Draft) : undefined
}

/** Returns whether the browser had room for it. */
export function storeDraft(path: string, draft: Draft): boolean {
    return storeItem("sessionStorage", prefix + path, JSON.stringify(draft))
}

/** Whether a tab shows the text of the file itself and can change it. The staged version and that of a commit can only be read. */
export function isEditable(tab: Tab): boolean {
    return tab.kind === "file" || (tab.kind === "diff" && !tab.staged)
}

export const hasUnsavedText = (tab: Tab) => isEditable(tab) && unsaved().has(tab.path)

/** Closes a tab, or asks before that when its unsaved text has no other tab. */
export function close(tab: Tab, group = focusedGroup()) {
    const isLast = tabs().filter((other) => other.path === tab.path && isEditable(other)).length === 1
    if (hasUnsavedText(tab) && isLast) return setClosing({ tab, group })
    closeTab(tab, group)
}
