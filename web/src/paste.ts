/**
 * Puts a text into the terminal as a paste. Every text that nobody has typed goes through this, such as the name of a file.
 * xterm.js does not clean it. With the sequence that ends a paste in it, the rest would count as typed keys and could run a command.
 */
export function pasteText(xterm: { paste: (text: string) => void }, text: string) {
    xterm.paste(text.replace(/[^\P{Cc}\t\r\n]/gu, ""))
}

/** Gives pasted text to the terminal. With `write`, sai can read an image itself, which works when the browser is on the same computer. */
export function takePaste(event: ClipboardEvent, paste: (text: string) => void, write?: (keys: string) => void) {
    event.preventDefault()
    event.stopPropagation()
    const text = event.clipboardData?.getData("text/plain")
    if (text) paste(text)
    else write?.("\x16")
}
