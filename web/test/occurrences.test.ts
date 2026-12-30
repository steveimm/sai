import assert from "node:assert/strict"
import { test } from "node:test"
import { SearchQuery } from "@codemirror/search"
import { EditorSelection, EditorState } from "@codemirror/state"
import { occurrences, selectOccurrence, setOccurrences } from "../src/editor/occurrences.ts"
import { findIn, matchAt, type Range } from "../src/editor/scroll-marks.ts"

function editor(doc: string, from: number, to = from) {
    return EditorState.create({
        doc,
        selection: EditorSelection.single(from, to),
        extensions: [EditorState.allowMultipleSelections.of(true), occurrences],
    })
}

function press(state: EditorState) {
    const change = selectOccurrence(state)
    return change ? state.update(change).state : state
}

function change(state: EditorState, options: Partial<Pick<SearchQuery, "caseSensitive" | "wholeWord" | "regexp">>) {
    const query = state.field(occurrences)
    assert.ok(query)
    return state.update({ effects: setOccurrences.of(new SearchQuery({ ...query, ...options })) }).state
}

const selected = (state: EditorState) => state.selection.ranges.map(({ from, to }) => state.sliceDoc(from, to))

test("ctrl+d keeps earlier selections as the switches change, wraps and skips places already selected", () => {
    const word = press(editor("food foo FOO food foo", 6))
    assert.deepEqual(selected(word), ["foo"])
    const last = press(word)
    assert.equal(last.selection.main.from, 18)
    const inside = press(change(last, { wholeWord: false }))
    assert.equal(inside.selection.main.from, 0)
    const mixed = press(change(inside, { caseSensitive: false }))
    assert.equal(mixed.selection.main.from, 9)
    assert.deepEqual(selected(mixed), ["foo", "foo", "FOO", "foo"])
    const all = press(mixed)
    assert.equal(all.selection.main.from, 13)
    assert.ok(press(all).selection.eq(all.selection))
})

test("a pattern survives different matches, but a normal selection or edit ends the search", () => {
    const pattern = change(press(editor("a.b a+b acb", 0, 3)), { regexp: true })
    const all = press(press(pattern))
    assert.deepEqual(selected(all), ["a.b", "a+b", "acb"])
    assert.equal(all.update({ selection: { anchor: 2 } }).state.field(occurrences), null)
    assert.equal(all.update(all.replaceSelection("x")).state.field(occurrences), null)
})

test("invalid and empty matches add no cursor", () => {
    for (const search of ["[", "(?=x)"]) {
        const pattern = change(press(editor(`${search} x`, 0, search.length)), { regexp: true })
        assert.ok(press(pattern).selection.eq(pattern.selection))
    }
})

test("the search count follows adjacent matches, wraps and reflects edits", () => {
    const state = editor("xyxy xy", 0)
    const query = new SearchQuery({ search: "xy" })
    const matches: Range[] = []
    Array.from(findIn(state, query, matches))
    assert.equal(matches.length, 3)
    const current = (from: number) => matchAt(matches, { from, to: from })
    assert.deepEqual([0, 2, 4, 5, 7].map(current), [0, 1, 2, 2, 0])
    const changed = state.update({ changes: { from: 0, to: 4 } }).state
    matches.length = 0
    Array.from(findIn(changed, query, matches))
    assert.equal(matches.length, 1)
    assert.equal(current(1), 0)
})

test("different words at several cursors expand but have no shared query", () => {
    const selection = EditorSelection.create([EditorSelection.cursor(1), EditorSelection.cursor(5)])
    const state = editor("cat dog cat dog", 0).update({ selection }).state
    const words = press(state)
    assert.deepEqual(selected(words), ["cat", "dog"])
    assert.equal(words.field(occurrences), null)
    assert.ok(press(words).selection.eq(words.selection))
})
