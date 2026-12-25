import assert from "node:assert/strict"
import { test } from "node:test"
import { compare } from "../src/compare.ts"

const lines = (count: number, line: (index: number) => string) => Array.from({ length: count }, (_, index) => `${line(index)}\n`).join("")

/** Checks that the changes lead from one text to the other, and returns what they replace. */
function changed(before: string, after: string): [string, string][] {
    let result = ""
    let end = 0
    const changes = compare(before, after)
    for (const { fromA, toA, fromB, toB } of changes) {
        result += before.slice(end, fromA) + after.slice(fromB, toB)
        end = toA
    }
    assert.equal(result + before.slice(end), after)
    return changes.map(({ fromA, toA, fromB, toB }) => [before.slice(fromA, toA), after.slice(fromB, toB)])
}

test("each changed line of a long text is a change of its own", () => {
    const before = lines(3000, (index) => `const value_${index} = compute(${index}, "text")`)
    const after = lines(3000, (index) => (index % 100 === 50 ? `call(${index})` : `const value_${index} = compute(${index}, "text")`))
    const changes = compare(before, after)
    const lineOf = (position: number) => before.slice(0, position).split("\n").length - 1
    assert.deepEqual(
        [...new Set(changes.map((change) => lineOf(change.fromA)))],
        [...Array(30).keys()].map((index) => index * 100 + 50),
    )
    assert.ok(changes.every((change) => lineOf(change.fromA) === lineOf(change.toA)))
})

test("a change is as small as possible", () => {
    assert.deepEqual(changed("a\nlet x = 1\nb\n", "a\nlet x = 2\nb\n"), [["1", "2"]])
    assert.deepEqual(changed("a\nb\n", "a\nnew\nb\n"), [["", "new\n"]])
    assert.deepEqual(changed("a\nb", "a\nb\n"), [["", "\n"]])
    assert.deepEqual(changed("", "a\n"), [["", "a\n"]])
    assert.deepEqual(changed("a\n", ""), [["a\n", ""]])
    assert.deepEqual(changed("a\n", "a\n"), [])
    // A changed line stays at its place between lines that are all the same.
    assert.deepEqual(changed("}\n}\n}\n}\n", "}\nx = 1\n}\n}\n"), [["}", "x = 1"]])
    assert.deepEqual(changed("a\n\nb\n\nc\n\nd\n", "a\n\nx\n\ny\n\nd\n"), [
        ["b", "x"],
        ["c", "y"],
    ])
})

test("the changes always lead from one text to the other", () => {
    assert.deepEqual(changed("\na\n", "b\n\na\n"), [["", "b\n"]])
    // Always the same numbers, so a failure can be repeated.
    let seed = 1
    const random = (count: number) => {
        seed = (seed * 48271) % 0x7fffffff
        return seed % count
    }
    const text = () => Array.from({ length: random(12) }, () => ["a", "b", "\n", "\n", "a\n", "word"][random(6)]).join("")
    for (let index = 0; index < 2000; index++) changed(text(), text())
})

test("more lines than there are characters", () => {
    const before = lines(150_000, (index) => `${index}`)
    // The new line has the same character as the old one in its place.
    const swapped = 0x10000 - 0x800 - 2 + 7
    const after = before.replace("\n7\n", `\n${swapped}\n`).replace("\n100000\n", "\nnew\n100000\n")
    assert.deepEqual(changed(before, after).at(-1), ["", "new\n"])
    changed(
        lines(20_000, (index) => `${index}`),
        lines(20_000, (index) => `${index * 3}😀`),
    )
})
