import assert from "node:assert/strict"
import { test } from "node:test"
import { type Diagnostic, setDiagnostics } from "@codemirror/lint"
import { Chunk } from "@codemirror/merge"
import { EditorState, Text } from "@codemirror/state"
import type * as lsp from "vscode-languageserver-protocol"
import "./browser.ts"

const { matchIn, placeNow } = await import("../src/language/symbols.ts")
const { offsetOf, problems, withoutRepeated } = await import("../src/language/errors.ts")
const { comparisonMarks, marked } = await import("../src/editor/scroll-marks.ts")

const range = (line: number, from: number, to: number, end = line): lsp.Range => {
    return { start: { line, character: from }, end: { line: end, character: to } }
}

test("a place in a long line shows what is around it", () => {
    const { before, text, after, column, length } = matchIn(`    ${"x".repeat(80)}name(${"y".repeat(400)})`, range(3, 84, 88))
    assert.deepEqual([before.length, text, after.length, column, length], [61, "name", 200, 85, 4])
    assert.deepEqual(matchIn("    name()", range(3, 4, 8)), { line: 4, column: 5, length: 4, before: "", text: "name", after: "()" })
    // It ends in another line, or the file has changed since.
    assert.equal(matchIn("name {", range(0, 0, 1, 5)).text, "name {")
    assert.equal(matchIn("", range(0, 4, 8)).text, "")
})

test("a place of the list is followed to the line in which it is now", () => {
    const match = matchIn("    print(name, name)", range(1, 16, 20))
    const placeIn = (...lines: string[]) => {
        const { line, column } = placeNow(Text.of(lines), match)
        return [line, column]
    }
    assert.deepEqual(placeIn("def f():", "    print(name, name)"), [2, 17])
    assert.deepEqual(placeIn("import a", "", "def f():", "    if a:", "        print(name, name)"), [5, 21])
    // The nearest of several. When its own line has changed, the old place is the best guess.
    assert.deepEqual(placeIn("print(name, name)", "", "", "", "print(name, name)"), [1, 13])
    assert.deepEqual(placeIn("def f():", "    print(name)"), [2, 17])
    assert.deepEqual(placeNow(Text.of(["a", "b"]), matchIn("", range(1, 4, 8))).line, 2)
})

test("a place that is no longer in the text does not break the editor", () => {
    const text = Text.of(["one", "two"])
    const offsets = [range(0, 1, 1), range(1, 9, 9), range(7, 0, 0)].map(({ start }) => offsetOf(text, start))
    assert.deepEqual(offsets, [1, 7, 7])
})

test("an error that the compiler has found too is shown once", () => {
    const error = (source: string, code: string | undefined, line: number, from: number) => {
        return { source, code, range: range(line, from, from + 1), message: "" }
    }
    // Both find two errors in this line, at other places.
    const own = [error("rust-analyzer", "E0061", 3, 9), error("rust-analyzer", "E0061", 3, 22)]
    const compiled = [error("rustc", "E0061", 3, 4), error("rustc", "E0061", 3, 12)]
    assert.deepEqual(withoutRepeated([...own, ...compiled]), own)
    const others = [error("rustc", "E0061", 3, 30), error("rustc", "E0308", 3, 9), error("rustc", "E0061", 4, 9)]
    assert.deepEqual(withoutRepeated([...own, ...compiled, ...others]), [...own, ...others])
    const unnamed = [error("a", undefined, 1, 4), error("b", undefined, 1, 4)]
    assert.deepEqual(withoutRepeated(unnamed), unnamed)
})

test("the scroll bar marks where errors start, also one inside of another, and the marks move along", () => {
    const error = (severity: Diagnostic["severity"], from: number, to: number) => ({ from, to, severity, message: "" })
    const start = EditorState.create({ doc: "0123456789", extensions: problems })
    const errors = [error("error", 0, 9), error("error", 2, 3), error("info", 4, 5), error("warning", 6, 6), error("error", 7, 8)]
    const { state } = start.update(setDiagnostics(start, errors))
    const placesIn = (state: EditorState) =>
        state.facet(marked).map(({ error, warning }) => [error, warning].map((some) => some?.map(({ from }) => from)))
    assert.deepEqual(placesIn(state), [[[0, 2, 7], [6]]])

    const later = state.update({
        changes: [
            { from: 1, insert: "new" },
            { from: 2, to: 4 },
        ],
    }).state
    assert.deepEqual(placesIn(later), [[[0, 8], [7]]])
    assert.deepEqual(placesIn(later.update(setDiagnostics(later, [])).state), [[undefined, undefined]])
})

test("a diff keeps problems of the new text when lines move and leaves out marks of another comparison", () => {
    const before = Text.of(["old", "one", "two"])
    const initial = EditorState.create({ doc: "one\nnew\ntwo", extensions: [problems, marked.of({ edited: [{ from: 0, to: 3 }] })] })
    const { state } = initial.update(
        setDiagnostics(initial, [
            { from: 4, to: 6, severity: "error", message: "On the added line" },
            { from: 8, to: 9, severity: "warning", message: "On the last line" },
        ]),
    )
    const places = (state: EditorState, side: "old" | "new" | "both") => {
        const marks = comparisonMarks(Chunk.build(before, state.doc), side, state.facet(marked))
        const starts = (kind: keyof (typeof marks)[number]) => marks.flatMap((part) => part[kind]?.map(({ from }) => from) ?? [])
        return [starts("removed"), starts("added"), starts("edited"), starts("error"), starts("warning")]
    }
    assert.deepEqual(places(state, "old"), [[0], [], [], [], []])
    assert.deepEqual(places(state, "new"), [[], [4], [], [4], [8]])
    assert.deepEqual(places(state, "both"), [[0], [4], [], [4], [8]])

    const later = state.update({ changes: { from: 0, insert: "old\n" } }).state
    assert.deepEqual(places(later, "both"), [[], [8], [], [8], [12]])
    assert.deepEqual(places(later.update(setDiagnostics(later, [])).state, "new"), [[], [8], [], [], []])
})
