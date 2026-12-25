/**
 * Gives pasted text to the terminal, and lets sai read an image itself, which works when the browser is on the same computer.
 * xterm.js does not clean the text. With the sequence that ends a paste in it, the rest would count as typed keys.
 */
export function takePaste(event: ClipboardEvent, paste: (text: string) => void, write: (keys: string) => void) {
    event.preventDefault()
    event.stopPropagation()
    const text = event.clipboardData?.getData("text/plain")
    if (text) paste(text.replaceAll("\x1b", ""))
    else write("\x16")
}
