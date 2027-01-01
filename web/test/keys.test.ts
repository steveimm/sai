import assert from "node:assert/strict"
import { test } from "node:test"
import { actionFor, actions, isMac, mod, nameOf } from "../src/page/keys.ts"
import { setMode } from "../src/page/panes.ts"

const press = (key: string, code: string, ...held: string[]) =>
    nameOf({
        key,
        code,
        metaKey: held.includes("cmd"),
        ctrlKey: held.includes("ctrl"),
        altKey: held.includes("alt"),
        shiftKey: held.includes("shift"),
    })

test("a shortcut works with every layout", () => {
    assert.equal(press("E", "KeyE", "ctrl", "shift"), "ctrl+shift+e")
    // The key of a letter is where the layout puts it.
    assert.equal(press("w", "KeyZ", "alt"), "alt+w")
    // Korean, Russian, and alt on macOS.
    for (const key of ["ㅈ", "ц", "∑"]) assert.equal(press(key, "KeyW", "alt"), "alt+w")
    assert.equal(press("Enter", "Enter", "ctrl"), "ctrl+enter")
    assert.equal(press("b", "KeyB", "cmd", "alt"), "cmd+alt+b")
})

test("sai and a shell get the keys that a program in a terminal can use", () => {
    for (const name of ["alt+w", "alt+z", ...["b", "l", "p", "w"].map((key) => `${mod}+${key}`)]) {
        const action = actionFor(name, false)
        assert.ok(action)
        // No program in a terminal gets cmd.
        assert.equal(actionFor(name, true), isMac && name.startsWith("cmd") ? action : undefined)
    }
    assert.equal(actionFor(`${mod}+alt+b`, true), actions.sai)
    assert.equal(actionFor(`${mod}+shift+f`, true), actions.search)
    assert.equal(actionFor("ctrl+shift+g", true), actions.changes)
    // A shell undoes with the second one on macOS, where it is Forward elsewhere on the page.
    for (const name of ["ctrl+shift+v", "ctrl+shift+_"]) assert.equal(actionFor(name, true), undefined)
    // This key has an accent in German, and another character in many layouts.
    for (const key of ["`", "Dead", "§"]) assert.equal(actionFor(press(key, "Backquote", "ctrl"), true), actions.terminal)
})

test("a digit comes from its place on the keyboard, as a letter does", () => {
    // alt+1 gives ¡ on macOS, and another character in other layouts.
    for (const key of ["1", "¡"]) assert.equal(press(key, "Digit1", "alt"), "alt+1")
    // The name names the key, and not the character that shift gives.
    assert.equal(press("!", "Digit1", "shift"), "shift+1")
})

test("alt+1, alt+2 and alt+3 are for the page in a terminal and in every mode", () => {
    for (const mode of ["code", "chat", "terminal"] as const) {
        setMode(mode)
        assert.equal(actionFor("alt+1", true), actions.codeMode)
        assert.equal(actionFor("alt+2", true), actions.chatMode)
        assert.equal(actionFor("alt+3", true), actions.terminalMode)
        assert.equal(actionFor("alt+1", false), actions.codeMode)
        assert.equal(actionFor("alt+2", false), actions.chatMode)
        assert.equal(actionFor("alt+3", false), actions.terminalMode)
    }
    setMode("code")
})
