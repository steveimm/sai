import "./browser.ts"
import assert from "node:assert/strict"
import { test } from "node:test"
import { Text } from "@codemirror/state"

const { ageOf, blameIn } = await import("../src/editor/blame.ts")

test("each line has its commit, wherever it is now", () => {
    const now = Date.now() / 1000
    const commits = ["First", "Second"].map((subject) => ({ subject, author: "Ann", time: now }))
    const textOf = (text: string) => Text.of(text.split("\n"))
    const before = "one\ntwo\n\nfour\n"
    const blame = blameIn({ text: before, commits, lines: [0, 1, 0, 1] }, textOf(before))
    const shown = (text: string) => {
        const doc = textOf(text)
        blame.compare(doc)
        return Array.from({ length: doc.lines }, (_, index) => blame.of(doc.line(index + 1).from)?.split(/[, ]/)[0])
    }
    assert.deepEqual(shown(before), ["First", "Second", "First", "Second", undefined])
    assert.deepEqual(shown("one\ntwo\n\nfour"), ["First", "Second", "First", "Second"])
    assert.deepEqual(shown("new\none\n2\n\nfour\nlast"), ["Not", "First", "Not", "First", "Second", "Not"])
    assert.deepEqual(shown("two\n\nfour\n\n"), ["Second", "First", "Second", "Not", undefined])
    assert.deepEqual(shown(""), [undefined])
})

test("an age is told in its largest unit", () => {
    const [hour, day] = [3600, 24 * 3600]
    const ages = [-5, 59, 60, 2 * hour - 1, 23 * hour, day, 7 * day, 22 * day, 31 * day, 364 * day, 800 * day].map((age) =>
        ageOf(1e9 - age, 1e9),
    )
    assert.deepEqual(ages.slice(0, 6), ["now", "now", "1 minute ago", "1 hour ago", "23 hours ago", "1 day ago"])
    assert.deepEqual(ages.slice(6), ["1 week ago", "3 weeks ago", "1 month ago", "12 months ago", "2 years ago"])
})
