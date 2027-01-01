import { Text } from "@codemirror/state"
import { batch, createEffect, createMemo, createRoot, createSignal, untrack } from "solid-js"
import { showsMedia, showText } from "../media/media.ts"
import { groups, keepTab, renameTab, selectedTab, tabs } from "../page/tabs.ts"
import { isWithin } from "../paths.ts"
import { RequestError, request, watch } from "../server.ts"
import type { Opening } from "../types/Opening.ts"
import type { Save } from "../types/Save.ts"
import type { Saved } from "../types/Saved.ts"
import type { TextFile } from "../types/TextFile.ts"
import { isAllowed } from "./large.ts"
import { movePlace } from "./places.ts"
import type { Step } from "./steps.ts"
import { draftOf, dropDraft, forgetDraft, hasUnsavedText, isEditable, markUnsaved, storeDraft, unsaved } from "./unsaved.ts"

/** How long it can take until the browser keeps a change. */
const STORE_AFTER = 500
/** The storage of the browser has no room for more. Trying it would hold up each key. */
const MAX_DRAFT = 5_000_000
/** With a larger text, a comparison can take a minute, and the page stands still. */
const MAX_COMPARED = 5_000_000
/** How long the server can take to read or save a file, also over a slow connection, and a large one. */
const MAX_WAIT = 60_000
const MAX_WAIT_LARGE = 600_000

/** A language server says something about each word again and again, and with a larger text, the user would wait for it at each key. */
const MAX_SERVED = 500_000

/** The lines of a text, what separates them in the file, and its byte order mark, which is not a part of the text. */
interface Content {
    text: Text
    separator: string
    mark: string
    /** Whether a carriage return at the end of a line is a character of it here, because the file does not have it in each line. */
    keepsReturns: boolean
}

/** A file as it is or was on disk. */
export interface Version {
    hash: string
    content: Content
}

/** The line ends of Windows count only when a file has no others. Else a carriage return is a character, so saving keeps it. */
function separatorOf(text: string): string {
    return text.includes("\r\n") && !/(?<!\r)\n|\r(?!\n)/.test(text) ? "\r\n" : "\n"
}

export function contentOf(text: string, separator = separatorOf(text)): Content {
    const mark = text.startsWith("\ufeff") ? "\ufeff" : ""
    // A text of one line shows no line end, so it can take those of another version as they are.
    const keepsReturns = separator === "\n" && (text.includes("\r\n") || !text.includes("\n"))
    return { text: Text.of(text.slice(mark.length).split(separator)), separator, mark, keepsReturns }
}

export const stringOf = ({ text, separator, mark }: Content) => mark + text.sliceString(0, undefined, separator)

const isEqual = (one: Content, other: Content) => one.separator === other.separator && one.mark === other.mark && one.text.eq(other.text)

export type Document = ReturnType<typeof createDocument>

/**
 * An open file. A view shows `text`, gives each change of the user to `edit`, and follows when `text` changes by itself.
 * It never overwrites a version on disk that the user has not seen, and never replaces unsaved text by itself.
 */
function createDocument(firstPath: string) {
    const draft = draftOf(firstPath)
    const [path, setPath] = createSignal(firstPath)
    const [content, setContent] = createSignal(draft && contentOf(draft.text, draft.separator))
    /** It changes only at the limit, and not with each key. */
    const isTooLarge = createRoot(() => createMemo(() => (content()?.text.length ?? 0) > MAX_SERVED))
    /** The version from which the text comes. For a draft, only its hash is known until the file was read. */
    const [base, setBase] = createSignal<Partial<Version> & { hash: string }>({ hash: draft?.hash ?? "" })
    /** What is on disk instead, when the text does not follow it. A large file is not read again before the user wants it. */
    const [disk, setDisk] = createSignal<Version | "gone" | "unread">()
    /** What the user is asked before a large file is read. */
    const [question, setQuestion] = createSignal<string>()
    /** The version on disk with which the user compares the text. */
    const [compared, setCompared] = createSignal<Text>()
    const [error, setError] = createSignal<string>()
    /** Whether the last save got no answer. The user has to see that also after the connection is back. */
    const [isUnanswered, setUnanswered] = createSignal(false)
    const [isKept, setKept] = createSignal(true)
    /** That of the last change, for the views that follow it. */
    let step: Step = "full"

    const isUnsaved = () => {
        const [now, saved] = [content(), base().content]
        return now !== undefined && !(saved && isEqual(now, saved))
    }

    let timer: ReturnType<typeof setTimeout> | undefined
    const store = () => {
        clearTimeout(timer)
        timer = undefined
        const now = content()
        if (now && now.text.length > MAX_DRAFT) {
            // An older draft would come back after a reload as if it were this text.
            dropDraft(path())
            setKept(!isUnsaved())
        } else if (now && isUnsaved()) setKept(storeDraft(path(), { text: stringOf(now), separator: now.separator, hash: base().hash }))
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
            setCompared(undefined)
            setKept(true)
            setUnanswered(false)
        }
    }

    const take = (version: Version) => {
        step = "full"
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
                setCompared(undefined)
            })
        }
    }

    const isLarge = () => isAllowed(path())

    /** Only the first time, or when the user asks for it, a large file is read. */
    const read = async (isAsked = false) => {
        const { hash: known, content: saved } = base()
        const isWanted = isAsked || (!saved && isLarge())
        try {
            const input = { path: path(), known: saved ? known : "", isWanted } satisfies Opening
            const { text, hash } = await request<TextFile>("GET", "/api/file", input, limit(isLarge()))
            batch(() => {
                setError(undefined)
                setQuestion(undefined)
            })
            receive({ hash, content: text === null ? (saved as Content) : contentOf(text) })
        } catch (failure) {
            if (!(failure instanceof RequestError)) throw failure
            if (failure.status === 428) return content() ? setDisk("unread") : setQuestion(failure.message)
            // Without a connection, the page says so itself, and reads each file again afterwards.
            if (failure.status === 404 && content()) setDisk("gone")
            else if (failure.status !== 0) {
                setDisk(undefined)
                setError(failure.message)
            }
        }
    }

    const write = async (): Promise<boolean> => {
        const now = content()
        if (!now || hasChanged()) return false
        if (!isUnsaved() && disk() !== "gone") return true
        try {
            const input = { path: path(), text: stringOf(now), hash: base().hash } satisfies Save
            const { hash } = await request<Saved>("PUT", "/api/file", input, limit(isLarge()))
            batch(() => {
                setBase({ hash, content: now })
                setDisk(undefined)
                setCompared(undefined)
                setError(undefined)
                setUnanswered(false)
                mark()
            })
        } catch (failure) {
            if (!(failure instanceof RequestError)) throw failure
            setUnanswered(failure.status === 0)
            if (failure.status === 409) await read()
            else if (failure.status !== 0) setError(failure.message)
        }
        // The user can have typed on in the meantime.
        return !isUnsaved()
    }

    const hasChanged = () => disk() !== undefined && disk() !== "gone"

    let last: Promise<unknown> = Promise.resolve()
    /** What was read before a save must not arrive after it. */
    const inOrder = <Result>(work: () => Promise<Result>): Promise<Result> => {
        const next = last.then(work)
        last = next.catch(() => {})
        return next
    }

    /** Another version with its lines as this document has them, so they can be taken over and saved as they are. */
    const linesOf = (version: string): Text => {
        const now = content()
        const { text, mark } = contentOf(version)
        if (now?.separator === "\r\n") return Text.of(version.slice(mark.length).split(/\r?\n/))
        return now?.keepsReturns ? contentOf(version, "\n").text : text
    }

    /** Does something with the version on disk, which may have to be read first. Without it, the text of the user stays. */
    const withDisk = async (use: () => void) => {
        if (disk() === "unread") {
            await inOrder(() => read(true))
            if (disk() === "unread" || disk() === "gone") return
        }
        use()
    }
    const canCompare = () => {
        const other = disk()
        const lengths = [content(), typeof other === "object" ? other.content : undefined].map((found) => found?.text.length ?? 0)
        return Math.max(...lengths) <= MAX_COMPARED
    }

    let waiting: Promise<boolean> | undefined

    return {
        path,
        /** Undefined until the file was read, and when it cannot be shown. */
        text: () => content()?.text,
        isUnsaved,
        linesOf,
        /** Changes when `linesOf` gives another result. */
        lineEnds: () => `${content()?.separator} ${content()?.keepsReturns}`,
        /** Why the last request has failed. */
        error: () => error() ?? (isUnanswered() ? "The file was not saved, because there was no connection." : undefined),
        question,
        /** Whether the text is too large for a language server. */
        isTooLarge,
        isGone: () => disk() === "gone",
        /** Whether the file has another version than the one from which the unsaved text comes. It is saved only after `compare`. */
        hasChanged,
        /** What the user compares the text with. */
        compared,
        /** Whether the unsaved text is still there after a reload. */
        isKept,

        /** How the last change goes into the history of a view that follows it. A version from disk is a step of its own. */
        step: () => step,

        edit(text: Text, next: Step = "full") {
            const now = content()
            if (!now || text === now.text) return
            // A view that only follows gives the same text back.
            if (!text.eq(now.text)) step = next
            setContent({ ...now, text })
            mark()
        },
        /** Returns whether everything is on disk now. */
        save() {
            waiting ??= inOrder(() => {
                waiting = undefined
                return write()
            })
            return waiting
        },
        /** Reads the file again. */
        refresh: () => inOrder(() => read()),
        canCompare,
        /** Shows the user what has changed on disk, so the next save may overwrite it. With a large text, the user can only choose that. */
        compare() {
            const isShown = canCompare()
            return withDisk(() => {
                const version = disk()
                // How large the other one is can be new to the user.
                if (typeof version !== "object" || isShown !== canCompare()) return
                batch(() => {
                    setBase(version)
                    setDisk(undefined)
                    setCompared(isShown ? linesOf(stringOf(version.content)) : undefined)
                    mark()
                })
            })
        },
        /** Takes the version on disk instead of the unsaved text. */
        load: () =>
            withDisk(() => {
                const [{ hash, content }, version] = [base(), disk()]
                if (typeof version === "object") take(version)
                else if (content) take({ hash, content })
            }),
        store,
        rename(to: string) {
            forgetDraft(path())
            setPath(to)
            mark()
            store()
        },
        drop() {
            isDropped = true
            clearTimeout(timer)
            forgetDraft(path())
        },
    }
}

const limit = (isLarge: boolean) => ({ signal: AbortSignal.timeout(isLarge ? MAX_WAIT_LARGE : MAX_WAIT) })

const [documents, setDocuments] = createSignal<Document[]>([])

export { documents }

/** The document at a path, when it is open. */
export const documentOf = (path: string) => documents().find((document) => document.path() === path)

/** The document at a path, which has to belong to a tab. It is read when nothing has shown it yet. */
export function documentAt(path: string): Document {
    return untrack(() => {
        const open = documentOf(path)
        if (open) return open
        const document = createDocument(path)
        setDocuments([...documents(), document])
        document.refresh()
        return document
    })
}

/** Saves the file of the selected tab. */
export async function saveSelected() {
    const tab = selectedTab()
    // A picture shows no text, and neither does a diff of a file that is gone, so saving must not bring that back.
    const hasText = tab && (hasUnsavedText(tab) || (tab.kind === "file" && !showsMedia(tab)))
    if (hasText && !(await documentAt(tab.path).save())) showText(tab)
}

/** Follows a file or a folder to its new name. What has a tab there already stays behind, because both can have unsaved text. */
export function moveDocuments(from: string, to: string) {
    const isTaken = (path: string) => unsaved().has(path) || tabs().some((tab) => tab.path === path && isEditable(tab))
    batch(() => {
        const moved = tabs().filter((tab) => isEditable(tab) && isWithin(tab.path, from))
        for (const path of new Set(moved.map((tab) => tab.path))) {
            const target = to + path.slice(from.length)
            if (isTaken(target)) continue
            // A draft that nobody has looked at since the page was loaded is opened for this.
            if (unsaved().has(path)) documentAt(path)
            documentOf(path)?.rename(target)
            // The file and its diff can both have a tab, and each group its own ones.
            for (const tab of moved.filter((tab) => tab.path === path)) movePlace(tab, renameTab(tab, target))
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
    // The user has answered the question of a large file.
    createEffect(() => {
        for (const document of documents()) if (document.question() && isAllowed(document.path())) document.refresh()
    })
    // The next click on a file would close the tab of the preview.
    createEffect(() => {
        for (const { id, preview } of groups()) if (preview && hasUnsavedText(preview)) keepTab(preview, id)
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
