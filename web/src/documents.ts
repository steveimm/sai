import { Text } from "@codemirror/state"
import { batch, createEffect, createRoot, createSignal, untrack } from "solid-js"
import { isWithin } from "./paths.ts"
import { RequestError, request, watch } from "./server.ts"
import { isPreview, keepTab, renameTab, selectedTab, tabs } from "./tabs.ts"
import type { Location } from "./types/Location.ts"
import type { Save } from "./types/Save.ts"
import type { Saved } from "./types/Saved.ts"
import type { TextFile } from "./types/TextFile.ts"
import { draftOf, forgetDraft, isEditable, markUnsaved, moveDraft, storeDraft, unsaved } from "./unsaved.ts"

/** How long it can take until the browser keeps a change. */
const STORE_AFTER = 500

/** The lines of a text, and what separates them in the file. */
interface Content {
    text: Text
    separator: string
}

/** A file as it is or was on disk. */
interface Version {
    hash: string
    content: Content
}

/** The line ends of Windows count only when a file has no others. Else a carriage return is a character, so saving keeps it. */
function contentOf(text: string): Content {
    const separator = text.includes("\r\n") && !/(?<!\r)\n|\r(?!\n)/.test(text) ? "\r\n" : "\n"
    return { text: Text.of(text.split(separator)), separator }
}

const stringOf = ({ text, separator }: Content) => text.sliceString(0, undefined, separator)

const isEqual = (one: Content, other: Content) => one.separator === other.separator && one.text.eq(other.text)

export type Document = ReturnType<typeof createDocument>

/**
 * An open file. A view shows `text`, gives each change of the user to `edit`, and follows when `text` changes by itself.
 * It never overwrites a version on disk that the user has not seen, and never replaces unsaved text by itself.
 */
function createDocument(firstPath: string) {
    const draft = draftOf(firstPath)
    const [path, setPath] = createSignal(firstPath)
    const [content, setContent] = createSignal(draft && { text: Text.of(draft.text.split(draft.separator)), separator: draft.separator })
    /** The version from which the text comes. For a draft, only its hash is known until the file was read. */
    const [base, setBase] = createSignal<Partial<Version> & { hash: string }>({ hash: draft?.hash ?? "" })
    /** What is on disk instead, when the text does not follow it. */
    const [disk, setDisk] = createSignal<Version | "gone">()
    const [isCompared, setCompared] = createSignal(false)
    const [error, setError] = createSignal<string>()
    const [isKept, setKept] = createSignal(true)

    const isUnsaved = () => {
        const [now, saved] = [content(), base().content]
        return now !== undefined && !(saved && isEqual(now, saved))
    }

    let timer: ReturnType<typeof setTimeout> | undefined
    const store = () => {
        clearTimeout(timer)
        timer = undefined
        const now = content()
        if (now && isUnsaved()) setKept(storeDraft(path(), { text: stringOf(now), separator: now.separator, hash: base().hash }))
    }
    let isDropped = false
    const mark = () => {
        // What still arrives must not change the draft of a new document with this path.
        if (isDropped) return
        if (isUnsaved()) {
            markUnsaved(path())
            timer ??= setTimeout(store, STORE_AFTER)
        } else {
            clearTimeout(timer)
            timer = undefined
            forgetDraft(path())
            setCompared(false)
            setKept(true)
        }
    }

    const take = (version: Version) => {
        batch(() => {
            setBase(version)
            setContent(version.content)
            setDisk(undefined)
            mark()
        })
    }

    const receive = (version: Version) => {
        const [now, other] = [content(), disk()]
        if (!now || (!isUnsaved() && version.hash !== base().hash)) {
            take(version)
        } else if (version.hash === base().hash || isEqual(now, version.content)) {
            batch(() => {
                setBase(version)
                setDisk(undefined)
                mark()
            })
        } else if (typeof other !== "object" || other.hash !== version.hash) {
            batch(() => {
                setDisk(version)
                setCompared(false)
            })
        }
    }

    const read = async () => {
        try {
            const { text, hash } = await request<TextFile>("GET", "/api/file", { path: path() } satisfies Location)
            setError(undefined)
            receive({ hash, content: contentOf(text) })
        } catch (failure) {
            if (!(failure instanceof RequestError)) throw failure
            // Without a connection, the page says so itself, and reads each file again afterwards.
            if (failure.status === 404 && content()) setDisk("gone")
            else if (failure.status !== 0) setError(failure.message)
        }
    }

    const write = async (): Promise<boolean> => {
        const now = content()
        if (!now || typeof disk() === "object") return false
        if (!isUnsaved() && disk() !== "gone") return true
        try {
            const input = { path: path(), text: stringOf(now), hash: base().hash } satisfies Save
            const { hash } = await request<Saved>("PUT", "/api/file", input)
            batch(() => {
                setBase({ hash, content: now })
                setDisk(undefined)
                setCompared(false)
                setError(undefined)
                mark()
            })
            return true
        } catch (failure) {
            if (!(failure instanceof RequestError)) throw failure
            if (failure.status === 409) await read()
            else setError(failure.message)
            return !isUnsaved()
        }
    }

    let last: Promise<unknown> = Promise.resolve()
    /** What was read before a save must not arrive after it. */
    const inOrder = <Result>(work: () => Promise<Result>): Promise<Result> => {
        const next = last.then(work)
        last = next.catch(() => {})
        return next
    }

    return {
        path,
        /** Undefined until the file was read, and when it cannot be shown. */
        text: () => content()?.text,
        isUnsaved,
        /** Why the last request has failed. */
        error,
        isGone: () => disk() === "gone",
        /** Whether the file has another version than the one from which the unsaved text comes. It is saved only after `compare`. */
        hasChanged: () => typeof disk() === "object",
        /** What the user compares the text with. */
        compared: () => (isCompared() ? base().content?.text : undefined),
        /** Whether the unsaved text is still there after a reload. */
        isKept,

        edit(text: Text) {
            const now = content()
            if (!now || text === now.text) return
            setContent({ ...now, text })
            mark()
        },
        /** Returns whether everything is on disk now. */
        save: () => inOrder(write),
        /** Reads the file again. */
        refresh: () => inOrder(read),
        /** Shows the user what has changed on disk, so the next save may overwrite it. */
        compare() {
            const version = disk()
            if (typeof version !== "object") return
            batch(() => {
                setBase(version)
                setDisk(undefined)
                setCompared(true)
                mark()
            })
        },
        /** Takes the version on disk instead of the unsaved text. */
        load() {
            const [{ hash, content }, version] = [base(), disk()]
            if (typeof version === "object") take(version)
            else if (content) take({ hash, content })
        },
        store,
        rename: setPath,
        drop() {
            isDropped = true
            clearTimeout(timer)
            forgetDraft(path())
        },
    }
}

const [documents, setDocuments] = createSignal<Document[]>([])

/** The document at a path, which has to belong to a tab. It is read when nothing has shown it yet. */
export function documentAt(path: string): Document {
    return untrack(() => {
        const open = documents().find((document) => document.path() === path)
        if (open) return open
        const document = createDocument(path)
        setDocuments([...documents(), document])
        document.refresh()
        return document
    })
}

/** Saves the file of the selected tab. */
export function saveSelected() {
    const tab = selectedTab()
    if (tab && isEditable(tab)) documentAt(tab.path).save()
}

/** Follows a file or a folder to its new name. What has a tab there already stays behind, because both can have unsaved text. */
export function moveDocuments(from: string, to: string) {
    const isTaken = (path: string) => unsaved().has(path) || tabs().some((tab) => tab.path === path && isEditable(tab))
    const files = tabs().filter((tab) => tab.kind === "file")
    batch(() => {
        for (const path of new Set([...unsaved(), ...files.map((tab) => tab.path)])) {
            const target = to + path.slice(from.length)
            if (!isWithin(path, from) || isTaken(target)) continue
            moveDraft(path, target)
            documents()
                .find((document) => document.path() === path)
                ?.rename(target)
            renameTab({ kind: "file", path }, target)
        }
    })
}

createRoot(() => {
    watch(
        () => documents().map((document) => document.path()),
        (paths) => {
            for (const document of documents()) if (paths.includes(document.path())) document.refresh()
        },
    )
    // The next click on a file would close the tab of the preview.
    createEffect(() => {
        tabs()
            .filter((tab) => isPreview(tab) && isEditable(tab) && unsaved().has(tab.path))
            .forEach(keepTab)
    })
    // A document stays open for as long as it has a tab.
    createEffect(() => {
        const paths = new Set(
            tabs()
                .filter(isEditable)
                .map((tab) => tab.path),
        )
        const [open, closed] = [true, false].map((isOpen) => untrack(documents).filter((document) => paths.has(document.path()) === isOpen))
        if (closed.length === 0) return
        for (const document of closed) document.drop()
        setDocuments(open)
    })
})
addEventListener("pagehide", () => {
    for (const document of documents()) document.store()
})
