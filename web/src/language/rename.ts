import { LSPPlugin } from "@codemirror/lsp-client"
import type { Command, EditorView } from "@codemirror/view"
import type * as lsp from "vscode-languageserver-protocol"
import { isInFocusedGroup } from "../page/focus.ts"
import { applyEdit, openUnsaved } from "./edits.ts"
import { offsetOf } from "./errors.ts"
import { serverOfView, waitIn } from "./language.ts"
import { closeNote, showNote, showTooltip } from "./note.ts"

type Prepared = lsp.Range | { range: lsp.Range; placeholder: string } | { defaultBehavior: boolean } | null

/** Not every server looks at the new name, and what is none would break each place where it is used. */
export function isName(name: string, old: string): boolean {
    const isWord = (text: string) => /^(?:r#)?[\p{L}_$][\p{L}\p{N}_$]*$/u.test(text)
    return isWord(name) || (!isWord(old) && name !== "")
}

/** Asks for the new name in a field at the place of the old one. */
function askForName(view: EditorView, from: number, name: string, rename: (name: string, hasLeft: () => boolean) => Promise<void>) {
    const field = document.createElement("input")
    field.className = "cm-new-name"
    field.setAttribute("aria-label", "New name")
    field.spellcheck = false
    field.value = name
    let [isBusy, hasLeft] = [false, false]
    // The user can type in another group by the time a slow rename is done.
    const focus = () => isInFocusedGroup(view.dom) && view.focus()
    const leave = () => {
        if (hasLeft) return
        hasLeft = true
        closeNote(view)
        focus()
    }
    field.onkeydown = async (event) => {
        event.stopPropagation()
        if (event.key === "Escape") return leave()
        if (event.key !== "Enter" || event.isComposing || isBusy) return
        const wanted = field.value.trim()
        if (!wanted || wanted === name) return leave()
        if (!isName(wanted, name)) return
        isBusy = field.readOnly = true
        try {
            await rename(wanted, () => hasLeft)
            leave()
        } catch (error) {
            if (hasLeft) return
            focus()
            showNote(view, Math.min(from, view.state.doc.length), (error as Error).message, "error")
        }
    }
    field.oninput = () => field.classList.toggle("wrong", !isName(field.value.trim(), name))
    // Another window can take the focus for a moment.
    field.onblur = () => document.hasFocus() && !isBusy && field.isConnected && closeNote(view)
    showTooltip(view, from, () => ({ dom: field, mount: () => field.select() }))
    field.focus()
}

/** Gives the symbol at the cursor another name, in all files of the project. */
export const renameSymbol: Command = (view) => {
    const [plugin, server] = [LSPPlugin.get(view), serverOfView(view)]
    if (!plugin || !server) return false
    const { state } = view
    const { head } = state.selection.main
    const word = state.wordAt(head)
    const isWaiting = waitIn(view)
    const start = async () => {
        const refuse = (reason: string) => showNote(view, head, reason)
        if (!server.isReady()) return refuse(`${server.known.name} is not ready yet.`)
        if (!word) return
        // The server has to know them, or it would miss names or name wrong places.
        await openUnsaved(server)
        plugin.client.sync()
        const place = { textDocument: { uri: plugin.uri }, position: plugin.toPosition(head) }
        const found = await plugin.client.request<typeof place, Prepared>("textDocument/prepareRename", place)
        if (!isWaiting()) return
        if (!found) return refuse("This cannot be renamed.")
        const range = "range" in found ? found.range : "start" in found ? found : undefined
        const [from, to] = range ? [offsetOf(state.doc, range.start), offsetOf(state.doc, range.end)] : [word.from, word.to]
        const name = "placeholder" in found ? found.placeholder : state.sliceDoc(from, to)
        askForName(view, from, name, async (newName, hasLeft) => {
            const params = { ...place, newName }
            const ask = async () => {
                // The place is one of this text.
                if (view.state.doc !== state.doc) throw new Error("The text has changed in the meantime.")
                const edit = await plugin.client.request<typeof params, lsp.WorkspaceEdit | null>("textDocument/rename", params)
                if (hasLeft()) throw new Error("The user has given it up.")
                return edit
            }
            await applyEdit(server, ask, "This cannot be renamed.")
        })
    }
    start().catch((error) => showNote(view, Math.min(head, view.state.doc.length), error.message, "error"))
    return true
}
