import Replace from "lucide-solid/icons/replace"
import ReplaceAll from "lucide-solid/icons/replace-all"
import { createEffect, createMemo, createSignal, on, onCleanup, Show } from "solid-js"
import { Button } from "./button.tsx"
import { Dialog } from "./dialog.tsx"
import { Fields } from "./fields.tsx"
import { setWanted, wanted } from "./panes.ts"
import { folderOf, nameIn } from "./paths.ts"
import { Rows } from "./rows.tsx"
import { RequestError, request, requestLines } from "./server.ts"
import { focusTab, openTab, previewTab, type Tab } from "./tabs.ts"
import type { Chosen } from "./types/Chosen.ts"
import type { Found } from "./types/Found.ts"
import type { FoundFile } from "./types/FoundFile.ts"
import type { Match } from "./types/Match.ts"
import type { Query } from "./types/Query.ts"
import type { Replaced } from "./types/Replaced.ts"
import { unsaved } from "./unsaved.ts"

/** How long the user has to stop typing before the search starts, in milliseconds. */
const PAUSE = 200

/** What a search has found until now. */
interface List {
    query: Query
    files: FoundFile[]
    hasMore: boolean
    notSearched: string[]
}

/** A file, or one of its matches below it. */
interface Row {
    file: FoundFile
    match?: Match
}

/** The selected text of an editor, when it is a part of one line. */
function selectedText(): string {
    const text = document.activeElement?.closest(".cm-content") ? String(getSelection()) : ""
    return text.includes("\n") ? "" : text
}

const count = (number: number, one: string, many: string) => `${number.toLocaleString()} ${number === 1 ? one : many}`

/** Searches in all files of the project and replaces what the list shows. */
export default function SearchView() {
    let field!: HTMLInputElement
    let show!: (index: number, takesFocus: boolean) => void
    const [query, setQuery] = createSignal<Query>({ text: "", isCaseSensitive: false, isWholeWord: false, isRegex: false })
    const [replacement, setReplacement] = createSignal("")
    const [list, setList] = createSignal<List>()
    const [isSearching, setSearching] = createSignal(false)
    const [isReplacing, setReplacing] = createSignal(false)
    const [isAsking, setAsking] = createSignal(false)
    const [error, setError] = createSignal<string>()
    /** Why files were left out by a replacement. */
    const [leftOut, setLeftOut] = createSignal<string[]>([])
    const [opened, setOpened] = createSignal<Match>()

    const rows = createMemo(
        () => list()?.files.flatMap((file): Row[] => [{ file }, ...file.matches.map((match) => ({ file, match }))]) ?? [],
    )
    const total = createMemo(() => rows().length - (list()?.files.length ?? 0))
    const summary = () => {
        const [found, files] = [list(), count(list()?.files.length ?? 0, "file", "files")]
        if (!found || (total() === 0 && isSearching())) return ""
        if (found.hasMore) return `The first ${count(total(), "match", "matches")} in ${files}`
        return total() === 0 ? "No matches" : `${count(total(), "match", "matches")} in ${files}`
    }

    let running: AbortController | undefined
    let timer: ReturnType<typeof setTimeout> | undefined
    const stop = () => {
        clearTimeout(timer)
        running?.abort()
        setSearching(false)
    }
    const search = async () => {
        stop()
        const asked = query()
        setError(undefined)
        setLeftOut([])
        if (!asked.text) return setList(undefined)

        running = new AbortController()
        const { signal } = running
        setSearching(true)
        // The last list stays until there is something new.
        let next: List = { query: asked, files: [], hasMore: false, notSearched: [] }
        try {
            for await (const found of requestLines<Found>("/api/search", { ...asked }, signal)) {
                if (signal.aborted) return
                if (next.files.length === 0) show(0, false)
                const end = found.find((one) => one.type === "end")
                next = { ...next, files: [...next.files, ...found.filter((one) => one.type === "file")], ...end }
                setList(next)
            }
        } catch (problem) {
            if (signal.aborted) return
            setList(undefined)
            // Without a connection, the page says so itself.
            if (problem instanceof RequestError && problem.status !== 0) setError(problem.message)
        }
        setSearching(false)
    }
    createEffect(
        on(
            query,
            () => {
                stop()
                timer = setTimeout(search, PAUSE)
            },
            { defer: true },
        ),
    )
    onCleanup(stop)
    createEffect(() => {
        if (wanted() !== "search") return
        const text = selectedText()
        setWanted(undefined)
        if (text) setQuery({ ...query(), text, isRegex: false })
        field.focus()
        field.select()
    })

    /** Only a complete list for what the fields say can be replaced, so nothing else gets below the pointer in the meantime. */
    const canReplace = () => total() > 0 && list()?.query === query() && !isSearching() && !isReplacing()
    const replace = async (chosen: Row[]) => {
        const now = list()
        if (!now || !canReplace()) return
        const isOpen = ({ file }: Row) => unsaved().has(file.path)
        const choose = ({ file: { path, hash, matches }, match }: Row): Chosen => {
            return { path, hash, starts: (match ? [match] : matches).map(({ start }) => start) }
        }
        const files = chosen.filter((row) => !isOpen(row)).map(choose)
        setReplacing(true)
        setError(undefined)
        setLeftOut(chosen.filter(isOpen).map(({ file }) => `${file.path} has unsaved text.`))
        try {
            const replaced = await request<Replaced>("POST", "/api/replace", { query: now.query, replacement: replacement(), files })
            const changed = new Map(replaced.files.map((file) => [file.path, file]))
            const left = now.files.map((file) => changed.get(file.path) ?? file).filter((file) => file.matches.length > 0)
            setLeftOut([...leftOut(), ...replaced.problems])
            if (list() !== now) return
            setList({ ...now, files: left })
            // There was no room for the others until now.
            if (left.length === 0 && now.hasMore) search()
        } catch (problem) {
            setError((problem as Error).message)
        } finally {
            setReplacing(false)
        }
    }

    const open = ({ file, match = file.matches[0] }: Row, isPreview: boolean) => {
        const tab: Tab = { kind: "file", path: file.path }
        setOpened(match)
        if (isPreview) return previewTab(tab, match)
        openTab(tab)
        focusTab(tab, match)
    }
    const Entry = (own: { row: Row }) => (
        <>
            <button
                type="button"
                class="name"
                classList={{ match: !!own.row.match }}
                aria-pressed={own.row.match && own.row.match === opened()}
                title={own.row.match ? undefined : own.row.file.path}
                // The keyboard makes a click without a count.
                onClick={(event) => open(own.row, event.detail > 0)}
                onDblClick={() => open(own.row, false)}
            >
                <Show
                    when={own.row.match}
                    fallback={
                        <>
                            {nameIn(own.row.file.path)} <span class="folder">{folderOf(own.row.file.path)}</span>
                        </>
                    }
                >
                    {(match) => (
                        <>
                            {match().before}
                            <mark>{match().text}</mark>
                            {match().after}
                        </>
                    )}
                </Show>
            </button>
            <span class="actions">
                <Button
                    name={own.row.match ? "Replace" : "Replace in this file"}
                    icon={own.row.match ? Replace : ReplaceAll}
                    size={14}
                    isOff={!canReplace()}
                    press={() => replace([own.row])}
                />
            </span>
            <Show when={!own.row.match}>
                <span class="letter">{own.row.file.matches.length}</span>
            </Show>
        </>
    )

    return (
        <div class="search">
            <Fields
                query={query()}
                setQuery={setQuery}
                replacement={replacement()}
                setReplacement={setReplacement}
                replaceButtons={
                    <Button name="Replace all" icon={ReplaceAll} size={16} isOff={!canReplace()} press={() => setAsking(true)} />
                }
                onReady={(ready) => (field = ready)}
                press={(event, isReplacement) => event.key === "Enter" && event.target === field && !isReplacement && search()}
            />
            <Show when={error()}>
                <div class="problem">✗ {error()}</div>
            </Show>
            <Show when={leftOut().length > 0}>
                <div class="problem warning">
                    ■ Not replaced:{"\n"}
                    {leftOut().join("\n")}
                </div>
            </Show>
            <Show when={summary()}>
                <p class="note">
                    {summary()}
                    {isSearching() || isReplacing() ? " ●" : ""}
                </p>
            </Show>
            <Show when={list()?.notSearched.length}>
                <p class="note one-line" title={list()?.notSearched.join("\n")}>
                    Too large or not readable: {list()?.notSearched.join(", ")}
                </p>
            </Show>
            <Rows rows={rows()} onReady={(ready) => (show = ready)}>
                {(row) => <Entry row={row()} />}
            </Rows>
            <Show when={isAsking()}>
                <Dialog
                    question={`Replace ${count(total(), "match", "matches")} in ${count(list()?.files.length ?? 0, "file", "files")}?`}
                    choices={[
                        {
                            name: "Replace",
                            run: () => {
                                setAsking(false)
                                replace(list()?.files.map((file) => ({ file })) ?? [])
                            },
                        },
                    ]}
                    cancel={() => setAsking(false)}
                />
            </Show>
        </div>
    )
}
