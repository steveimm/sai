import assert from "node:assert/strict"
import { test } from "node:test"
import "./browser.ts"
import { wordsIn } from "../src/terminal/links.ts"

const WIDTH = 24

/** The words of a row, with the columns of their first and last character. A Korean character takes two. */
function wordsOf(rows: string[], y = 1) {
    const rowAt = (y: number) => {
        const text = rows[y - 1]
        if (text === undefined) return undefined
        let next = 1
        const columns = [...text].map((character) => {
            const column = next
            next += /[가-힣]/.test(character) ? 2 : 1
            return column
        })
        return { text, columns }
    }
    return wordsIn(rowAt, y, WIDTH).map(({ path, place, start, end }) => {
        const places = [start, end].map(({ x, y }) => `${y}:${x}`).join("-")
        return [path, place?.line, place?.column, places].filter((part) => part !== undefined).join(" ")
    })
}

test("a path is found with its line and without what is around it", () => {
    assert.deepEqual(wordsOf(["(a.rs:12:5), b.rs."]), ["a.rs 12 5 1:2-1:10", "b.rs 1:14-1:17"])
    assert.deepEqual(wordsOf(["│ a.rs:7:let x"]), ["a.rs 7 1 1:3-1:8", "x 1:14-1:14"])
    assert.deepEqual(wordsOf(["한국어 'a.rs'"]), ["한국어 1:1-1:5", "a.rs 1:9-1:12"])
    assert.deepEqual(wordsOf(["... : -> :3"]), ["- 1:7-1:7"])
})

test("a path can go on in the next row", () => {
    const rows = [" see /home/ann/project/", "   src/main.rs:12 and", " more"]
    const whole = "/home/ann/project/src/main.rs 12 1 1:6-2:17"
    assert.deepEqual(wordsOf(rows), [whole, "see 1:2-1:4", "/home/ann/project/ 1:6-1:23"])
    assert.deepEqual(wordsOf(rows, 2), [whole, "src/main.rs 12 1 2:4-2:17", "and 2:19-2:21"])
    assert.deepEqual(wordsOf([" a.rs", " b.rs"]), ["a.rs 1:2-1:5"])
})
