import assert from "node:assert/strict"
import { beforeEach, test } from "node:test"
import { createRoot } from "solid-js"
import { main, settle } from "./fake-server.ts"

const { mode, setMode, setBottomOpen, showsBottom, showsLeft, showsSai } = await import("../src/page/panes.ts")
const { setPlaces } = await import("../src/language/languages.ts")
const { followMode, goOn, restoreTerminals, setWantsFocus, shownTab, showTab, showTerminal, startTerminal, wantsFocus } = await import(
    "../src/terminal/terminals.ts"
)

const stored = new Map<string, string>()
Object.assign(globalThis, {
    sessionStorage: { getItem: (key: string) => stored.get(key), setItem: (key: string, value: string) => stored.set(key, value) },
})
const shell = (id: string) => ({ id, name: "sh" })
const list = (...ids: string[]) => main.say({ type: "terminals", terminals: ids.map(shell) })

function openView() {
    setMode("terminal")
    return createRoot((dispose) => {
        followMode()
        return dispose
    })
}

beforeEach(() => {
    stored.clear()
    setMode("code")
    setBottomOpen(false)
    setWantsFocus(undefined)
    setPlaces(undefined)
    restoreTerminals("/work")
})

test("Terminal waits for the list on reload and goes back to Code when the last shell ends", (context) => {
    const requests = context.mock.method(globalThis, "fetch", async () => Response.json(shell("extra")))
    context.after(openView())

    list("first", "last")
    assert.equal(shownTab(), "last")
    showTerminal("first")
    setWantsFocus(undefined)
    // A change in the list while another tab is in use must not ask for focus again.
    list("first", "last")
    assert.equal(wantsFocus(), undefined)
    list("last")
    goOn(true)
    assert.deepEqual([mode(), shownTab()], ["terminal", "last"])
    list()
    assert.deepEqual([mode(), showsBottom()], ["code", false])
    assert.equal(requests.mock.callCount(), 0)
})

test("each folder remembers its own selected shell", () => {
    list("a1", "a2")
    showTerminal("a1")
    restoreTerminals("/other")
    list("b1", "b2")
    showTerminal("b1")

    restoreTerminals("/work")
    list("a1", "a2")
    assert.equal(shownTab(), "a1")
    restoreTerminals("/other")
    list("b1", "b2")
    assert.equal(shownTab(), "b1")
})

test("when a shell ends, its replacement stays selected as other tabs start shells", (context) => {
    list("old")
    showTerminal("old")
    restoreTerminals("/work")
    list("first", "second")
    context.after(openView())
    assert.equal(shownTab(), "second")
    list("first", "second", "third")
    assert.equal(shownTab(), "second")

    list("first", "third")
    goOn(true)
    assert.equal(shownTab(), "third")
    list("first", "third", "fourth")
    assert.equal(shownTab(), "third")

    list()
    assert.equal(mode(), "code")
    list("next")
    setMode("terminal")
    list("next", "later")
    assert.equal(shownTab(), "next")
})

test("Terminal shares shells with Code and leaves its lists and pane visibility alone", () => {
    list("first", "last")
    showTerminal("first")
    setMode("terminal")
    assert.deepEqual([showsBottom(), showsLeft(), showsSai(), shownTab()], [false, false, false, "first"])
    showTerminal("last")
    setMode("code")
    assert.deepEqual([showsBottom(), shownTab()], [true, "last"])

    setPlaces({ title: "References", files: [] })
    for (const tab of ["errors", "places"]) {
        showTab(tab)
        setMode("terminal")
        assert.equal(shownTab(), "last")
        showTerminal("first")
        setMode("code")
        assert.deepEqual([showsBottom(), shownTab()], [true, tab])
        setMode("terminal")
        assert.equal(shownTab(), "first")
        showTerminal("last")
        setMode("code")
    }
})

test("returning to Terminal requests only one shell and its late answer leaves Chat in focus", async (context) => {
    const reply = Promise.withResolvers<Response>()
    const requests = context.mock.method(globalThis, "fetch", () => reply.promise)
    list()
    context.after(openView())

    setMode("code")
    setMode("terminal")
    setMode("chat")
    list("one")
    reply.resolve(Response.json(shell("one")))
    await settle()
    assert.equal(requests.mock.callCount(), 1)
    assert.deepEqual([mode(), wantsFocus()], ["chat", undefined])
    setMode("code")
    assert.equal(showsBottom(), false)
})

test("a new shell still gets focus when the terminal list arrives before the start reply", async (context) => {
    const reply = Promise.withResolvers<Response>()
    context.mock.method(globalThis, "fetch", () => reply.promise)
    list()
    context.after(openView())

    list("first")
    assert.equal(wantsFocus(), "first")
    // The pane has the focus while the terminal loads.
    const pane = {
        checkVisibility: () => true,
        closest(selector: string) {
            return selector === ".terminals" ? this : null
        },
    }
    const { activeElement } = document
    context.after(() => {
        Object.assign(document, { activeElement })
    })
    Object.assign(document, { activeElement: pane })
    reply.resolve(Response.json(shell("first")))
    await settle()
    assert.deepEqual([shownTab(), wantsFocus()], ["first", "first"])
})

test("a late reply to New terminal keeps the newer selection", async (context) => {
    const reply = Promise.withResolvers<Response>()
    context.mock.method(globalThis, "fetch", () => reply.promise)
    list("first", "last")
    context.after(openView())

    const starting = startTerminal()
    showTerminal("first")
    setWantsFocus(undefined)
    list("first", "last", "new")
    reply.resolve(Response.json(shell("new")))
    await starting
    assert.deepEqual([shownTab(), wantsFocus()], ["first", undefined])
})
