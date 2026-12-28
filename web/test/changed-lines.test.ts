import "./browser.ts"
import assert from "node:assert/strict"
import { test } from "node:test"
import { EditorState, Text } from "@codemirror/state"

const { committedAs } = await import("../src/editor/committed.ts")
const { changedLines, marks } = await import("../src/editor/changed-lines.ts")
const { marked: onScrollBar } = await import("../src/editor/scroll-marks.ts")

test("a changed line has a mark, also the first and the last one, and it moves along", () => {
    const start = (before: string, now: string) =>
        EditorState.create({
            doc: now,
            extensions: [committedAs({ text: "", commits: [], lines: [] }, Text.of(before.split("\n"))), marks],
        })
    const marked = (state: EditorState) => {
        const found: string[] = []
        state.field(marks).between(0, state.doc.length, (from, _, { elementClass }) => {
            found.push(`${state.doc.lineAt(from).number} ${elementClass.replaceAll("cm-", "")}`)
        })
        return found
    }
    const after = (before: string, now: string) => marked(start(before, now))

    assert.deepEqual(after("one\ntwo\nthree\n", "one\ntwo\nthree\n"), [])
    assert.deepEqual(after("one\ntwo\nthree\n", "one\ntwo\nthree"), [])
    assert.deepEqual(after("one\ntwo\nthree\n", "zero\none\nTWO\nthree\nfive\nsix"), ["1 added", "3 edited", "5 added", "6 added"])
    assert.deepEqual(after("one\ntwo\nthree\nfour\n", "two\nfour\n"), ["1 removed", "2 removed"])
    assert.deepEqual(after("one\ntwo\n", "one\n"), ["2 removed"])
    assert.deepEqual(after("one\ntwo\n", "one"), ["1 removed below"])
    assert.deepEqual(after("one\ntwo\n", ""), ["1 removed"])
    assert.deepEqual(after("", "one\ntwo"), ["1 added", "2 added"])
    assert.deepEqual(after("", ""), [])

    const state = start("one\ntwo\n", "one\nTWO\n").update({ changes: { from: 0, insert: "new\n" } }).state
    assert.deepEqual(marked(state), ["3 edited"])
})

test("the scroll bar marks each change as a whole, also removed lines at the end", () => {
    const blame = committedAs({ text: "", commits: [], lines: [] }, Text.of(["one", "two", "three", "four", ""]))
    const state = EditorState.create({ doc: "zero\nnew\none\nTWO\n2\nthree", extensions: [blame, changedLines] })
    assert.deepEqual(state.facet(onScrollBar), [
        { added: [{ from: 0, to: 8 }], edited: [{ from: 13, to: 18 }], removed: [{ from: 25, to: 25 }] },
    ])
})
