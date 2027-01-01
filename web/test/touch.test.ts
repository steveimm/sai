import assert from "node:assert/strict"
import { beforeEach, test } from "node:test"
import { createCtrl, sequenceOf } from "../src/terminal/extra-keys.ts"
import { followFinger, isIn } from "../src/terminal/touch.ts"

const container = new EventTarget()
let isForeign = false
let step = 20
let heard: string[] = []
followFinger(container, {
    isForeign: () => isForeign,
    step: () => step,
    tap: ({ clientX, clientY }) => heard.push(`tap ${clientX},${clientY}`),
    scroll: (steps, { clientX, clientY }) => heard.push(`scroll ${steps} at ${clientX},${clientY}`),
})

/** Returns whether the browser still adds a click. */
function touch(name: string, ...fingers: [number, number][]) {
    const touches = fingers.map(([clientX, clientY]) => ({ clientX, clientY }))
    const event = new Event(`touch${name}`, { cancelable: true })
    return container.dispatchEvent(Object.assign(event, name === "end" ? { touches: [], changedTouches: touches } : { touches }))
}

beforeEach(() => {
    isForeign = false
    step = 20
    heard = []
})

test("a tap counts where the finger lifts, and the browser adds no click", () => {
    touch("start", [50, 100])
    touch("move", [53, 104])
    assert.deepEqual(heard, [])
    assert.equal(touch("end", [54, 104]), false)
    assert.deepEqual(heard, ["tap 54,104"])
})

test("a swipe scrolls what was under the finger at first and never taps, also when it comes back", () => {
    touch("start", [50, 200])
    touch("move", [50, 155])
    touch("move", [50, 150])
    touch("move", [50, 119])
    touch("move", [50, 198])
    touch("end", [50, 200])
    assert.deepEqual(heard, ["scroll 2 at 50,200", "scroll 2 at 50,200", "scroll -4 at 50,200"])

    // Too short or to the side, it does nothing.
    heard = []
    touch("start", [50, 200])
    touch("end", [50, 188])
    touch("start", [50, 200])
    touch("move", [120, 203])
    touch("end", [51, 200])
    assert.deepEqual(heard, [])
})

test("the first tap after a tab of another size does nothing, but the next one does", () => {
    isForeign = true
    touch("start", [50, 100])
    // The server can answer before the finger lifts.
    isForeign = false
    assert.equal(touch("end", [50, 100]), false)
    assert.deepEqual(heard, [])
    touch("start", [50, 100])
    touch("end", [50, 100])
    assert.deepEqual(heard, ["tap 50,100"])
})

test("nothing happens in a terminal that is hidden before the finger lifts", () => {
    touch("start", [50, 200])
    touch("move", [50, 150])
    step = 0
    touch("move", [50, 20])
    touch("end", [50, 20])
    step = 20
    touch("start", [50, 200])
    step = 0
    touch("end", [50, 200])
    assert.deepEqual(heard, ["scroll 2 at 50,200"])
})

test("a second finger or a cancelled touch is no tap", () => {
    touch("start", [50, 100])
    touch("start", [50, 100], [90, 100])
    touch("end", [90, 100])
    touch("move", [50, 20])
    touch("end", [50, 20])
    touch("start", [50, 100])
    touch("cancel")
    touch("end", [50, 100])
    assert.deepEqual(heard, [])
})

test("ctrl counts for one key, and not for what the terminal answers", () => {
    const ctrl = createCtrl()
    assert.equal(ctrl.apply("c"), "c")
    ctrl.press()
    assert.equal(ctrl.apply("\x1b[?1;2c"), "\x1b[?1;2c")
    assert.equal(ctrl.apply("C"), "\x03")
    assert.equal(ctrl.apply("c"), "c")
    // Without a meaning with ctrl, the key is typed as it is, and the next one is normal again.
    for (const key of ["한", "1", "\r"]) {
        ctrl.press()
        assert.deepEqual([ctrl.apply(key), ctrl.apply("c")], [key, "c"])
    }
    ctrl.press()
    ctrl.press()
    assert.equal(ctrl.apply("c"), "c")
})

test("the arrows are those that the program has asked for, and ctrl changes them for one press", () => {
    const ctrl = createCtrl()
    ctrl.press()
    assert.deepEqual([sequenceOf("↑", true, ctrl.take()), sequenceOf("↑", true, ctrl.take())], ["\x1b[1;5A", "\x1bOA"])
    assert.deepEqual([sequenceOf("←", false, false), sequenceOf("esc", true, true)], ["\x1b[D", "\x1b"])
})

test("a tap is in the input box only on its rows and columns", () => {
    const area = { column: 2, row: 10, columns: 5, rows: 3 }
    // A cell has 8 by 17 pixels.
    const screen = { x: 4, y: 32, width: 400, height: 340 } as DOMRect
    const at = (column: number, row: number, within = 0) =>
        isIn(area, { clientX: 4 + (column + within) * 8, clientY: 32 + (row + within) * 17 }, screen, { columns: 50, rows: 20 })
    assert.deepEqual([at(2, 10), at(6, 12, 0.9)], [true, true])
    assert.deepEqual([at(2, 9, 0.9), at(2, 13), at(1, 11, 0.9), at(7, 11)], [false, false, false, false])
})
