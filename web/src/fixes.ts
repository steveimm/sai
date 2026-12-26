import { forEachDiagnostic } from "@codemirror/lint"
import { LSPPlugin } from "@codemirror/lsp-client"
import { type EditorState, RangeSet, StateEffect, StateField } from "@codemirror/state"
import { type Command, type EditorView, GutterMarker, gutterLineClass, ViewPlugin, type ViewUpdate } from "@codemirror/view"
import type * as lsp from "vscode-languageserver-protocol"
import { applyEdit } from "./edits.ts"
import { offsetOf } from "./errors.ts"
import { serverOfView } from "./language.ts"
import type { Item } from "./menu.tsx"
import { showNote } from "./note.ts"
import { setMenu } from "./symbols.ts"

/** How long the cursor has to stay in a line with an error before it is asked for fixes, in milliseconds. */
const LOOK_AFTER = 400
/** More would not fit on the screen. The best ones come first. */
const MAX_FIXES = 20

const hasError = (state: EditorState, line: { from: number; to: number }) => {
    let isThere = false
    forEachDiagnostic(state, (_, from, to) => {
        if (from <= line.to && to >= line.from) isThere = true
    })
    return isThere
}

/** What the server can do at the cursor. A fix for an error in its line counts too, also when the cursor is next to it. */
async function fixesAt(view: EditorView, only?: string[]): Promise<lsp.CodeAction[]> {
    const [plugin, server] = [LSPPlugin.get(view), serverOfView(view)]
    if (!plugin || !server?.isReady() || !plugin.client.serverCapabilities?.codeActionProvider) return []
    plugin.client.sync()
    const { doc, selection } = view.state
    const { from, to, head } = selection.main
    const path = server.pathOf(view)
    const isIn = (error: lsp.Diagnostic, from: number, to: number) => {
        return offsetOf(doc, error.range.start) <= to && offsetOf(doc, error.range.end) >= from
    }
    const errors = (path && server.errors().get(path)) || []
    const here = errors.filter((error) => isIn(error, from, to))
    const line = doc.lineAt(head)
    const diagnostics = here.length > 0 ? here : errors.filter((error) => isIn(error, line.from, line.to)).slice(0, 1)
    const range = here.length > 0 || diagnostics.length === 0 ? undefined : diagnostics[0].range
    const params: lsp.CodeActionParams = {
        textDocument: { uri: plugin.uri },
        range: range ?? { start: plugin.toPosition(from), end: plugin.toPosition(to) },
        context: { diagnostics, only },
    }
    const found = await plugin.client.request<typeof params, (lsp.CodeAction | lsp.Command)[] | null>("textDocument/codeAction", params)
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
    if (!server || view.state.readOnly) return false
    const { doc, selection } = view.state
    const { head } = selection.main
    const refuse = (reason: string, kind?: string) => showNote(view, Math.min(head, view.state.doc.length), reason, kind)
    const run = async (action: lsp.CodeAction) => {
        const resolved = action.edit ? action : await server.client.request<lsp.CodeAction, lsp.CodeAction>("codeAction/resolve", action)
        if (view.state.doc !== doc) return refuse("The text has changed in the meantime")
        if (!resolved?.edit) return refuse("The server has no change for this")
        await applyEdit(resolved.edit, server)
    }
    const show = async () => {
        const fixes = await fixesAt(view)
        if (view.state.doc !== doc || !view.state.selection.eq(selection)) return
        if (fixes.length === 0) return refuse(server.isReady() ? "No fixes here" : `${server.known.name} is not ready yet`)
        const items: Item[] = fixes.slice(0, MAX_FIXES).map((action) => {
            return { name: action.title, run: () => run(action).catch((error) => refuse(error.message, "error")) }
        })
        const at = view.coordsAtPos(head)
        setMenu({ at: { x: at?.left ?? 0, y: at?.bottom ?? 0 }, items })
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
            if (!docChanged && !selectionSet && !transactions.some(({ effects }) => effects.length > 0)) return
            clearTimeout(this.timer)
            this.timer = setTimeout(async () => {
                const { state } = view
                const line = state.doc.lineAt(state.selection.main.head)
                const isThere = !state.readOnly && hasError(state, line) && (await fixesAt(view, ["quickfix"]).catch(() => [])).length > 0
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
