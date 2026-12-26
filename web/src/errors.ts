import { type Diagnostic, diagnosticCount, forEachDiagnostic, setDiagnostics } from "@codemirror/lint"
import { LSPPlugin } from "@codemirror/lsp-client"
import type { Text } from "@codemirror/state"
import { type Command, EditorView } from "@codemirror/view"
import type * as lsp from "vscode-languageserver-protocol"
import type { OpenFile } from "./language.ts"
import { showNote } from "./note.ts"

const SEVERITIES = ["error", "warning", "info"] as const

export const messageOf = ({ message }: Pick<lsp.Diagnostic, "message">) => (typeof message === "string" ? message : message.value)

/** The place in a text. The server can be behind, so it can also be outside of the text. */
export function offsetOf(text: Text, { line, character }: lsp.Position): number {
    if (line >= text.lines) return text.length
    const { from, to } = text.line(line + 1)
    return Math.min(from + character, to)
}

const isBefore = (one: lsp.Position, other: lsp.Position) =>
    one.line < other.line || (one.line === other.line && one.character <= other.character)

/** Leaves out what another source has found at the same place, such as rust-analyzer and the compiler that it runs. The first one stays. */
export function withoutRepeated(errors: lsp.Diagnostic[]): lsp.Diagnostic[] {
    const kept: lsp.Diagnostic[] = []
    for (const error of errors) {
        const { code, source, range } = error
        const isRepeated = kept.some(
            (other) =>
                other.code === code &&
                other.source !== source &&
                isBefore(other.range.start, range.end) &&
                isBefore(range.start, other.range.end),
        )
        if (code == null || !isRepeated) kept.push(error)
    }
    return kept
}

/** Marks the errors of a file in one of its views. One that has another text gets them when the server has the same. */
export function showErrors(view: EditorView, file: OpenFile, errors: lsp.Diagnostic[] = []) {
    const plugin = LSPPlugin.get(view)
    if (plugin?.uri !== file.uri) return
    file.behind.delete(view)
    if (plugin.syncedDoc !== file.doc) return file.behind.add(view)
    // The user can have typed since the server got the text.
    const place = (position: lsp.Position) => plugin.unsyncedChanges.mapPos(offsetOf(file.doc, position))
    const found = errors.flatMap(({ range, severity = 1, source, code, ...error }): Diagnostic[] => {
        // Hints are about code that is only not needed.
        const kind = SEVERITIES[severity - 1]
        if (!kind) return []
        const from = place(range.start)
        return [
            {
                from,
                to: Math.max(from, place(range.end)),
                severity: kind,
                message: messageOf(error),
                source: [source, code].filter(Boolean).join(" "),
            },
        ]
    })
    if (found.length > 0 || diagnosticCount(view.state) > 0) view.dispatch(setDiagnostics(view.state, found))
}

/** Goes to the next or the previous error in the file and shows it. */
const goToError =
    (by: 1 | -1): Command =>
    (view) => {
        const found: { from: number; message: string; severity: string }[] = []
        forEachDiagnostic(view.state, ({ message, severity }, from) => {
            if (severity !== "info") found.push({ from, message, severity })
        })
        if (found.length === 0) return false
        found.sort((one, other) => one.from - other.from)
        const { head } = view.state.selection.main
        const next = by > 0 ? found.find(({ from }) => from > head) : found.findLast(({ from }) => from < head)
        const { from, message, severity } = next ?? (by > 0 ? found[0] : found[found.length - 1])
        view.dispatch({ selection: { anchor: from }, effects: EditorView.scrollIntoView(from, { y: "center" }) })
        showNote(view, from, message, severity)
        return true
    }

export const errorKeys = [{ key: "F8", run: goToError(1), shift: goToError(-1) }]
