import { EditorView } from "@codemirror/view"
import { showFixes } from "./fixes.ts"
import type { Item } from "./menu.tsx"
import { renameSymbol } from "./rename.ts"
import { findReferences, goToDefinition, setMenu, wordAt } from "./symbols.ts"

/** The browser does not let a page read what was copied elsewhere when the connection is not encrypted. */
function itemsFor(view: EditorView, isOnWord: boolean): Item[] {
    const isSelected = !view.state.selection.main.empty
    const edit = (name: "cut" | "copy") => () => {
        view.focus()
        document.execCommand(name)
    }
    const paste = async () => {
        const text = await navigator.clipboard.readText().catch(() => "")
        if (text) view.dispatch(view.state.replaceSelection(text), { userEvent: "input.paste", scrollIntoView: true })
    }
    const symbol: Item[] = [
        { name: "Go to definition", shortcut: "f12", run: () => goToDefinition(view) },
        { name: "Find references", shortcut: "shift+f12", run: () => findReferences(view) },
    ]
    const change: Item[] = [
        { name: "Rename", shortcut: "f2", run: () => renameSymbol(view) },
        { name: "Fix", shortcut: "ctrl+.", run: () => showFixes(view) },
    ]
    const canPaste = !view.state.readOnly && navigator.clipboard?.readText
    return [
        ...(isOnWord ? symbol : []),
        ...(isOnWord && !view.state.readOnly ? change : []),
        ...(isSelected && !view.state.readOnly ? [{ name: "Cut", shortcut: "ctrl+x", run: edit("cut") }] : []),
        ...(isSelected ? [{ name: "Copy", shortcut: "ctrl+c", run: edit("copy") }] : []),
        ...(canPaste ? [{ name: "Paste", shortcut: "ctrl+v", run: paste }] : []),
    ]
}

/** The menu of a right click in the code. */
export const codeMenu = EditorView.domEventHandlers({
    contextmenu(event, view) {
        const at = { x: event.clientX, y: event.clientY }
        const pos = view.posAtCoords(at)
        // With shift, the user wants the menu of the browser. Firefox does not even ask then.
        if (pos === null || event.shiftKey) return false
        event.preventDefault()
        const { from, to } = view.state.selection.main
        if (pos < from || pos > to) view.dispatch({ selection: { anchor: pos } })
        setMenu({ at, items: itemsFor(view, wordAt(view, at) !== null) })
        return true
    },
})
