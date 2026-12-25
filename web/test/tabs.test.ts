import assert from "node:assert/strict"
import { beforeEach, test } from "node:test"
import { oneOf, remembered } from "../src/remembered.ts"
import { closeTab, openTab, restoreTabs, selectedTab, selectTab, type Tab, tabs, target } from "../src/tabs.ts"

const stored = new Map<string, string>()
const file = (path: string): Tab => ({ kind: "file", path })
const paths = () => tabs().map((tab) => tab.path)

beforeEach(() => {
    stored.clear()
    const localStorage = { getItem: (key: string) => stored.get(key), setItem: (key: string, value: string) => stored.set(key, value) }
    Object.assign(globalThis, { localStorage })
    restoreTabs("/work")
})

test("a file is opened next to the selected one and only once", () => {
    for (const path of ["a", "b", "c"]) openTab(file(path))
    selectTab(file("a"))
    openTab(file("d"))
    assert.deepEqual([paths(), selectedTab()?.path], [["a", "d", "b", "c"], "d"])

    openTab(file("c"), 7)
    assert.deepEqual([paths().length, selectedTab()?.path, target()?.line], [4, "c", 7])
})

test("a file and its staged and unstaged changes are different tabs", () => {
    openTab(file("a"))
    openTab({ kind: "diff", path: "a", staged: true })
    openTab({ kind: "diff", path: "a", staged: false })
    closeTab({ kind: "diff", path: "a", staged: true })
    assert.deepEqual(tabs(), [file("a"), { kind: "diff", path: "a", staged: false }])
})

test("closing keeps the selection, or moves it to a neighbor", () => {
    for (const path of ["a", "b", "c"]) openTab(file(path))
    closeTab(file("a"))
    assert.equal(selectedTab()?.path, "c")
    closeTab(file("c"))
    assert.equal(selectedTab()?.path, "b")
    closeTab(file("b"))
    closeTab(file("b"))
    assert.equal(selectedTab(), undefined)
})

test("each project has its own tabs after a reload", () => {
    openTab(file("a"))
    restoreTabs("/other")
    assert.deepEqual(tabs(), [])
    restoreTabs("/work")
    assert.deepEqual([paths(), selectedTab()?.path], [["a"], "a"])
})

test("what another version has stored does not break the page", () => {
    const broken = [
        "null",
        "7",
        "{}",
        "{",
        '{"tabs":[null],"selected":0}',
        '{"tabs":[{"kind":"image","path":"a"}],"selected":0}',
        '{"tabs":[]}',
    ]
    for (const text of broken) {
        stored.set("tabs /old", text)
        restoreTabs("/old")
        assert.deepEqual([tabs(), selectedTab()], [[], undefined], text)
    }
    stored.set("view", '"gone"')
    assert.equal(remembered("view", "files", oneOf("files", "search"))[0](), "files")
})
