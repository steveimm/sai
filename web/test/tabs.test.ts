import assert from "node:assert/strict"
import { beforeEach, test } from "node:test"
import "./browser.ts"
import { dropTab } from "../src/page/drop.ts"
import {
    closeTab,
    closeTabs,
    focusedGroup,
    focusGroup,
    focusTab,
    goToChange,
    groups,
    isPreview,
    keepTab,
    openTab,
    previewTab,
    renameTab,
    restoreTabs,
    selectedTab,
    selectTab,
    setShare,
    step,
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

/** Opens `a` and `b` in one group and `c` in another one, which has the focus. Returns both numbers. */
function split(): [number, number] {
    for (const path of ["a", "b"]) openTab(file(path))
    const first = focusedGroup()
    dropTab({ tab: file("c") }, { group: first, side: "right" })
    return [first, focusedGroup()]
}
const state = () => groups().map((group) => group.tabs.map((tab) => tab.path + (isPreview(tab, group.id) ? " preview" : "")))

test("files and keys go to the focused group, and each group has its own preview", () => {
    const [first, second] = split()
    assert.notEqual(first, second)
    assert.deepEqual([state(), selectedTab()?.path], [[["a", "b"], ["c"]], "c"])
    assert.deepEqual([target()?.group, target()?.takesFocus], [second, true])

    previewTab(file("d"), { line: 3 })
    assert.equal(target()?.group, second)
    focusGroup(first)
    assert.equal(selectedTab()?.path, "b")
    previewTab(file("e"))
    goToChange(1)
    assert.deepEqual(
        [state(), step()?.group],
        [
            [
                ["a", "b", "e preview"],
                ["c", "d preview"],
            ],
            first,
        ],
    )
    focusGroup(second)
    previewTab(file("a"))
    assert.deepEqual(state(), [
        ["a", "b", "e preview"],
        ["c", "a preview"],
    ])
    // A file of another group is opened here too, and its tab there stays as it is.
    openTab(file("b"))
    assert.deepEqual([state()[1], selectedTab()?.path], [["c", "a preview", "b"], "b"])
    closeTab(file("a"), first)
    assert.deepEqual(
        [state(), focusedGroup()],
        [
            [
                ["b", "e preview"],
                ["c", "a preview", "b"],
            ],
            second,
        ],
    )
})

test("the same file is another object in each group, and a rename or a deletion reaches all", () => {
    const [first] = split()
    const shared = file("a")
    openTab(shared)
    const [one, two] = tabs().filter((tab) => tab.path === "a")
    assert(one !== two && two !== shared)
    for (const tab of [one, two]) renameTab(tab, "z")
    assert.deepEqual(state(), [
        ["z", "b"],
        ["c", "z"],
    ])
    closeTabs((tab) => tab.path !== "b")
    assert.deepEqual([state(), focusedGroup(), selectedTab()?.path], [[["b"]], first, "b"])
})

test("the groups, their sizes and the focus are there after a reload, and old numbers are not used again", () => {
    const [first, second] = split()
    setShare(30)
    focusGroup(first)
    const before = state()
    restoreTabs("/work")
    assert.deepEqual([state(), focusedGroup()], [before, first])
    assert.match(stored.get("tabs /work") ?? "", /"share":30/)
    closeTab(file("c"), second)
    dropTab({ tab: file("a"), from: first }, { group: first, side: "top" })
    assert.deepEqual(state(), [["a"], ["b"]])
    // What was still meant for the closed group must not reach the new one.
    assert(focusedGroup() > second)
})

test("moving a border is no news for those who follow the selected tab", () => {
    split()
    const [before, all] = [selectedTab(), tabs()]
    setShare(20)
    assert(selectedTab() === before && tabs() === all)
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
        '{"isSideBySide":true,"parts":[{"groups":[null],"share":50}],"share":50,"focused":1}',
    ]
    for (const text of broken) {
        stored.set("tabs /old", text)
        restoreTabs("/old")
        assert.deepEqual([tabs(), selectedTab()], [[], undefined], text)
    }
    stored.set("view", '"gone"')
    assert.equal(remembered("view", "files", oneOf("files", "search"))[0](), "files")
})
