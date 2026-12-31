import { forEachDiagnostic } from "@codemirror/lint"
import { LSPPlugin } from "@codemirror/lsp-client"
import { type EditorState, RangeSet, StateEffect, StateField } from "@codemirror/state"
import { type Command, type EditorView, GutterMarker, gutterLineClass, ViewPlugin, type ViewUpdate } from "@codemirror/view"
import type * as lsp from "vscode-languageserver-protocol"
import { type Item, openMenu } from "../parts/menu.tsx"
import { applyEdit } from "./edits.ts"
import { offsetOf } from "./errors.ts"
import { type Server, serverOfView } from "./language.ts"
import { showNote } from "./note.ts"

/** How long the cursor has to stay in a line with an error before it is asked for fixes, in milliseconds. */
const LOOK_AFTER = 400
/** More would not fit on the screen. The best ones come first. */
const MAX_FIXES = 20

/** The errors in this line, as the places that decide whether it can have a fix. */
const errorsIn = (state: EditorState, line: { from: number; to: number }) => {
    let found = ""
    forEachDiagnostic(state, (_, from, to) => {
        if (from <= line.to && to >= line.from) found += ` ${from}:${to}`
    })
    return found
}

/** The question for fixes at the cursor. Those for an error in its line count too, also when the cursor is next to it. */
function questionAt(view: EditorView, only?: string[]): lsp.CodeActionParams | undefined {
    const [plugin, server] = [LSPPlugin.get(view), serverOfView(view)]
    if (!plugin || !server?.isReady() || !plugin.client.serverCapabilities?.codeActionProvider) return undefined
    const file = server.fileOf(view)
    // A view that the server has not caught up with has no errors in a text that it knows.
    if (!file || plugin.syncedDoc !== file.doc) return undefined
    const { doc, selection } = view.state
    const { from, to, head } = selection.main
    // The places of the errors are in the text that the server has, and the question is sent with this one.
    const at = (position: lsp.Position) => plugin.unsyncedChanges.mapPos(offsetOf(file.doc, position))
    // Errors that the server has not said for this text yet would go out at the wrong places, so the question names none.
    const errors =
        file.errorsDoc === file.doc
            ? (server.errors().get(file.path) || []).map(({ range, ...error }) => {
                  const start = at(range.start)
                  return { ...error, range: { start: plugin.toPosition(start), end: plugin.toPosition(Math.max(start, at(range.end))) } }
              })
            : []
    const isIn = (error: lsp.Diagnostic, from: number, to: number) => {
        return offsetOf(doc, error.range.start) <= to && offsetOf(doc, error.range.end) >= from
    }
    const here = errors.filter((error) => isIn(error, from, to))
    const line = doc.lineAt(head)
    const diagnostics = here.length > 0 ? here : errors.filter((error) => isIn(error, line.from, line.to)).slice(0, 1)
    const range = here.length > 0 || diagnostics.length === 0 ? undefined : diagnostics[0].range
    return {
        textDocument: { uri: plugin.uri },
        range: range ?? { start: plugin.toPosition(from), end: plugin.toPosition(to) },
        context: { diagnostics, only },
    }
}

/** What the server can change, the best first. */
async function fixesFor({ client }: Server, params: lsp.CodeActionParams | undefined): Promise<lsp.CodeAction[]> {
    if (!params) return []
    client.sync()
    const found = await client.request<typeof params, (lsp.CodeAction | lsp.Command)[] | null>("textDocument/codeAction", params)
    // A command would be run by the server, which then asks the page for things that it cannot do.
    const usable = (found ?? []).filter((action): action is lsp.CodeAction => {
        return !("disabled" in action && action.disabled) && ("edit" in action || ("data" in action && action.data != null))
    })
    const rank = ({ kind, isPreferred }: lsp.CodeAction) => (isPreferred ? 0 : kind?.startsWith("quickfix") ? 1 : 2)
    return usable.sort((one, other) => rank(one) - rank(other))
}

/** Shows what the server can change at the cursor. */
export const showFixes: Command = (view) => {
    const server = serverOfView(view)
    if (!server) return false
    const { doc, selection } = view.state
    const { head } = selection.main
    const refuse = (reason: string, kind?: string) => showNote(view, Math.min(head, view.state.doc.length), reason, kind)
    const question = questionAt(view)
    // The one in the menu can be about an older text of another file.
    const ask = async ({ title }: lsp.CodeAction, index: number) => {
        if (view.state.doc !== doc) throw new Error("The text has changed in the meantime.")
        const action = (await fixesFor(server, question)).filter((action) => action.title === title)[index]
        if (!action || action.edit) return action?.edit
        return (await server.client.request<lsp.CodeAction, lsp.CodeAction | null>("codeAction/resolve", action))?.edit
    }
    const show = async () => {
        const fixes = await fixesFor(server, question)
        if (view.state.doc !== doc || !view.state.selection.eq(selection)) return
        if (fixes.length === 0) return refuse(server.isReady() ? "No fixes here" : `${server.known.name} is not ready yet.`)
        const items: Item[] = fixes.slice(0, MAX_FIXES).map((action) => {
            const index = fixes.filter(({ title }) => title === action.title).indexOf(action)
            const run = () => applyEdit(server, () => ask(action, index), "The server has no change for this.")
            return { name: action.title, run: () => run().catch((error) => refuse(error.message, "error")) }
        })
        const at = view.coordsAtPos(head)
        openMenu({ x: at?.left ?? 0, y: at?.bottom ?? 0 }, items)
    }
    show().catch((error) => refuse(error.message, "error"))
    return true
}

const setLamp = StateEffect.define<number | null>()

const lamp = new (class extends GutterMarker {
    elementClass = "cm-lamp"
})()

/** The start of the line whose errors have a fix. */
const lamps = StateField.define<number | null>({
    create: () => null,
    update(at, { effects, docChanged, changes, state, selection }) {
        for (const effect of effects) if (effect.is(setLamp)) return effect.value
        if (at === null || docChanged) return at === null ? null : changes.mapPos(at)
        return selection && state.doc.lineAt(state.selection.main.head).from !== at ? null : at
    },
    provide: (field) => gutterLineClass.from(field, (at) => (at === null ? RangeSet.empty : RangeSet.of(lamp.range(at)))),
})

/** Looks for fixes only while the cursor rests in a line with an error, so the mark comes seldom and never moves the text. */
const look = ViewPlugin.fromClass(
    class {
        readonly view: EditorView
        timer: ReturnType<typeof setTimeout> | undefined
        /** The line of the cursor and its errors, as the last scheduled look saw them. */
        looked: string | undefined

        constructor(view: EditorView) {
            this.view = view
            view.dom.addEventListener("mousedown", this.press)
        }

        /** A click on the mark does the same as the key. */
        press = (event: MouseEvent) => {
            if (event.button !== 0 || !(event.target as Element).closest(".cm-foldGutter .cm-lamp")) return
            event.preventDefault()
            event.stopPropagation()
            showFixes(this.view)
        }

        update({ view, docChanged, selectionSet, transactions }: ViewUpdate) {
            // The lamp of this plugin is its own answer and asks for nothing again.
            if (!docChanged && !selectionSet && !transactions.some(({ effects }) => effects.some((effect) => !effect.is(setLamp)))) return
            const { state } = view
            const line = state.doc.lineAt(state.selection.main.head)
            // The same line with the same errors gets the same answer, so the last look still holds.
            const seen = line.from + errorsIn(state, line)
            if (!docChanged && seen === this.looked) return
            this.looked = seen
            clearTimeout(this.timer)
            this.timer = setTimeout(async () => {
                const { state } = view
                const line = state.doc.lineAt(state.selection.main.head)
                const server = errorsIn(state, line) && serverOfView(view)
                const isThere = server && (await fixesFor(server, questionAt(view, ["quickfix"])).catch(() => [])).length > 0
                if (view.state.doc !== state.doc || !view.state.selection.eq(state.selection)) return
                const now = view.state.field(lamps)
                const next = isThere ? line.from : null
                if (now !== next) view.dispatch({ effects: setLamp.of(next) })
            }, LOOK_AFTER)
        }

        destroy() {
            clearTimeout(this.timer)
            this.view.dom.removeEventListener("mousedown", this.press)
        }
    },
)

export const fixes = [lamps, look]
