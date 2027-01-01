import assert from "node:assert/strict"
import { test } from "node:test"
import "./browser.ts"

/** Answers the query of phone.ts for this screen. */
let screen = { width: 390, height: 844, isCoarse: true }
const listeners: (() => void)[] = []
Object.assign(globalThis, {
    matchMedia: (query: string) => ({
        get matches() {
            const limit = (name: string) => Number(new RegExp(`max-${name}: (\\d+)px`).exec(query)?.[1])
            return screen.isCoarse && (screen.width <= limit("width") || screen.height <= limit("height"))
        },
        addEventListener: (_: string, listener: () => void) => listeners.push(listener),
    }),
})
const { isPhone } = await import("../src/page/phone.ts")
const { isCode, mode, setMode, showMiddle, showsSai } = await import("../src/page/panes.ts")

function turn(width: number, height: number, isCoarse = true) {
    screen = { width, height, isCoarse }
    for (const listener of listeners) listener()
}

test("a phone has its own layout in both directions, and a tablet and a small window on a computer have all of the page", () => {
    const layouts: Parameters<typeof turn>[] = [
        [390, 844, true],
        [844, 390, true],
        [768, 1024, true],
        [1024, 768, true],
        [390, 844, false],
        [1600, 400, false],
    ]
    const phones = layouts.map((layout) => {
        turn(...layout)
        return isPhone()
    })
    assert.deepEqual(phones, [true, true, false, false, false, false])
})

test("a phone shows sai or the terminal, and a wide page gets its mode back", () => {
    turn(1600, 900)
    assert.equal(mode(), "code")
    turn(390, 844)
    assert.deepEqual([mode(), isCode(), showsSai()], ["chat", false, true])
    setMode("terminal")
    // As after the last shell has ended.
    showMiddle()
    assert.equal(mode(), "chat")
    setMode("terminal")
    turn(1600, 900)
    assert.equal(mode(), "code")
    turn(390, 844)
    assert.equal(mode(), "terminal")
})
