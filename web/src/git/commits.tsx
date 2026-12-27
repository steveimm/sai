import Undo2 from "lucide-solid/icons/undo-2"
import { createEffect, createMemo, createSignal, Match, on, onMount, Switch } from "solid-js"
import { goTo, isSame, previewTab, selectedTab, type Tab } from "../page/tabs.ts"
import { FileName } from "../parts/found.tsx"
import { Rows, type ShowRow } from "../parts/rows.tsx"
import { Small } from "../parts/small.tsx"
import { isOffline, request } from "../server.ts"
import type { Changes } from "../types/Changes.ts"
import type { Commit } from "../types/Commit.ts"
import type { CommitFile } from "../types/CommitFile.ts"
import type { More } from "../types/More.ts"
import { Letter } from "./letter.tsx"

/** What is below an open commit: its files, or why there are none. */
interface Content {
    files: CommitFile[]
    note?: string
}

/** A commit, one of its files, what is said in place of them, or the end of the list, which asks for more. */
type Row = { commit: Commit; file?: CommitFile; note?: string } | { commit?: undefined; length: number }

const keyOf = (row: Row) => (row.commit ? [row.commit.id, row.file?.path ?? row.note ?? ""].join(" ") : `more ${row.length}`)

/** The commits of the branch. Each one opens to its files, and more of them come at the end of the list. */
export function Commits(props: { changes: Changes; since?: number; isBusy: boolean; undo: (id: string) => void }) {
    const [later, setLater] = createSignal<Commit[]>([])
    const [isWhole, setWhole] = createSignal(false)
    const [open, setOpen] = createSignal<ReadonlySet<string>>(new Set())
    const [contents, setContents] = createSignal<ReadonlyMap<string, Content>>(new Map())
    let show!: ShowRow

    const commits = createMemo(() => {
        const first = props.changes.commits
        const known = new Set(first.map(({ id }) => id))
        return [...first, ...later().filter(({ id }) => !known.has(id))]
    })
    const rows = createMemo((): Row[] => {
        const found = commits().flatMap((commit): Row[] => {
            const content = open().has(commit.id) ? contents().get(commit.id) : undefined
            const files = content?.files.map((file) => ({ commit, file })) ?? []
            return [{ commit }, ...files, ...(content?.note ? [{ commit, note: content.note }] : [])]
        })
        return isWhole() || found.length === 0 ? found : [...found, { length: commits().length }]
    })

    /** Another commit at the start, or a push, makes another list, whose other parts are read again. */
    const start = createMemo(() => [props.changes.commits[0]?.id, props.changes.upstream, props.changes.ahead].join(" "))
    /** Goes on behind the ones that are known, until there are so many. */
    const read = async (known: Commit[], count: number) => {
        const [from, started] = [props.changes.commits[0]?.id, start()]
        const found = [...known]
        const skipped = props.changes.commits.length
        let isEnd = !from
        while (!isEnd && found.length < count) {
            const skip = skipped + found.length
            const next = await request<Commit[]>("GET", "/api/commits", { from, skip } satisfies More).catch(() => undefined)
            // The next news of git asks again.
            if (!next || start() !== started) return
            found.push(...next)
            isEnd = next.length === 0
        }
        setLater(found)
        setWhole(isEnd)
    }
    createEffect(
        on(
            start,
            () => {
                setWhole(false)
                if (later().length > 0) read([], later().length)
            },
            { defer: true },
        ),
    )

    const load = async (id: string) => {
        if (contents().get(id)?.files.length) return
        let content: Content
        try {
            const files = await request<CommitFile[]>("GET", "/api/commits/files", { id })
            content = { files, note: files.length === 0 ? "No files in this folder" : undefined }
        } catch (error) {
            // Without a connection, the page says so itself.
            if (isOffline(error)) return
            content = { files: [], note: (error as Error).message }
        }
        setContents(new Map(contents()).set(id, content))
    }
    const turn = (id: string) => {
        const next = new Set(open())
        if (!next.delete(id)) {
            next.add(id)
            load(id)
        }
        setOpen(next)
    }

    const press = (event: KeyboardEvent) => {
        if (event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return
        const place = (event.target as Element).closest<HTMLElement>("[data-index]")
        const [index, row] = [Number(place?.dataset.index), rows()[Number(place?.dataset.index)]]
        if (!row?.commit) return
        const isOpen = open().has(row.commit.id)
        const isCommit = !row.file && !row.note
        if (event.key === "ArrowRight" && isCommit) isOpen ? show(index + 1, true) : turn(row.commit.id)
        else if (event.key === "ArrowLeft" && isOpen) {
            if (isCommit) turn(row.commit.id)
            else
                show(
                    rows().findIndex((other) => keyOf(other) === keyOf({ commit: row.commit })),
                    true,
                )
        } else return
        event.preventDefault()
    }

    const Subject = (own: { commit: Commit }) => (
        <>
            <button
                type="button"
                class="name"
                aria-expanded={open().has(own.commit.id)}
                title={`${own.commit.subject}\n${own.commit.author} · ${new Date(own.commit.time * 1000).toLocaleString()}`}
                onClick={() => turn(own.commit.id)}
            >
                {own.commit.subject} <span class="folder">{own.commit.author}</span>
            </button>
            <span class="actions">
                {own.commit.id === props.changes.commits[0]?.id && (
                    <Small
                        name="Undo"
                        icon={Undo2}
                        on={[own.commit]}
                        since={props.since}
                        isOff={props.isBusy}
                        press={([{ id }]) => props.undo(id)}
                    />
                )}
            </span>
            <span class="letter" title={own.commit.isPushed ? undefined : "Not pushed"}>
                {own.commit.isPushed ? "" : "○"}
            </span>
        </>
    )
    const File = (own: { id: string; file: CommitFile }) => {
        const tab = (): Tab => ({ kind: "commit", id: own.id, path: own.file.path })
        return (
            <>
                <button
                    type="button"
                    class="name of-commit"
                    aria-pressed={isSame(tab(), selectedTab())}
                    title={own.file.oldPath ? `${own.file.oldPath} → ${own.file.path}` : own.file.path}
                    // The keyboard makes a click without a count.
                    onClick={(event) => (event.detail > 0 ? previewTab(tab()) : goTo(tab()))}
                    onDblClick={() => goTo(tab())}
                >
                    <FileName path={own.file.path} />
                </button>
                <Letter letter={own.file.letter} />
            </>
        )
    }
    const End = () => {
        onMount(() => read(later(), later().length + 1))
        return undefined
    }

    return (
        // biome-ignore lint/a11y/noStaticElementInteractions: the buttons in the rows have the focus
        <div class="commits" onKeyDown={press}>
            <Rows rows={rows()} keyOf={keyOf} onReady={(ready) => (show = ready)}>
                {(row) => {
                    const at = <Key extends "file" | "note">(key: Key) => row().commit && (row() as Extract<Row, { commit: Commit }>)[key]
                    return (
                        <Switch fallback={<Subject commit={row().commit as Commit} />}>
                            <Match when={!row().commit}>
                                <End />
                            </Match>
                            <Match when={at("file")}>{(file) => <File id={row().commit?.id ?? ""} file={file()} />}</Match>
                            <Match when={at("note")}>{(note) => <span class="name folder of-commit">{note()}</span>}</Match>
                        </Switch>
                    )
                }}
            </Rows>
        </div>
    )
}
