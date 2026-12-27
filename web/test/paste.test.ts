import assert from "node:assert/strict"
import { test } from "node:test"
import { pasteText, takePaste } from "../src/terminal/paste.ts"

function paste(text: string) {
    const got = { text: "", keys: "", stopped: 0 }
    const stop = () => got.stopped++
    const event = { clipboardData: { getData: () => text }, preventDefault: stop, stopPropagation: stop } as unknown as ClipboardEvent
    const xterm = { paste: (text: string) => (got.text = text) }
    takePaste(
        event,
        (text) => pasteText(xterm, text),
        (keys) => (got.keys = keys),
    )
    return got
}

test("a text cannot end its own paste and type keys", () => {
    // xterm.js would paste the text a second time if the event went on.
    assert.deepEqual(paste("one\n\x1b[201~\x15!rm\r"), { text: "one\n[201~!rm\r", keys: "", stopped: 2 })
    // This character starts a sequence too.
    assert.equal(paste("@a\x9b201~\x7fb ").text, "@a201~b ")
    assert.equal(paste("a\tb\r\n한국 é 😀").text, "a\tb\r\n한국 é 😀")
    assert.deepEqual(paste(""), { text: "", keys: "\x16", stopped: 2 })
})
