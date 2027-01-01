import { type Diagnostic, diagnosticCount, forEachDiagnostic, setDiagnostics, setDiagnosticsEffect } from "@codemirror/lint"
import { LSPPlugin } from "@codemirror/lsp-client"
import { type EditorState, StateField, type Text } from "@codemirror/state"
import { type Command, EditorView } from "@codemirror/view"
import type * as lsp from "vscode-languageserver-protocol"
import { marked, type Range } from "../editor/scroll-marks.ts"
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

/**
 * Leaves out what another source has reported too, such as rust-analyzer and the compiler that it runs. The first one stays.
 * Both name the same code and line, but not always the same place. Each error stands for only one other, so two in a line stay two.
 */
export function withoutRepeated(errors: lsp.Diagnostic[]): lsp.Diagnostic[] {
    const kept: lsp.Diagnostic[] = []
    const matched = new Set<lsp.Diagnostic>()
    for (const error of errors) {
        const { code, source, range } = error
        const same = kept.find((other) => {
            const isSame = other.code === code && other.range.start.line === range.start.line
            return code != null && isSame && other.source !== source && !matched.has(other)
        })
        if (same) matched.add(same)
        else kept.push(error)
    }
    return kept
}

/** Whether two reports name the same errors, also when the server has built them again. */
export function sameDiagnostics(one: lsp.Diagnostic[], other: lsp.Diagnostic[]): boolean {
    return one.length === other.length && one.every((diagnostic, index) => JSON.stringify(diagnostic) === JSON.stringify(other[index]))
}

/** Marks the errors of a file in one of its views. One that has another text gets them when the server has the same. */
export function showErrors(view: EditorView, file: OpenFile, errors: lsp.Diagnostic[] = []) {
    const plugin = LSPPlugin.get(view)
    if (plugin?.uri !== file.uri) return
    file.behind.delete(view)
    if (!plugin.syncedDoc.eq(file.doc)) return file.behind.add(view)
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

interface Problem extends Range {
    message: string
    severity: "error" | "warning"
}

/** Where the errors and the warnings start, in the order of the text. */
function problemsIn(state: EditorState): Problem[] {
    const found: Problem[] = []
    forEachDiagnostic(state, ({ message, severity }, from) => {
        if (severity === "error" || severity === "warning") found.push({ from, to: from, message, severity })
    })
    return found.sort((one, other) => one.from - other.from)
}

/** They are on the scroll bar too. */
export const problems = StateField.define<Problem[]>({
    create: problemsIn,
    update: (found, { state, docChanged, effects }) =>
        docChanged || effects.some((effect) => effect.is(setDiagnosticsEffect)) ? problemsIn(state) : found,
    provide: (field) => marked.from(field, (found) => Object.groupBy(found, ({ severity }) => severity)),
})

/** Goes to the next or the previous error in the file and shows it. */
const goToError =
    (by: 1 | -1): Command =>
    (view) => {
        const found = view.state.field(problems)
        if (found.length === 0) return false
        const { head } = view.state.selection.main
        const next = by > 0 ? found.find(({ from }) => from > head) : found.findLast(({ from }) => from < head)
        const { from, message, severity } = next ?? (by > 0 ? found[0] : found[found.length - 1])
        view.dispatch({ selection: { anchor: from }, effects: EditorView.scrollIntoView(from, { y: "center" }) })
        showNote(view, from, message, severity)
        return true
    }

export const errorKeys = [{ key: "F8", run: goToError(1), shift: goToError(-1) }]
