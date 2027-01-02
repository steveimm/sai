import "./upload.css"
import X from "lucide-solid/icons/x"
import { createEffect, createSignal, onCleanup, onMount, type Setter, Show } from "solid-js"
import { isFocusLost } from "../page/focus.ts"
import type { Attempt } from "../parts/attempt.ts"
import { Button } from "../parts/button.tsx"
import { Dialog } from "../parts/dialog.tsx"
import { access, RequestError, request } from "../server.ts"
import type { Arriving } from "../types/Arriving.ts"
import type { Failure } from "../types/Failure.ts"
import type { Upload } from "../types/Upload.ts"
import { entriesIn, type Item, itemsOf, quoted } from "./items.ts"

/** How long files are held over a folder until it opens, as in VS Code. */
const OPEN_AFTER = 500

interface Props {
    view: HTMLElement
    /** The folder that gets what is dropped on an element, which is empty for the project. */
    folderAt: (element: Element) => string
    /** Shows where a drop goes. */
    setTarget: Setter<string | undefined>
    openFolder: (folder: string) => void
    attempt: Attempt
    /** With `isWaiting`, the focus is still where it was at the start. */
    done: (folder: string, names: string[], isWaiting: boolean) => void
    /** Gets what asks the user for files. */
    onReady: (choose: (folder: string) => void) => void
}

/** `fetch` does not tell how much it has sent. The files stay on disk, and the browser reads them while it sends them. */
function send(folder: string, replaced: string[], items: Item[], cancel: AbortSignal, tell: (share: number) => void): Promise<void> {
    const list = items.map(({ path, file }) => ({ path, size: file?.size ?? null }))
    const head = new Blob([JSON.stringify({ folder, replaced, items: list } satisfies Upload)])
    const { address, token, alive } = access(`/api/files/upload?size=${head.size}`)
    return new Promise((done, refuse) => {
        const sending = new XMLHttpRequest()
        sending.open("POST", address)
        sending.setRequestHeader("authorization", `Bearer ${token}`)
        sending.setRequestHeader("content-type", "application/octet-stream")
        sending.upload.onprogress = ({ loaded, total }) => tell(loaded / total)
        sending.onload = () => {
            if (sending.status === 200) done()
            else refuse(new RequestError(sending.status, (JSON.parse(sending.responseText) as Failure).error))
        }
        sending.onabort = sending.onerror = () =>
            refuse(new Error("The upload has broken off. Either the connection was lost, or a file has changed or cannot be read."))
        AbortSignal.any([cancel, alive]).addEventListener("abort", () => sending.abort())
        sending.send(new Blob([head, ...items.flatMap(({ file }) => file ?? [])]))
    })
}

/** Takes files that the user chooses or drops on the tree, and shows how far they are. */
export default function Uploads(props: Props) {
    const [running, setRunning] = createSignal<{ names: string[]; cancel: AbortController }>()
    const [share, setShare] = createSignal(0)
    const [question, setQuestion] = createSignal<{ names: string[]; answer: (isWanted: boolean) => void }>()

    const ask = async (names: string[]) => {
        const isWanted = await new Promise<boolean>((answer) => setQuestion({ names, answer }))
        setQuestion(undefined)
        return isWanted
    }
    const upload = async (folder: string, names: string[], read: () => Promise<Item[]>) => {
        if (names.length === 0) return
        const [cancel, before] = [new AbortController(), document.activeElement]
        const isDone = await props.attempt(async () => {
            if (running()) throw new Error("Another upload is still running.")
            setShare(0)
            setRunning({ names, cancel })
            try {
                const existing = await request<string[]>("POST", "/api/files/existing", { folder, names } satisfies Arriving)
                if (existing.length > 0 && !(await ask(existing))) return false
                const items = await read()
                if (cancel.signal.aborted) return false
                await send(folder, existing, items, cancel.signal, setShare)
                return true
            } catch (error) {
                if (cancel.signal.aborted) return false
                throw error
            } finally {
                setRunning(undefined)
            }
        })
        if (isDone) props.done(folder, names, document.activeElement === before || isFocusLost())
    }
    props.onReady((folder) => {
        const field = document.createElement("input")
        field.type = "file"
        field.multiple = true
        field.onchange = () => {
            const items = [...(field.files ?? [])].map((file) => ({ path: file.name, file }))
            upload(
                folder,
                items.map(({ path }) => path),
                async () => items,
            )
        }
        field.click()
    })

    let target: string | undefined
    let opening: ReturnType<typeof setTimeout> | undefined
    const pointAt = (folder: string | undefined) => {
        if (folder === target) return
        target = folder
        props.setTarget(folder)
        clearTimeout(opening)
        if (folder) opening = setTimeout(() => props.openFolder(folder), OPEN_AFTER)
    }
    /** The folder below the pointer. Elsewhere in the page, the browser would leave it and show the file instead. */
    const look = (event: DragEvent): string | undefined => {
        if (!event.dataTransfer?.types.includes("Files")) return
        event.preventDefault()
        // The target of the event can be a text, which has no row.
        const element = document.elementFromPoint(event.clientX, event.clientY)
        const folder = element && props.view.contains(element) ? props.folderAt(element) : undefined
        event.dataTransfer.dropEffect = folder === undefined ? "none" : "copy"
        pointAt(folder)
        return folder
    }
    const leave = (event: DragEvent) => event.relatedTarget === null && pointAt(undefined)
    const drop = (event: DragEvent) => {
        const folder = look(event)
        pointAt(undefined)
        if (folder === undefined) return
        const entries = entriesIn(event.dataTransfer)
        upload(
            folder,
            entries.map((entry) => entry.name),
            () => itemsOf(entries),
        )
    }
    onMount(() => {
        const listening = new AbortController()
        const { signal } = listening
        addEventListener("dragover", look, { signal })
        addEventListener("dragleave", leave, { signal })
        addEventListener("drop", drop, { signal })
        onCleanup(() => {
            listening.abort()
            pointAt(undefined)
        })
    })
    // The browser asks before it closes the page.
    createEffect(() => {
        if (!running()) return
        const stay = (event: BeforeUnloadEvent) => event.preventDefault()
        addEventListener("beforeunload", stay)
        onCleanup(() => removeEventListener("beforeunload", stay))
    })

    return (
        <>
            <Show when={!question() && running()}>
                {(running) => (
                    <div class="uploading">
                        <span class="one-line">Uploading {quoted(running().names)}</span>
                        <span>{Math.floor(share() * 100)}%</span>
                        <Button name="Cancel" icon={X} size={14} press={() => running().cancel.abort()} />
                    </div>
                )}
            </Show>
            <Show when={question()}>
                {(question) => (
                    <Dialog
                        question={
                            question().names.length === 1
                                ? `${quoted(question().names)} already exists. Move it to the trash and replace it?`
                                : `${quoted(question().names)} already exist. Move them to the trash and replace them?`
                        }
                        choices={[{ name: "Replace", run: () => question().answer(true) }]}
                        cancel={() => question().answer(false)}
                    />
                )}
            </Show>
        </>
    )
}
