import assert from "node:assert/strict"
import { test } from "node:test"
import { Text } from "@codemirror/state"
import type * as lsp from "vscode-languageserver-protocol"

const storage = { getItem: () => null, setItem: () => {}, removeItem: () => {} }
Object.assign(globalThis, {
    addEventListener: () => {},
    document: { visibilityState: "visible", documentElement: { style: {} } },
    localStorage: storage,
    sessionStorage: storage,
})
const { matchIn } = await import("../src/symbols.ts")
const { offsetOf, withoutRepeated } = await import("../src/errors.ts")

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
