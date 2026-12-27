import assert from "node:assert/strict"
import { test } from "node:test"

const storage = { getItem: () => null, setItem: () => {} }
Object.assign(globalThis, {
    document: { querySelectorAll: () => [], documentElement: { style: {} } },
    localStorage: storage,
    sessionStorage: storage,
})
const { go } = await import("../src/page/jumps.ts")
const { closeTab, focusTab, goTo, isPreview, openTab, previewTab, selectedTab } = await import("../src/page/tabs.ts")

const file = (path: string) => ({ kind: "file" as const, path })
const selected = () => selectedTab()?.path

test("the user goes back through all jumps and forward again", () => {
    openTab(file("a"))
    goTo(file("b"), { line: 7 })
    goTo(file("c"))
    for (const [by, path] of [
        [-1, "b"],
        [-1, "a"],
        [-1, "a"],
        [1, "b"],
        [1, "c"],
        [1, "c"],
    ] as const) {
        go(by)
        assert.equal(selected(), path)
    }

    // A new jump forgets the way forward.
    go(-1)
    goTo(file("d"))
    go(1)
    assert.equal(selected(), "d")
    go(-1)
    assert.equal(selected(), "b")

    // A click on a tab is no jump, but its place counts for the next one.
    focusTab(file("a"))
    goTo(file("d"))
    go(-1)
    assert.equal(selected(), "a")
})

test("a file comes back in the tab of the preview when another one has taken it", () => {
    previewTab(file("e"))
    goTo(file("f"), undefined, previewTab)
    go(-1)
    assert.equal(selected(), "e")
    assert.ok(isPreview(file("e")))
    closeTab(file("e"))
    go(1)
    assert.equal(selected(), "f")
})
