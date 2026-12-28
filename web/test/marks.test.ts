import assert from "node:assert/strict"
import { test } from "node:test"
import type { TreeItem } from "../src/files/tree.ts"
import { markOf, marksOf } from "../src/git/marks.ts"

const list = (text: string) =>
    text
        .split(", ")
        .filter(Boolean)
        .map((change) => ({ letter: change[0], path: change.slice(2), oldPath: null, id: change }))
const marks = (staged: string, changed: string) => marksOf({ staged: list(staged), changed: list(changed) })
const row = (path: string, isFolder: boolean, folder = ""): TreeItem => ({ folder, path, name: path, depth: 0, isFolder, isOpen: false })

test("a folder has the color that counts most in it, and none for a deleted file", () => {
    const { folders } = marks("A src/new/a, D gone/a", "M src/b, U other/deep/c, ! merge/a, M merge/b")
    assert.deepEqual(Object.fromEntries(folders), {
        src: "yellow",
        "src/new": "green",
        other: "green",
        "other/deep": "green",
        merge: "red",
    })
})

test("a later change counts more than a staged one", () => {
    const found = marks("A a, D b, D c", "M a, U b")
    const letters = ["a", "b", "c"].map((path) => markOf(row(path, false), found).letter)
    assert.deepEqual(letters, ["M", "U", "D"])
})

test("a repository in the project has a letter, also in a shared row, and a folder in place of a deleted file has none", () => {
    const found = marks("", "U libs/nested, D x, U x/one")
    assert.deepEqual(markOf(row("libs/nested/src", true), found), { letter: "U", color: "green" })
    assert.deepEqual(markOf(row("x", true), found), { letter: undefined, color: "green" })
    assert.deepEqual(markOf(row("y", true), found), { letter: undefined, color: undefined })
})
