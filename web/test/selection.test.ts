import assert from "node:assert/strict"
import { test } from "node:test"
import "./browser.ts"
import { createRoot, createSignal } from "solid-js"
import type { Row } from "../src/files/tree.ts"

const { createSelection, movedInto, outermost } = await import("../src/files/selection.ts")
const { isMac } = await import("../src/page/keys.ts")

const rowsOf = (paths: string[]) => paths.map((path) => ({ path, isNamed: false }) as Row)

/** A tree that a test clicks as a browser does: the press, the focus and then the click. */
function treeOf(paths: string[]) {
    const [rows, setRows] = createSignal(rowsOf(paths))
    const [current, setCurrent] = createSignal<string>()
    const rowAt = (path: string | undefined) => rows().find((row) => row.path === path)
    const selection = createRoot(() => createSelection(rows, () => rowAt(current())))
    const click = (path: string, held: { ctrlKey?: boolean; metaKey?: boolean; shiftKey?: boolean; detail?: number } = {}) => {
        const event = { ctrlKey: false, shiftKey: false, metaKey: false, detail: 1, ...held }
        selection.hold(event as PointerEvent)
        setCurrent(path)
        selection.focus(path)
        return selection.click(event as MouseEvent, rowAt(path) as Row)
    }
    return { ...selection, click, setRows, rowAt: (path: string) => rowAt(path) as Row }
}
/** The key that `holdsMod` asks for on this platform. */
const mod = isMac ? { metaKey: true } : { ctrlKey: true }
const shift = { shiftKey: true }

test("ctrl, or cmd on macOS, adds and removes a row, and starts with the one that was selected", () => {
    const { click, selected } = treeOf(["a", "b", "c", "d"])
    assert.equal(click("a"), false)
    assert.deepEqual(selected(), [])
    assert.equal(click("c", mod), true)
    click("d", mod)
    assert.deepEqual(selected(), ["a", "c", "d"])
    click("c", mod)
    assert.deepEqual(selected(), ["a", "d"])
    click("b")
    assert.deepEqual(selected(), [])
})

test("shift selects the range from the last row without it, in both directions", () => {
    const { click, selected } = treeOf(["a", "b", "c", "d"])
    click("b")
    click("d", shift)
    assert.deepEqual(selected(), ["b", "c", "d"])
    click("a", shift)
    assert.deepEqual(selected(), ["a", "b"])
    click("d", mod)
    click("c", shift)
    assert.deepEqual(selected(), ["c", "d"])
})

test("enter opens a row also after a drag with shift, which has no click", () => {
    const { click, hold, focus, pressKey, selected } = treeOf(["a", "b", "c"])
    click("a")
    hold({ shiftKey: true } as PointerEvent)
    pressKey()
    focus("b")
    assert.equal(click("b", { detail: 0 }), false)
    assert.deepEqual(selected(), [])
    click("c", shift)
    assert.deepEqual(selected(), ["b", "c"])
})

test("an action is about all selected rows only when it starts at one of them", () => {
    const tree = treeOf(["src", "src/a", "src/b", "x"])
    tree.click("src/a")
    for (const path of ["src", "x"]) tree.click(path, mod)
    assert.deepEqual(tree.actingOn(tree.rowAt("x")), ["src", "x"])
    assert.deepEqual(tree.actingOn(tree.rowAt("src/b")), ["src/b"])
    // One that is gone or in a closed folder cannot be seen, so it does not count.
    tree.setRows(rowsOf(["src", "y"]))
    assert.deepEqual([tree.selected(), tree.actingOn(tree.rowAt("src"))], [["src"], ["src"]])
})

test("nothing goes into itself or to where it is", () => {
    assert.deepEqual(outermost(["src/a", "src", "src-old", "lib/b"]), ["src", "src-old", "lib/b"])
    assert.deepEqual(movedInto(["src/a", "b"], "src"), ["b"])
    assert.deepEqual(movedInto(["src/a", "b"], ""), ["src/a"])
    for (const folder of ["src", "src/deep"]) assert.deepEqual(movedInto(["src", "b"], folder), [], folder)
    assert.deepEqual(movedInto(["src"], "src-old"), ["src"])
})
