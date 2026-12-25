import { EditorView } from "@codemirror/view"
import { insert } from "./sai.tsx"
import { selectedTab } from "./tabs.ts"

/** The selected lines of the view with the focus, such as `#10-20`. Those of the text before a change have other numbers now. */
function selectedLines(): string {
    const editor = document.activeElement?.closest<HTMLElement>(".cm-editor:not(.cm-merge-a)")
    const state = editor && EditorView.findFromDOM(editor)?.state
    if (!state || state.selection.main.empty) return ""
    const { from, to } = state.selection.main
    const first = state.doc.lineAt(from).number
    // A selection of whole lines ends at the start of the next one.
    const last = state.doc.lineAt(Math.max(from, to - 1)).number
    return first === last ? `#${first}` : `#${first}-${last}`
}

/** Names the selected file and its selected lines in the input of sai. */
export function mention() {
    const path = selectedTab()?.path
    if (path) insert(`@${/\s/.test(path) ? `"${path}"` : path}${selectedLines()} `)
}
