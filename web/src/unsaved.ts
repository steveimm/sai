import { createSignal } from "solid-js"
import { isReloading } from "./server.ts"
import { closeTab, isSame, type Tab, tabs } from "./tabs.ts"

/** A text that is not saved. The browser keeps it, so it is still there after a reload. */
export interface Draft {
    text: string
    separator: string
    /** That of the file from which the text comes. */
    hash: string
}

/** The paths of all files with unsaved text, also of those that nobody has looked at since the page was loaded. */
const [unsaved, setUnsaved] = createSignal<ReadonlySet<string>>(new Set())
/** The tab whose unsaved text would be lost. The user has to decide before it is closed. */
const [closing, setClosing] = createSignal<Tab>()

export { closing, setClosing, unsaved }

let prefix = ""

/** Comes before all others here, as `restoreTabs` does for the tabs. */
export function restoreUnsaved(folder: string) {
    prefix = `unsaved ${folder}\n`
    const keys = Object.keys(localStorage).filter((key) => key.startsWith(prefix))
    setUnsaved(new Set(keys.map((key) => key.slice(prefix.length))))
    addEventListener("beforeunload", (event) => {
        if (!isReloading() && tabs().some((tab) => isEditable(tab) && unsaved().has(tab.path))) event.preventDefault()
    })
}

export function markUnsaved(path: string) {
    if (!unsaved().has(path)) setUnsaved(new Set(unsaved()).add(path))
}

export function forgetDraft(path: string) {
    // It can be that of another window, which this one knows nothing about.
    if (!unsaved().has(path)) return
    localStorage.removeItem(prefix + path)
    setUnsaved(new Set([...unsaved()].filter((other) => other !== path)))
}

export function draftOf(path: string): Draft | undefined {
    if (!unsaved().has(path)) return undefined
    try {
        const draft: Partial<Draft> | null = JSON.parse(localStorage.getItem(prefix + path) ?? "null")
        const isValid = [draft?.text, draft?.separator, draft?.hash].every((value) => typeof value === "string")
        return isValid ? (draft as Draft) : undefined
    } catch {
        return undefined
    }
}

/** Returns whether the browser had room for it. */
export function storeDraft(path: string, draft: Draft): boolean {
    try {
        localStorage.setItem(prefix + path, JSON.stringify(draft))
        return true
    } catch {
        return false
    }
}

export function moveDraft(from: string, to: string) {
    if (!unsaved().has(from)) return
    const stored = localStorage.getItem(prefix + from)
    if (stored) localStorage.setItem(prefix + to, stored)
    forgetDraft(from)
    markUnsaved(to)
}

/** Whether a tab shows the text of the file itself, as the page can edit it. */
export function isEditable(tab: Tab): boolean {
    return tab.kind === "file" || !tab.staged
}

/** Closes a tab, or asks before that when its unsaved text has no other tab. */
export function close(tab: Tab) {
    const isShown = tabs().some((other) => other.path === tab.path && isEditable(other) && !isSame(tab, other))
    if (isEditable(tab) && unsaved().has(tab.path) && !isShown) setClosing(tab)
    else closeTab(tab)
}
