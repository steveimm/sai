import assert from "node:assert/strict"
import { test } from "node:test"
import { Chunk } from "@codemirror/merge"
import { Text } from "@codemirror/state"
import { changesTo, compare, diffConfig, takeBack } from "../src/editor/compare.ts"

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

test("thousands of changes are all found, also on a slow computer", () => {
    const text = (changed: string) => Text.of([...Array(20_000).keys()].map((index) => `${index % 4 === 2 ? changed : "value"}(${index})`))
    assert.equal(Chunk.build(text("value"), text("call"), diffConfig).length, 5000)
})

test("a very long text follows another one without looking for each changed line", () => {
    const text = (first: string, last: string) => Text.of([first, ...Array(30_000).fill("0,".repeat(50)), last, "end"])
    const [before, after] = [text("a", "b"), text("c", "d")]
    const changes = changesTo(before, after)
    const replaced: [number, number][] = []
    changes.iterChanges((from, to) => replaced.push([from, to]))
    assert.deepEqual(replaced, [[0, before.length - "end".length]])
    assert.ok(changes.apply(before).eq(after))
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

/** Pairs of texts with many empty lines, with and without a line break at the end. They are always the same, so a failure can be repeated. */
function* randomTexts(count: number): Generator<[string, string]> {
    let seed = 1
    const random = (count: number) => {
        seed = (seed * 48271) % 0x7fffffff
        return seed % count
    }
    const parts = ["a", "b", "\n", "\n", "a\n", "}\n", "a\r\n", "word"]
    const text = () => Array.from({ length: random(25) }, () => parts[random(parts.length)])
    for (let index = 0; index < count; index++) {
        const before = text()
        const after = random(2) ? text() : before.flatMap((part) => (random(4) ? [part] : text().slice(0, 3)))
        yield [before.join(""), after.join("")]
    }
}

test("the changes always lead from one text to the other", () => {
    assert.deepEqual(changed("\na\n", "b\n\na\n"), [["", "b\n"]])
    for (const [before, after] of randomTexts(5000)) changed(before, after)
})

/** What is left of the second text when all of its changes are taken back, as the lines that the user sees. */
function takenBack(before: string, after: string) {
    const [original, now] = [before, after].map((text) => Text.of(text.split("\n")))
    const chunks = Chunk.build(original, now, { override: compare })
    let text = now
    for (const chunk of chunks.toReversed()) {
        const { from, to, insert } = takeBack(chunk, original, text) as { from: number; to: number; insert: Text }
        text = text.replace(from, to, insert)
    }
    return {
        text: text.toString(),
        chunks: chunks.map(({ fromA, endA, fromB, endB }) => [original.sliceString(fromA, endA), now.sliceString(fromB, endB)]),
    }
}

test("all changes taken back give the text before", () => {
    // The new empty line is a part of the change, or it would stay without any mark.
    const [before, after] = ["fn a() {}\n\nfn c() {}\n", "fn a() {}\n\nfn new() {}\n\nfn c() {}\n"]
    assert.deepEqual(takenBack(before, after), { text: before, chunks: [["", "fn new() {}\n"]] })
    assert.equal(takenBack(after, before).text, after)
    // Two new parts become one when the first one is moved behind the empty line between them.
    assert.equal(takenBack("x\n\n\n", "y\n\n\n\nnew\n\n").text, "x\n\n\n")
    for (const [before, after] of randomTexts(20_000)) assert.equal(takenBack(before, after).text, before, JSON.stringify([before, after]))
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
