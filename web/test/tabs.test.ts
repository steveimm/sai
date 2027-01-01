import assert from "node:assert/strict"
import { beforeEach, test } from "node:test"
import {
    closeTab,
    focusTab,
    isPreview,
    keepTab,
    openTab,
    previewTab,
    renameTab,
    restoreTabs,
    selectedTab,
    selectTab,
    type Tab,
    tabs,
    target,
} from "../src/page/tabs.ts"
import { oneOf, remembered } from "../src/remembered.ts"

const stored = new Map<string, string>()
/** That of all tabs of the browser. */
const shared = new Map<string, string>()
const storageOf = (items: Map<string, string>) => ({
    getItem: (key: string) => items.get(key),
    setItem: (key: string, value: string) => items.set(key, value),
})
const file = (path: string): Tab => ({ kind: "file", path })
const paths = () => tabs().map((tab) => tab.path)

beforeEach(() => {
    stored.clear()
    shared.clear()
    Object.assign(globalThis, { sessionStorage: storageOf(stored), localStorage: storageOf(shared) })
    restoreTabs("/work")
})

test("a file is opened next to the selected one and only once", () => {
    for (const path of ["a", "b", "c"]) openTab(file(path))
    selectTab(file("a"))
    openTab(file("d"))
    assert.deepEqual([paths(), selectedTab()?.path], [["a", "d", "b", "c"], "d"])

    focusTab(file("c"), { line: 7 })
    assert.deepEqual([paths().length, selectedTab()?.path, target()?.place?.line], [4, "c", 7])
})

test("a file and its staged and unstaged changes are different tabs", () => {
    openTab(file("a"))
    openTab({ kind: "diff", path: "a", staged: true })
    openTab({ kind: "diff", path: "a", staged: false })
    closeTab({ kind: "diff", path: "a", staged: true })
    assert.deepEqual(tabs(), [file("a"), { kind: "diff", path: "a", staged: false }])
    // Each commit has a version of its own.
    for (const id of ["1", "2", "1"]) openTab({ kind: "commit", path: "a", id })
    assert.equal(tabs().filter((tab) => tab.kind === "commit").length, 2)
    restoreTabs("/work")
    assert.deepEqual(selectedTab(), { kind: "commit", path: "a", id: "1" })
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

test("clicks on files share one tab until it is kept", () => {
    const state = () => tabs().map((tab) => tab.path + (isPreview(tab) ? " preview" : ""))
    openTab(file("a"))
    previewTab(file("b"))
    openTab(file("c"))
    previewTab({ kind: "diff", path: "d", staged: true })
    assert.deepEqual([state(), selectedTab()?.path], [["a", "d preview", "c"], "d"])
    // One that is open already takes nothing away.
    previewTab(file("a"))
    assert.deepEqual([state(), selectedTab()?.path], [["a", "d preview", "c"], "a"])

    previewTab(file("e"))
    renameTab(tabs()[1], "f")
    assert.deepEqual(state(), ["a", "f preview", "c"])
    restoreTabs("/work")
    keepTab(file("f"))
    previewTab(file("g"))
    openTab(file("g"))
    assert.deepEqual(state(), ["a", "f", "g", "c"])

    previewTab(file("h"))
    closeTab(file("h"))
    openTab(file("h"))
    assert.deepEqual(state(), ["a", "f", "g", "c", "h"])
})

test("each project has its own tabs after a reload", () => {
    openTab(file("a"))
    restoreTabs("/other")
    assert.deepEqual(tabs(), [])
    restoreTabs("/work")
    assert.deepEqual([paths(), selectedTab()?.path], [["a"], "a"])
})

test("each tab of the browser keeps its own files, and a new one starts with the last ones", () => {
    openTab(file("a"))
    const first = new Map(stored)
    stored.clear()
    restoreTabs("/work")
    openTab(file("b"))
    assert.deepEqual(paths(), ["a", "b"])

    stored.clear()
    for (const [key, value] of first) stored.set(key, value)
    restoreTabs("/work")
    assert.deepEqual(paths(), ["a"])
})

test("a browser without room does not stop the page", () => {
    const setItem = () => {
        throw new Error("There is no room.")
    }
    Object.assign(globalThis, { sessionStorage: { ...sessionStorage, setItem }, localStorage: { ...localStorage, setItem } })
    previewTab(file("a"))
    assert.deepEqual([paths(), isPreview(file("a"))], [["a"], true])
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
        '{"tabs":[],"selected":0,"preview":7}',
    ]
    for (const text of broken) {
        stored.set("tabs /old", text)
        restoreTabs("/old")
        assert.deepEqual([tabs(), selectedTab()], [[], undefined], text)
    }
    stored.set("view", '"gone"')
    assert.equal(remembered("view", "files", oneOf("files", "search"))[0](), "files")
})
