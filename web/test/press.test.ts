import assert from "node:assert/strict"
import { mock, test } from "node:test"
import { createRoot, createSignal } from "solid-js"
import { createPress } from "../src/parts/press.ts"

test("a button does only what it said when it was pressed, and nothing right after it says something else", () => {
    let time = 10_000
    mock.method(performance, "now", () => time)
    const [next, setNext] = createSignal({ name: "Commit" })
    const name = () => next().name
    const { hold, release } = createRoot(() => createPress(name, name))
    time += 1000
    assert.equal(release(), "Commit")
    hold()
    setNext({ name: "Push" })
    assert.equal(release(), "Commit")
    // The second click of a double click.
    time += 250
    hold()
    assert.equal(release(), undefined)
    time += 300
    // News that change nothing.
    setNext({ name: "Push" })
    assert.equal(release(), "Push")
})
