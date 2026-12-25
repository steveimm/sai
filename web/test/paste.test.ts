import assert from "node:assert/strict"
import { test } from "node:test"
import { takePaste } from "../src/paste.ts"

function paste(text: string) {
    const got = { text: "", keys: "", stopped: 0 }
    const stop = () => got.stopped++
    const event = { clipboardData: { getData: () => text }, preventDefault: stop, stopPropagation: stop } as unknown as ClipboardEvent
    takePaste(
        event,
        (text) => (got.text = text),
        (keys) => (got.keys = keys),
    )
    return got
}

test("pasted text cannot end the paste itself and type keys", () => {
    // xterm.js would paste the text a second time if the event went on.
    assert.deepEqual(paste("one\n\x1b[201~!rm\r"), { text: "one\n[201~!rm\r", keys: "", stopped: 2 })
    assert.deepEqual(paste(""), { text: "", keys: "\x16", stopped: 2 })
})
