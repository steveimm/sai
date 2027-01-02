import X from "lucide-solid/icons/x"
import { createEffect, createSignal, onCleanup, onMount, Show } from "solid-js"
import { isFocusLost } from "../page/focus.ts"
import type { Attempt } from "../parts/attempt.ts"
import { Button } from "../parts/button.tsx"
import type { Point } from "../parts/menu.ts"
import { access, RequestError, request } from "../server.ts"
import type { Arriving } from "../types/Arriving.ts"
import type { Failure } from "../types/Failure.ts"
import type { Item as Announced } from "../types/Item.ts"
import type { Upload } from "../types/Upload.ts"
import { entriesIn, type Item, itemsIn, itemsOf, namesOf, quoted } from "./items.ts"
import { mayReplace } from "./questions.tsx"

interface Props {
    view: HTMLElement
    /** The folder that gets a drop. */
    target?: string
    pointAt: (at?: Point) => void
    attempt: Attempt
    /** With `isWaiting`, the focus is still where it was at the start. */
    done: (folder: string, names: string[], isWaiting: boolean) => void
    /** Gets what asks the user for files, or for a folder, because no browser has a dialog for both. */
    onReady: (choose: (folder: string, isFolder: boolean) => void) => void
}

/** `fetch` does not tell how much it has sent. The files stay on disk, and the browser reads them while it sends them. */
function send(upload: Upload, files: File[], cancel: AbortSignal, tell: (share: number) => void): Promise<void> {
    const head = new Blob([JSON.stringify(upload)])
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
        sending.send(new Blob([head, ...files]))
    })
}

/** Takes files that the user chooses or drops on the tree, and shows how far they are. */
export function Uploads(props: Props) {
    const [running, setRunning] = createSignal<{ names: string[]; cancel: AbortController }>()
    const [share, setShare] = createSignal(0)
    const [isAsking, setAsking] = createSignal(false)

    const ask = (existing: string[]) => {
        setAsking(true)
        return mayReplace(existing).finally(() => setAsking(false))
    }
    const upload = async (folder: string, names: string[], read: () => Promise<Item[]>) => {
        const [cancel, before] = [new AbortController(), document.activeElement]
        const isDone = await props.attempt(async () => {
            if (running()) throw new Error("Another upload is still running.")
            setShare(0)
            setRunning({ names, cancel })
            try {
                const found = await read()
                const items: Announced[] = found.map(({ path, file }) => ({ path, size: file?.size ?? null }))
                const existing = await request<string[]>("POST", "/api/files/existing", { folder, items } satisfies Arriving)
                if (cancel.signal.aborted || !(await ask(existing))) return false
                const files = found.flatMap(({ file }) => file ?? [])
                await send({ folder, replaced: existing, items }, files, cancel.signal, setShare)
                return true
            } catch (error) {
                if (cancel.signal.aborted) return false
                throw error
            } finally {
                setAsking(false)
                setRunning(undefined)
            }
        })
        if (isDone) props.done(folder, names, document.activeElement === before || isFocusLost())
    }
    props.onReady((folder, isFolder) => {
        const field = document.createElement("input")
        field.type = "file"
        field.multiple = !isFolder
        field.webkitdirectory = isFolder
        field.onchange = () => {
            const items = itemsIn(field.files)
            upload(folder, namesOf(items), async () => {
                if (items.length === 0) throw new Error("There is no file in this folder.")
                return items
            })
        }
        field.click()
    })

    const look = (event: DragEvent) => {
        if (!event.dataTransfer?.types.includes("Files")) return
        event.preventDefault()
        event.dataTransfer.dropEffect = "copy"
        props.pointAt({ x: event.clientX, y: event.clientY })
    }
    const leave = (event: DragEvent) => !props.view.contains(event.relatedTarget as Node | null) && props.pointAt()
    const drop = (event: DragEvent) => {
        const folder = props.target
        props.pointAt()
        if (folder === undefined) return
        event.preventDefault()
        const entries = entriesIn(event.dataTransfer)
        const names = entries.map((entry) => entry.name)
        if (names.length > 0) upload(folder, names, () => itemsOf(entries))
    }
    onMount(() => {
        const { view } = props
        view.addEventListener("dragover", look)
        view.addEventListener("dragleave", leave)
        view.addEventListener("drop", drop)
    })
    // The browser asks before it closes the page.
    createEffect(() => {
        if (!running()) return
        const stay = (event: BeforeUnloadEvent) => event.preventDefault()
        addEventListener("beforeunload", stay)
        onCleanup(() => removeEventListener("beforeunload", stay))
    })

    return (
        <Show when={!isAsking() && running()}>
            {(running) => (
                <div class="uploading">
                    <span class="one-line">Uploading {quoted(running().names)}</span>
                    <span>{Math.floor(share() * 100)}%</span>
                    <Button name="Cancel" icon={X} size={14} press={() => running().cancel.abort()} />
                </div>
            )}
        </Show>
    )
}
