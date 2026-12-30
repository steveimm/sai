import type { FromPage } from "../types/FromPage.ts"

/** What a model takes, as `image_mime` in src/llm/message.rs. */
const IMAGES = ["image/png", "image/jpeg", "image/gif", "image/webp"]
/** As `MAX_IMAGE_BYTES` there. */
const MAX_IMAGE = 10 << 20
/** Each part is a sign of life for the server, so it must not take long. */
const PART = 64 << 10

/**
 * Puts a text into the terminal as a paste. Every text that nobody has typed goes through this, such as the name of a file.
 * xterm.js does not clean it. With the sequence that ends a paste in it, the rest would count as typed keys and could run a command.
 */
export function pasteText(xterm: { paste: (text: string) => void }, text: string) {
    xterm.paste(text.replace(/[^\P{Cc}\t\r\n]/gu, ""))
}

/** sai always reads bracketed pastes, even before xterm.js has received the first frame. */
export function pasteToSai(write: (keys: string) => void, text: string) {
    pasteText({ paste: (clean) => write(`\x1b[200~${clean}\x1b[201~`) }, text)
}

/** Gives pasted text to the terminal. With `send`, images come before a text, and it gets none when there is nothing at all. */
export function takePaste(event: ClipboardEvent, paste: (text: string) => void, send?: (images: File[]) => void) {
    event.preventDefault()
    event.stopPropagation()
    const text = event.clipboardData?.getData("text/plain")
    const images = [...(event.clipboardData?.files ?? [])].filter((file) => IMAGES.includes(file.type))
    if (send && (images.length > 0 || !text)) send(images)
    else if (text) paste(text)
}

/** Sends images between the keys, through the same WebSocket. sai says so when there are none, or when one is too large. */
export function sendImages(images: File[], announce: (message: FromPage) => void, sendPart: (part: Blob) => void) {
    if (images.length === 0) announce({ type: "image", bytes: 0 })
    for (const image of images) {
        announce({ type: "image", bytes: image.size })
        if (image.size > MAX_IMAGE) continue
        for (let at = 0; at < image.size; at += PART) sendPart(image.slice(at, at + PART))
    }
}
