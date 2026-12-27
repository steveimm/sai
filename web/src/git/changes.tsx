import Check from "lucide-solid/icons/check"
import Minus from "lucide-solid/icons/minus"
import Plus from "lucide-solid/icons/plus"
import Undo2 from "lucide-solid/icons/undo-2"
import { type Component, createEffect, createMemo, createResource, createSignal, Show } from "solid-js"
import { partsOf, rowsOfPaths, type TreeItem } from "../files/tree.ts"
import { TreeRow } from "../files/tree-row.tsx"
import { Border } from "../page/border.tsx"
import { mayTakeFocus } from "../page/focus.ts"
import { nameOf } from "../page/keys.ts"
import { setWanted, showsView, sizes, wanted } from "../page/panes.ts"
import { goTo, isSame, previewTab, selectedTab, type Tab } from "../page/tabs.ts"
import { createAttempt } from "../parts/attempt.ts"
import { createPress } from "../parts/press.ts"
import { Problem } from "../parts/problem.tsx"
import { Rows, type ShowRow } from "../parts/rows.tsx"
import { ignoreRepeated, Small } from "../parts/small.tsx"
import { parentsOf } from "../paths.ts"
import { remembered } from "../remembered.ts"
import { git, isOffline, project, request } from "../server.ts"
import type { Change } from "../types/Change.ts"
import type { Changes } from "../types/Changes.ts"
import type { Hidden } from "../types/Hidden.ts"
import type { Undone } from "../types/Undone.ts"
import { Commits } from "./commits.tsx"
import { Letter } from "./letter.tsx"
import { nextOf } from "./next.ts"
import { exchange, problem as exchangeProblem, exchanging, setProblem as setExchangeProblem } from "./remote.ts"

interface Loaded {
    changes?: Changes
    /** When the changes have arrived. */
    since?: number
    problem?: string
}

async function load(_: unknown, { value }: { value: Loaded | undefined }): Promise<Loaded> {
    try {
        return { changes: await request<Changes>("GET", "/api/changes"), since: performance.now() }
    } catch (error) {
        // Without a connection, the last state stays.
        return isOffline(error) && value ? value : { problem: (error as Error).message }
    }
}

/** What stands above a tree, or one of its files and folders, with the changes on which its buttons act. */
interface Row {
    staged: boolean
    item?: TreeItem
    changes: Change[]
}

/** A file and a folder can have the same path, and both trees too. */
const keyOf = ({ staged, item }: Row) => [staged, item?.isFolder, item?.path].join(" ")

function rowsOf(staged: boolean, changes: Change[] = [], closed: string[]): Row[] {
    if (changes.length === 0) return []
    /** The changes at each path and in each folder. Two files can have the same path here when their names are not UTF-8. */
    const [files, folders] = [new Map<string, Change[]>(), new Map<string, Change[]>()]
    const put = (place: typeof files, path: string, change: Change) => {
        const known = place.get(path)
        if (known) known.push(change)
        else place.set(path, [change])
    }
    for (const change of changes) {
        put(files, change.path, change)
        for (const folder of parentsOf(change.path)) put(folders, folder, change)
    }
    const items = rowsOfPaths([...files.keys()], closed)
    const row = (item: TreeItem) => ({ staged, item, changes: (item.isFolder ? folders : files).get(item.path) ?? [] })
    return [{ staged, changes }, ...items.map(row)]
}

const isPaths = (stored: Partial<string[]> | null) => Array.isArray(stored) && stored.every((path) => typeof path === "string")

export default function ChangesView() {
    let view!: HTMLDivElement
    let field: HTMLTextAreaElement | undefined
    const [loaded] = createResource(() => showsView("changes") && git() !== undefined && { git: git() }, load)
    const changes = () => loaded.latest?.changes
    /** The folders that the user has closed in each tree. */
    const [closedStaged, setClosedStaged] = remembered<string[]>(`closed staged ${project()?.folder}`, [], isPaths)
    const [closedChanged, setClosedChanged] = remembered<string[]>(`closed changed ${project()?.folder}`, [], isPaths)
    const staged = createMemo(() => rowsOf(true, changes()?.staged, closedStaged()))
    const changed = createMemo(() => rowsOf(false, changes()?.changed, closedChanged()))
    const rows = createMemo(() => [...staged(), ...changed()])
    let show!: ShowRow
    const [message, setMessage] = remembered(`message ${project()?.folder}`, "", (stored) => typeof stored === "string")
    const { attempt, problem, setProblem } = createAttempt()
    /** What changes at once what is staged. */
    const [running, setRunning] = createSignal<"commit" | "accept" | "init">()
    /** Without a repository, no button gets the focus, because enter would accept what nobody has looked at. */
    const focus = () => (changes()?.hidden ? view : field)?.focus()

    createEffect(() => {
        if (wanted() !== "changes" || !changes()) return
        setWanted(undefined)
        focus()
    })

    const closeProblem = () => {
        setProblem(undefined)
        setExchangeProblem(undefined)
        focus()
    }
    /** Undefined when it has failed. */
    const act = <Output,>(name: string, input = {}) => {
        setExchangeProblem(undefined)
        return attempt(() => request<Output>("POST", `/api/changes/${name}`, input))
    }
    const next = createMemo(() => {
        const now = changes()
        return now && nextOf(now)
    })
    const isCommit = () => next()?.step === "commit" || next()?.step === "commit all"
    const canGoOn = () => {
        const now = changes()
        if (!now || running() || exchanging()) return false
        return !isCommit() || (message().trim() !== "" && (now.staged.length > 0 || now.changed.length > 0 || now.isMerging))
    }
    const commit = async (branch: string | null, files?: Change[]) => {
        const sent = message()
        const isDone = (await run("commit", { message: sent, branch, files })) !== undefined
        if (isDone && message() === sent) setMessage("")
    }
    // A click for a commit must not push, also not the second one of a double click.
    const { hold, release } = createPress(
        () => ({ step: next()?.step, branch: changes()?.branch ?? null, changed: changes()?.changed }),
        () => {
            const files = next()?.step === "commit all" ? changes()?.changed.map(({ id }) => id) : []
            return [changes()?.branch, next()?.name, ...(files ?? [])].join(" ")
        },
    )
    const goOn = () => {
        const { step, branch = null, changed } = release() ?? {}
        if (!step || !canGoOn()) return
        setProblem(undefined)
        if (step === "commit" || step === "commit all") commit(branch, step === "commit all" ? changed : undefined)
        else exchange(step, branch)
    }
    const pressKey = (event: KeyboardEvent) => {
        if (nameOf(event) !== "ctrl+enter" || event.repeat || !isCommit()) return
        // The button can still stand for an earlier press, which the user has not finished.
        hold()
        goOn()
    }
    const run = async (name: "commit" | "accept" | "init", input = {}) => {
        setRunning(name)
        const result = await act(name, input)
        setRunning(undefined)
        return result
    }
    const undo = async (id: string) => {
        const undone = await act<Undone>("undo", { id })
        if (!undone) return
        setMessage([message(), undone.message].filter((text) => text.trim() !== "").join("\n\n"))
        if (mayTakeFocus(".changes")) focus()
    }

    const Actions = (own: { row: Row }) => {
        /** Before the first commit, a new file has no earlier state, and the server does not delete it. */
        const discarded = () => {
            const isEmpty = changes()?.commits.length === 0 && !changes()?.hidden
            return isEmpty ? own.row.changes.filter(({ letter }) => !"UARC".includes(letter)) : own.row.changes
        }
        const button = (name: string, icon: Component<{ size: number }>, on: () => Change[] = () => own.row.changes) => (
            <Small
                name={own.row.item ? name : `${name} all`}
                icon={icon}
                on={on()}
                since={loaded.latest?.since}
                isOff={running() !== undefined}
                press={(files) => act(name.toLowerCase(), { files })}
            />
        )
        return (
            <span class="actions">
                <Show
                    when={own.row.staged}
                    fallback={
                        <>
                            <Show when={discarded().length > 0}>{button("Discard", Undo2, discarded)}</Show>
                            <Show when={changes()?.hidden} fallback={button("Stage", Plus)}>
                                {/* That of all files is above the list. */}
                                {own.row.item && button("Accept", Check)}
                            </Show>
                        </>
                    }
                >
                    {button("Unstage", Minus)}
                </Show>
            </span>
        )
    }
    /** What the arrows do in the tree of files, they do here too. */
    const press = (event: KeyboardEvent) => {
        ignoreRepeated(event)
        const place = (event.target as Element).closest<HTMLElement>(".changes > .rows [data-index]")
        const index = Number(place?.dataset.index)
        const row = rows()[index]
        if (!row?.item || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return
        const { isFolder, isOpen, folder } = row.item
        const isParent = (other: Row) => other.staged === row.staged && other.item?.isFolder && other.item.path === folder
        if (event.key === "ArrowRight" && isFolder) isOpen ? show(index + 1, true) : turn(row)
        else if (event.key === "ArrowLeft" && isOpen) turn(row)
        else if (event.key === "ArrowLeft" && folder) show(rows().findIndex(isParent), true)
        else return
        event.preventDefault()
    }
    const turn = ({ staged, item }: Row) => {
        if (!item) return
        const [closed, setClosed] = staged ? [closedStaged(), setClosedStaged] : [closedChanged(), setClosedChanged]
        const parts = partsOf(item)
        setClosed(item.isOpen ? [...closed, item.path] : closed.filter((path) => !parts.includes(path)))
    }
    const Entry = (own: { row: Row; item: TreeItem }) => {
        const tab = (): Tab => ({ kind: "diff", path: own.item.path, staged: own.row.staged })
        const oldPath = () => (own.item.isFolder ? undefined : own.row.changes[0]?.oldPath)
        return (
            <TreeRow
                item={own.item}
                isPressed={isSame(tab(), selectedTab())}
                title={oldPath() ? `${oldPath()} → ${own.item.path}` : undefined}
                onClick={() => (own.item.isFolder ? turn(own.row) : previewTab(tab()))}
                onDblClick={() => !own.item.isFolder && goTo(tab())}
            >
                <Actions row={own.row} />
                <Show when={!own.item.isFolder} fallback={<span class="letter" />}>
                    <Letter letter={own.row.changes[0]?.letter ?? ""} />
                </Show>
            </TreeRow>
        )
    }
    const Title = (own: { row: Row }) => (
        <>
            <b class="name">{own.row.staged ? "Staged" : "Changes"}</b>
            <Actions row={own.row} />
            <span class="letter">{own.row.changes.length}</span>
        </>
    )

    const Own = () => (
        <div class="commit">
            <textarea
                ref={field}
                aria-label="Message"
                placeholder="Message"
                value={message()}
                onInput={(event) => setMessage(event.currentTarget.value)}
                onKeyDown={pressKey}
            />
            <button
                type="button"
                class="action wide"
                disabled={!canGoOn()}
                title={isCommit() ? "ctrl+enter" : undefined}
                onPointerDown={hold}
                onKeyDown={hold}
                onClick={goOn}
            >
                {running() === "commit" || exchanging() ? "● " : ""}
                {next()?.name}
            </button>
        </div>
    )
    /** In place of the message, for a folder without a repository. */
    const Without = (own: { hidden: Hidden; files: Change[] }) => {
        const note = () => {
            const { hidden } = own
            if (hidden.type === "preparing") return "● Reading the files for the first time"
            if (hidden.type === "failed") return hidden.problem
            if (hidden.limit) return `The files of this folder are large, so changes are shown only in those up to ${hidden.limit}.`
        }
        return (
            <>
                <div class="commit">
                    <button
                        type="button"
                        class="action"
                        disabled={!!running() || own.files.length === 0}
                        title="Show only what changes after this"
                        onClick={() => run("accept", { files: own.files })}
                    >
                        {running() === "accept" ? "● " : ""}Accept all
                    </button>
                    <button type="button" class="action" disabled={!!running()} title="git init" onClick={() => run("init")}>
                        {running() === "init" ? "● " : ""}Create repository
                    </button>
                </div>
                <Show when={note()}>
                    <p class="note">{note()}</p>
                </Show>
            </>
        )
    }

    return (
        // biome-ignore lint/a11y/noStaticElementInteractions: it only looks at the keys of its buttons
        <div class="changes" tabIndex={-1} ref={view} onKeyDown={press} style={{ "--commits": `${sizes().commits}px` }}>
            <Show when={loaded.latest?.problem}>{(problem) => <p class="note">{problem()}</p>}</Show>
            <Show when={changes()}>
                {(changes) => (
                    <>
                        <Show when={changes().hidden} fallback={<Own />}>
                            {(hidden) => <Without hidden={hidden()} files={changes().changed} />}
                        </Show>
                        <Show when={changes().isIgnored}>
                            <p class="note">The repository above ignores this folder, so new files are not shown.</p>
                        </Show>
                        {/* A hook can say a lot before it names the reason. */}
                        <Problem text={exchangeProblem() ?? problem()} showsEnd close={closeProblem} />
                        <Rows rows={rows()} keyOf={keyOf} onReady={(ready) => (show = ready)}>
                            {(row) => (
                                <Show when={row().item} fallback={<Title row={row()} />}>
                                    {(item) => <Entry row={row()} item={item()} />}
                                </Show>
                            )}
                        </Rows>
                        <Show when={!changes().hidden}>
                            <Border pane="commits" isShown />
                            <Commits changes={changes()} since={loaded.latest?.since} isBusy={running() !== undefined} undo={undo} />
                        </Show>
                    </>
                )}
            </Show>
        </div>
    )
}
