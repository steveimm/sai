import assert from "node:assert/strict"
import { test } from "node:test"
import { pasteText, pasteToSai, sendImages, takePaste } from "../src/terminal/paste.ts"
import type { FromPage } from "../src/types/FromPage.ts"

const png = new File(["pixels"], "image.png", { type: "image/png" })

/** What a paste puts into the WebSocket, in this order: the text or the sizes that were announced and sent. */
function paste(text: string, files: File[] = [], takesImages = true) {
    const got: unknown[] = []
    const stop = () => stopped++
    let stopped = 0
    const event = { clipboardData: { files, getData: () => text }, preventDefault: stop, stopPropagation: stop }
    const xterm = { paste: (text: string) => got.push(text) }
    const say = (message: FromPage) => got.push(message)
    const send = (images: File[]) => sendImages(images, say, (part) => got.push(part.size))
    takePaste(event as unknown as ClipboardEvent, (text) => pasteText(xterm, text), takesImages ? send : undefined)
    // xterm.js would paste the text a second time if the event went on.
    assert.equal(stopped, 2)
    return got
}

test("a text cannot end its own paste and type keys", () => {
    assert.deepEqual(paste("one\n\x1b[201~\x15!rm\r"), ["one\n[201~!rm\r"])
    // This character starts a sequence too.
    assert.deepEqual(paste("@a\x9b201~\x7fb "), ["@a201~b "])
    assert.deepEqual(paste("a\tb\r\n한국 é 😀"), ["a\tb\r\n한국 é 😀"])
})

test("a paste for an agent that is still starting cannot submit a line", () => {
    const sent: string[] = []
    pasteToSai((keys) => sent.push(keys), "one\n\x1b[201~\x15!echo test\r")
    assert.deepEqual(sent, ["\x1b[200~one\n[201~!echo test\r\x1b[201~"])
})

test("images go to sai one after the other and before a text, and a shell gets only the text", () => {
    const announced = (bytes: number) => ({ type: "image", bytes })
    const photo = new File([new Uint8Array(150_000)], "photo.jpg", { type: "image/jpeg" })
    assert.deepEqual(paste("", [photo]), [announced(150_000), 65_536, 65_536, 18_928])
    // As a file manager copies them.
    assert.deepEqual(paste("/home/me/image.png", [png, photo]), [announced(6), 6, announced(150_000), 65_536, 65_536, 18_928])
    assert.deepEqual(paste("/home/me/image.png", [png], false), ["/home/me/image.png"])

    // sai says that it is too large.
    const large = new File([new Uint8Array((10 << 20) + 1)], "large.png", { type: "image/png" })
    assert.deepEqual(paste("", [large, png]), [announced(large.size), announced(6), 6])

    // No model takes it.
    const drawing = new File(["<svg/>"], "drawing.svg", { type: "image/svg+xml" })
    assert.deepEqual(paste("/home/me/drawing.svg", [drawing]), ["/home/me/drawing.svg"])
    assert.deepEqual(paste("", [drawing]), [announced(0)])
    assert.deepEqual(paste(""), [announced(0)])
    assert.deepEqual(paste("", [], false), [])
})
