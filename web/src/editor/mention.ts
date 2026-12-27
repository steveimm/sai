import { EditorView } from "@codemirror/view"
import { selectedTab } from "../page/tabs.ts"
import { insert } from "../terminal/sai.tsx"

function focusedView(): EditorView | null {
    const editor = document.activeElement?.closest<HTMLElement>(".cm-editor")
    return editor ? EditorView.findFromDOM(editor) : null
}

/** The selected lines, such as `#10-20`. Those of the text before a change and in a commit have other numbers now. */
function selectedLines({ dom, state }: EditorView): string {
    if (state.selection.main.empty || dom.matches(".cm-merge-a") || selectedTab()?.kind === "commit") return ""
    const { from, to } = state.selection.main
    const first = state.doc.lineAt(from).number
    // A selection of whole lines ends at the start of the next one.
    const last = state.doc.lineAt(Math.max(from, to - 1)).number
    return first === last ? `#${first}` : `#${first}-${last}`
}

/** Names the selected file and its selected lines in the input of sai. */
export function mention(view = focusedView()) {
    const path = selectedTab()?.path
    if (path) insert(`@${/\s/.test(path) ? `"${path}"` : path}${view ? selectedLines(view) : ""} `)
}
