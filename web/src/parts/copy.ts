import { isOutside } from "../paths.ts"
import { wholePath } from "../server.ts"
import type { Attempt } from "./attempt.ts"
import type { Item } from "./menu.ts"

/** The browser has `navigator.clipboard` only with an encrypted connection or on the same computer, and this works everywhere. */
async function copy(text: string) {
    const put = (event: ClipboardEvent) => {
        event.preventDefault()
        event.stopImmediatePropagation()
        event.clipboardData?.setData("text/plain", text)
    }
    addEventListener("copy", put, { capture: true })
    const isDone = document.execCommand("copy")
    removeEventListener("copy", put, { capture: true })
    if (!isDone) throw new Error(`The browser does not let this page copy ${text}`)
}

/** The entries of a menu that copy the paths of files and folders, each in a line. One outside of the project has only its whole path. */
export function copyItems(paths: string[], attempt: Attempt): Item[] {
    const item = (name: string, lines: string[]) => ({ name, run: () => void attempt(() => copy(lines.join("\n"))) })
    return [item("Copy path", paths.map(wholePath)), ...(paths.some(isOutside) ? [] : [item("Copy relative path", paths)])]
}
