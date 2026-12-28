import { isOutside } from "../paths.ts"
import { wholePath } from "../server.ts"
import type { createAttempt } from "./attempt.ts"
import type { Item } from "./menu.tsx"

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

/** The entries of a menu that copy the path of a file or a folder. One outside of the project has only its whole path. */
export function copyItems(path: string, attempt: ReturnType<typeof createAttempt>["attempt"]): Item[] {
    const item = (name: string, text: string) => ({ name, run: () => void attempt(() => copy(text)) })
    return [item("Copy path", wholePath(path)), ...(isOutside(path) ? [] : [item("Copy relative path", path)])]
}
