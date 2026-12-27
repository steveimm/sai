/** sai refuses an image above this size, as `MAX_IMAGE_BYTES` in src/llm/message.rs. */
const MAX_IMAGE = 10 * 1024 * 1024
/** How long keys wait for an image that is on its way, in milliseconds. */
const MAX_WAIT = 10_000

/**
 * Puts a text into the terminal as a paste. Every text that nobody has typed goes through this, such as the name of a file.
 * xterm.js does not clean it. With the sequence that ends a paste in it, the rest would count as typed keys and could run a command.
 */
export function pasteText(xterm: { paste: (text: string) => void }, text: string) {
    xterm.paste(text.replace(/[^\P{Cc}\t\r\n]/gu, ""))
}

/** Gives pasted text to the terminal. `send` gets an image, which comes before a text, or nothing when there is neither. */
export function takePaste(event: ClipboardEvent, paste: (text: string) => void, send?: (image?: File) => void) {
    event.preventDefault()
    event.stopPropagation()
    const image = [...(event.clipboardData?.files ?? [])].find((file) => file.type.startsWith("image/"))
    const text = event.clipboardData?.getData("text/plain")
    if (send && (image || !text)) send(image)
    else if (text) paste(text)
}

/** An image in Base64, or an empty text when it cannot be read. Of a large one, this is only enough for sai to refuse it. */
export function encode(image: File): Promise<string> {
    const reader = new FileReader()
    reader.readAsDataURL(image.slice(0, MAX_IMAGE + 1))
    return new Promise((resolve) => {
        reader.onloadend = () => resolve(String(reader.result ?? "").split(",")[1] ?? "")
    })
}

/** Keeps keys and images in the order in which they came. `send` has to say when an image has arrived, and may not fail. */
export function inOrder(write: (keys: string) => void, send: (image?: File) => Promise<unknown>) {
    let last: Promise<unknown> = Promise.resolve()
    return {
        write: (keys: string) => {
            last.then(() => write(keys))
        },
        send: (image?: File) => {
            const limit = new Promise((resolve) => setTimeout(resolve, MAX_WAIT))
            last = Promise.race([last.then(() => send(image)), limit])
        },
    }
}
