import { Facet } from "@codemirror/state"
import { EditorView } from "@codemirror/view"
import { mod } from "../page/keys.ts"
import { type Item, openMenu, type Point } from "../parts/menu.tsx"
import { mention } from "./mention.ts"

/** What the menu has in addition at a place in the text, such as from a language server. */
export const menuItems = Facet.define<(view: EditorView, at: Point) => Item[]>()

/** The browser does not let a page read what was copied elsewhere when the connection is not encrypted. */
function itemsFor(view: EditorView, at: Point): Item[] {
    const { readOnly, selection } = view.state
    const isSelected = !selection.main.empty
    const edit = (name: "cut" | "copy") => () => {
        view.focus()
        document.execCommand(name)
    }
    const paste = async () => {
        const text = await navigator.clipboard.readText().catch(() => "")
        if (text) view.dispatch(view.state.replaceSelection(text), { userEvent: "input.paste", scrollIntoView: true })
    }
    const canPaste = !readOnly && navigator.clipboard?.readText
    return [
        ...(isSelected ? [{ name: "Add to sai", shortcut: `${mod}+l`, run: () => mention(view) }] : []),
        ...view.state.facet(menuItems).flatMap((itemsAt) => itemsAt(view, at)),
        ...(isSelected && !readOnly ? [{ name: "Cut", shortcut: `${mod}+x`, run: edit("cut") }] : []),
        ...(isSelected ? [{ name: "Copy", shortcut: `${mod}+c`, run: edit("copy") }] : []),
        ...(canPaste ? [{ name: "Paste", shortcut: `${mod}+v`, run: paste }] : []),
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
        const items = itemsFor(view, at)
        if (items.length > 0) openMenu(at, items)
        return true
    },
})
