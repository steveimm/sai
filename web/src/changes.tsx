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
    let field!: HTMLTextAreaElement
    const [loaded] = createResource(() => showsView("changes") && git() !== undefined && { git: git() }, load)
    const changes = () => loaded.latest?.changes
    const rows = createMemo(() => [...rowsOf(true, changes()?.staged), ...rowsOf(false, changes()?.changed)])
    const [message, setMessage] = remembered(`message ${project()?.folder}`, "", (stored) => typeof stored === "string")
    const [problem, setProblem] = createSignal<string>()
    const [running, setRunning] = createSignal<"commit" | "push" | "pull">()

    createEffect(() => {
        if (wanted() !== "changes" || !changes()) return
        setWanted(undefined)
        field.focus()
    })

    const closeProblem = () => {
        setProblem(undefined)
        field.focus()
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
    const sync = async (name: "push" | "pull") => {
        setRunning(name)
        await act(name)
        setRunning(undefined)
    }
    /** Both can change what is staged. */
    const isBusy = () => running() === "commit" || running() === "pull"
    const undo = async (id: string) => {
        const undone = await act<Undone>("undo", { id })
        if (!undone) return
        setMessage([message(), undone.message].filter((text) => text.trim() !== "").join("\n\n"))
        field.focus()
    }

    const Actions = (own: { staged: boolean; files: Change[]; all?: string }) => {
        const button = (name: string, icon: Component<{ size: number }>) => (
            <Small
                name={name + (own.all ?? "")}
                icon={icon}
                on={own.files}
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
                            {button("Discard", Undo2)}
                            {button("Stage", Plus)}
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

    return (
        // biome-ignore lint/a11y/noStaticElementInteractions: it only looks at the keys of its buttons
        <div class="changes" onKeyDown={ignoreRepeated}>
            <Show when={loaded.latest?.problem}>{(problem) => <p class="note">{problem()}</p>}</Show>
            <Show when={changes()}>
                {(changes) => (
                    <>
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
                            <Show when={changes().hasRemote && changes().branch}>
                                <button
                                    type="button"
                                    class="action"
                                    disabled={!!running() || changes().ahead === 0}
                                    onClick={() => sync("push")}
                                >
                                    {running() === "push" ? "● " : ""}Push {changes().ahead || ""}
                                </button>
                                <button
                                    type="button"
                                    class="action"
                                    title={changes().upstream ?? undefined}
                                    disabled={!!running() || !changes().upstream}
                                    onClick={() => sync("pull")}
                                >
                                    {running() === "pull" ? "● " : ""}Pull {changes().behind || ""}
                                </button>
                            </Show>
                        </div>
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
                        <div class="commits">
                            <div class="row">
                                <b class="name">{changes().branch ?? "No branch"}</b>
                            </div>
                            <Index each={changes().commits}>{(commit, index) => <Latest commit={commit()} canUndo={index === 0} />}</Index>
                        </div>
                    </>
                )}
            </Show>
        </div>
    )
}
