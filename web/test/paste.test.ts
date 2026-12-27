import assert from "node:assert/strict"
import { test } from "node:test"
import { inOrder, pasteText, takePaste } from "../src/terminal/paste.ts"

const screenshot = new File(["pixels"], "image.png", { type: "image/png" })

function paste(text: string, files: File[] = [], takesImages = true) {
    const got = { text: "", sent: [] as (File | undefined)[], stopped: 0 }
    const stop = () => got.stopped++
    const event = { clipboardData: { files, getData: () => text }, preventDefault: stop, stopPropagation: stop }
    const xterm = { paste: (text: string) => (got.text = text) }
    const send = (image?: File) => got.sent.push(image)
    takePaste(event as unknown as ClipboardEvent, (text) => pasteText(xterm, text), takesImages ? send : undefined)
    return got
}

test("a text cannot end its own paste and type keys", () => {
    // xterm.js would paste the text a second time if the event went on.
    assert.deepEqual(paste("one\n\x1b[201~\x15!rm\r"), { text: "one\n[201~!rm\r", sent: [], stopped: 2 })
    // This character starts a sequence too.
    assert.equal(paste("@a\x9b201~\x7fb ").text, "@a201~b ")
    assert.equal(paste("a\tb\r\n한국 é 😀").text, "a\tb\r\n한국 é 😀")
})

test("an image goes to sai before its text, and a shell gets only the text", () => {
    assert.deepEqual(paste("", [screenshot]), { text: "", sent: [screenshot], stopped: 2 })
    // As a file manager copies it.
    assert.deepEqual(paste("/home/me/image.png", [screenshot]), { text: "", sent: [screenshot], stopped: 2 })
    assert.deepEqual(paste("/home/me/image.png", [screenshot], false), { text: "/home/me/image.png", sent: [], stopped: 2 })

    const document = new File(["text"], "notes.pdf", { type: "application/pdf" })
    assert.deepEqual(paste("notes.pdf", [document]), { text: "notes.pdf", sent: [], stopped: 2 })
    // sai says that there is nothing.
    assert.deepEqual(paste(""), { text: "", sent: [undefined], stopped: 2 })
    assert.deepEqual(paste("", [], false), { text: "", sent: [], stopped: 2 })
})

test("keys wait for an image before them, but not forever", async (context) => {
    context.mock.timers.enable({ apis: ["setTimeout"] })
    const settle = () => new Promise((resolve) => setImmediate(resolve))
    let sai = ""
    const arrivals: (() => void)[] = []
    const send = () =>
        new Promise<void>((resolve) =>
            arrivals.push(() => {
                sai += "[Image]"
                resolve()
            }),
        )
    const input = inOrder((keys) => {
        sai += keys
    }, send)

    input.write("a")
    input.send(screenshot)
    input.write("b")
    await settle()
    assert.equal(sai, "a")
    arrivals[0]()
    await settle()
    assert.equal(sai, "a[Image]b")

    input.send(screenshot)
    input.write("c")
    context.mock.timers.tick(60_000)
    await settle()
    assert.equal(sai, "a[Image]bc")
})
