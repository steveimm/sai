import Check from "lucide-solid/icons/check"
import Minus from "lucide-solid/icons/minus"
import Plus from "lucide-solid/icons/plus"
import Undo2 from "lucide-solid/icons/undo-2"
import { type Component, createEffect, createMemo, createResource, createSignal, Index, Show } from "solid-js"
import { FileIcon } from "./file-icon.tsx"
import { nameOf } from "./keys.ts"
import { setWanted, showsView, wanted } from "./panes.ts"
import { Problem } from "./problem.tsx"
import { remembered } from "./remembered.ts"
import { Rows } from "./rows.tsx"
import { git, project, RequestError, request } from "./server.ts"
import { ignoreRepeated, Small } from "./small.tsx"
import { goTo, isSame, previewTab, selectedTab, type Tab } from "./tabs.ts"
import type { Change } from "./types/Change.ts"
import type { Changes } from "./types/Changes.ts"
import type { Commit } from "./types/Commit.ts"
import type { Hidden } from "./types/Hidden.ts"
import type { Undone } from "./types/Undone.ts"

/** The letters of VS Code. */
const LETTERS: Record<string, { name: string; color?: string }> = {
    M: { name: "Modified" },
    T: { name: "Another type of file" },
    R: { name: "Renamed" },
    C: { name: "Copied" },
    A: { name: "Added", color: "green" },
    U: { name: "Untracked", color: "green" },
    D: { name: "Deleted", color: "red" },
    "!": { name: "Conflict", color: "red" },
}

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
        return error instanceof RequestError && error.status === 0 && value ? value : { problem: (error as Error).message }
    }
}

/** What a list says above its files, or one of these files. */
type Row = { staged: boolean; files: Change[] } | { staged: boolean; file: Change }

function rowsOf(staged: boolean, files: Change[] = []): Row[] {
    return files.length > 0 ? [{ staged, files }, ...files.map((file) => ({ staged, file }))] : []
}

export default function ChangesView() {
    let view!: HTMLDivElement
    let field: HTMLTextAreaElement | undefined
    const [loaded] = createResource(() => showsView("changes") && git() !== undefined && { git: git() }, load)
    const changes = () => loaded.latest?.changes
    const rows = createMemo(() => [...rowsOf(true, changes()?.staged), ...rowsOf(false, changes()?.changed)])
    const [message, setMessage] = remembered(`message ${project()?.folder}`, "", (stored) => typeof stored === "string")
    const [problem, setProblem] = createSignal<string>()
    const [running, setRunning] = createSignal<"commit" | "push" | "pull" | "accept" | "init">()
    /** Without a repository, no button gets the focus, because enter would accept what nobody has looked at. */
    const focus = () => (changes()?.hidden ? view : field)?.focus()

    createEffect(() => {
        if (wanted() !== "changes" || !changes()) return
        setWanted(undefined)
        focus()
    })

    const closeProblem = () => {
        setProblem(undefined)
        focus()
    }
    /** Undefined when it has failed. */
    const act = async <Output,>(name: string, input = {}): Promise<Output | undefined> => {
        setProblem(undefined)
        try {
            return await request<Output>("POST", `/api/changes/${name}`, input)
        } catch (error) {
            setProblem((error as Error).message)
        }
    }
    const canCommit = () => !running() && message().trim() !== "" && (changes()?.staged.length || changes()?.isMerging)
    const commit = async () => {
        if (!canCommit()) return
        const sent = message()
        setRunning("commit")
        const isDone = (await act("commit", { message: sent })) !== undefined
        setRunning(undefined)
        if (isDone && message() === sent) setMessage("")
    }
    const run = async (name: "push" | "pull" | "accept" | "init", input = {}) => {
        setRunning(name)
        await act(name, input)
        setRunning(undefined)
    }
    /** All others change at once what is staged. The network can hang. */
    const isBusy = () => running() !== undefined && running() !== "push" && running() !== "pull"
    const undo = async (id: string) => {
        const undone = await act<Undone>("undo", { id })
        if (!undone) return
        setMessage([message(), undone.message].filter((text) => text.trim() !== "").join("\n\n"))
        focus()
    }

    const Actions = (own: { staged: boolean; files: Change[]; all?: string }) => {
        /** Before the first commit, a new file has no earlier state, and the server does not delete it. */
        const discarded = () => {
            const isEmpty = changes()?.commits.length === 0 && !changes()?.hidden
            return isEmpty ? own.files.filter(({ letter }) => !"UARC".includes(letter)) : own.files
        }
        const button = (name: string, icon: Component<{ size: number }>, on: () => Change[] = () => own.files) => (
            <Small
                name={name + (own.all ?? "")}
                icon={icon}
                on={on()}
                since={loaded.latest?.since}
                isOff={isBusy()}
                press={(files) => act(name.toLowerCase(), { files })}
            />
        )
        return (
            <span class="actions">
                <Show
                    when={own.staged}
                    fallback={
                        <>
                            <Show when={discarded().length > 0}>{button("Discard", Undo2, discarded)}</Show>
                            <Show when={changes()?.hidden} fallback={button("Stage", Plus)}>
                                {/* That of all files is above the list. */}
                                {!own.all && button("Accept", Check)}
                            </Show>
                        </>
                    }
                >
                    {button("Unstage", Minus)}
                </Show>
            </span>
        )
    }
    const File = (own: { staged: boolean; file: Change }) => {
        const tab = (): Tab => ({ kind: "diff", path: own.file.path, staged: own.staged })
        const slash = () => own.file.path.lastIndexOf("/")
        const letter = () => LETTERS[own.file.letter]
        return (
            <>
                <button
                    type="button"
                    class="name"
                    aria-pressed={isSame(tab(), selectedTab())}
                    title={own.file.oldPath ? `${own.file.oldPath} → ${own.file.path}` : own.file.path}
                    onClick={() => previewTab(tab())}
                    onDblClick={() => goTo(tab())}
                >
                    <FileIcon path={own.file.path} />
                    {own.file.path.slice(slash() + 1)} <span class="folder">{own.file.path.slice(0, Math.max(0, slash()))}</span>
                </button>
                <Actions staged={own.staged} files={[own.file]} />
                <span class="letter" title={letter()?.name} style={{ color: letter()?.color && `var(--${letter()?.color})` }}>
                    {own.file.letter}
                </span>
            </>
        )
    }
    const Title = (own: { staged: boolean; files: Change[] }) => (
        <>
            <b class="name">{own.staged ? "Staged" : "Changes"}</b>
            <Actions {...own} all=" all" />
            <span class="letter">{own.files.length}</span>
        </>
    )
    const Latest = (own: { commit: Commit; canUndo: boolean }) => (
        <div class="row" title={`${own.commit.subject}\n${own.commit.author} · ${new Date(own.commit.time * 1000).toLocaleString()}`}>
            <span class="name">{own.commit.subject}</span>
            <Show when={own.canUndo}>
                <span class="actions">
                    <Small
                        name="Undo"
                        icon={Undo2}
                        on={[own.commit]}
                        since={loaded.latest?.since}
                        isOff={isBusy()}
                        press={([{ id }]) => undo(id)}
                    />
                </span>
            </Show>
            <span class="letter" title={own.commit.isPushed ? undefined : "Not pushed"}>
                {own.commit.isPushed ? "" : "○"}
            </span>
        </div>
    )

    const Own = (own: { changes: Changes }) => (
        <div class="commit">
            <textarea
                ref={field}
                aria-label="Message"
                placeholder="Message"
                value={message()}
                onInput={(event) => setMessage(event.currentTarget.value)}
                onKeyDown={(event) => nameOf(event) === "ctrl+enter" && !event.repeat && commit()}
            />
            <button type="button" class="action" disabled={!canCommit()} title="ctrl+enter" onClick={commit}>
                {running() === "commit" ? "● " : ""}Commit
            </button>
            <Show when={own.changes.hasRemote && own.changes.branch}>
                <button type="button" class="action" disabled={!!running() || own.changes.ahead === 0} onClick={() => run("push")}>
                    {running() === "push" ? "● " : ""}Push {own.changes.ahead || ""}
                </button>
                <button
                    type="button"
                    class="action"
                    title={own.changes.upstream ?? undefined}
                    disabled={!!running() || !own.changes.upstream}
                    onClick={() => run("pull")}
                >
                    {running() === "pull" ? "● " : ""}Pull {own.changes.behind || ""}
                </button>
            </Show>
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
        <div class="changes" tabIndex={-1} ref={view} onKeyDown={ignoreRepeated}>
            <Show when={loaded.latest?.problem}>{(problem) => <p class="note">{problem()}</p>}</Show>
            <Show when={changes()}>
                {(changes) => (
                    <>
                        <Show when={changes().hidden} fallback={<Own changes={changes()} />}>
                            {(hidden) => <Without hidden={hidden()} files={changes().changed} />}
                        </Show>
                        <Show when={changes().isIgnored}>
                            <p class="note">The repository above ignores this folder, so new files are not shown.</p>
                        </Show>
                        <Show when={problem()}>
                            {/* A hook can say a lot before it names the reason. */}
                            {(problem) => <Problem text={problem()} showsEnd close={closeProblem} />}
                        </Show>
                        <Rows rows={rows()}>
                            {(row) => {
                                const file = () => (row() as { file?: Change }).file
                                return (
                                    <Show when={file()} fallback={<Title {...(row() as { staged: boolean; files: Change[] })} />}>
                                        {(file) => <File staged={row().staged} file={file()} />}
                                    </Show>
                                )
                            }}
                        </Rows>
                        <Show when={!changes().hidden}>
                            <div class="commits">
                                <div class="row">
                                    <b class="name">{changes().branch ?? "No branch"}</b>
                                </div>
                                <Index each={changes().commits}>
                                    {(commit, index) => <Latest commit={commit()} canUndo={index === 0} />}
                                </Index>
                            </div>
                        </Show>
                    </>
                )}
            </Show>
        </div>
    )
}
