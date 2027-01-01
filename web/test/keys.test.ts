import assert from "node:assert/strict"
import { test } from "node:test"
import "./browser.ts"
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
    // A digit of the numpad gets its own name, because alt with one types a character on Windows.
    assert.equal(press("3", "Numpad3", "alt"), "alt+numpad3")
    // Only the digits, so that the enter of the numpad stays the one of a commit.
    assert.equal(press("Enter", "NumpadEnter", "ctrl"), "ctrl+enter")
    // No shortcut has ctrl and a digit, so ctrl+- stays Back on a layout with `-` on Digit6.
    assert.equal(press("-", "Digit6", "ctrl"), "ctrl+-")
    // The key next to the three has no action, with the modifier of this platform.
    const other = isMac ? "cmd" : "alt"
    for (const isInTerminal of [true, false]) {
        assert.equal(actionFor(`${other}+4`, isInTerminal), undefined)
        assert.equal(actionFor(`${other}+numpad3`, isInTerminal), undefined)
    }
})

test("the keys of the modes are for the page in a terminal and in every mode", () => {
    for (const mode of ["code", "chat", "terminal"] as const) {
        setMode(mode)
        for (const isInTerminal of [true, false]) {
            assert.equal(actionFor(actions.codeMode.keys[0], isInTerminal), actions.codeMode)
            assert.equal(actionFor(actions.chatMode.keys[0], isInTerminal), actions.chatMode)
            assert.equal(actionFor(actions.terminalMode.keys[0], isInTerminal), actions.terminalMode)
        }
    }
    setMode("code")
})

test("on macOS the modes take cmd with the digit", async () => {
    const was = navigator.platform
    Object.defineProperty(navigator, "platform", { value: "MacIntel", configurable: true })
    try {
        // The query loads the module again, so that it reads the platform patched above.
        const place = "../src/page/keys.ts?mac"
        const mac = await import(place)
        assert.equal(mac.isMac, true)
        assert.equal(mac.actions.codeMode.keys[0], "cmd+1")
        assert.equal(mac.actions.chatMode.keys[0], "cmd+2")
        assert.equal(mac.actions.terminalMode.keys[0], "cmd+3")
        assert.equal(mac.nameOf({ key: "¡", code: "Digit1", metaKey: false, ctrlKey: false, altKey: true, shiftKey: false }), "alt+1")
        // Option types a character there, so the page leaves alt with a digit to the editor.
        for (const isInTerminal of [true, false]) assert.equal(mac.actionFor("alt+1", isInTerminal), undefined)
        // A key with cmd reaches the page in a terminal too.
        assert.equal(mac.actionFor("cmd+1", true), mac.actions.codeMode)
    } finally {
        Object.defineProperty(navigator, "platform", { value: was, configurable: true })
    }
})
