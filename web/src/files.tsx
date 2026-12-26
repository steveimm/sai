import ChevronDown from "lucide-solid/icons/chevron-down"
import ChevronRight from "lucide-solid/icons/chevron-right"
import { createEffect, createMemo, createSignal, on, onMount, Show } from "solid-js"
import { Dynamic } from "solid-js/web"
import { Dialog } from "./dialog.tsx"
import { FileIcon } from "./file-icon.tsx"
import { type Item, Menu, type Point } from "./menu.tsx"
import { setWanted, showsView, wanted } from "./panes.ts"
import { folderOf, isOutside, isWithin, join, nameIn } from "./paths.ts"
import { remembered } from "./remembered.ts"
import { Rows } from "./rows.tsx"
import { project, RequestError, request, watch } from "./server.ts"
import { closeTab, goTo, previewTab, selectedTab, type Tab, tabs } from "./tabs.ts"
import type { Entry } from "./types/Entry.ts"
import type { Location } from "./types/Location.ts"
import type { NewEntry } from "./types/NewEntry.ts"
import type { Rename } from "./types/Rename.ts"
import { unsaved } from "./unsaved.ts"

/** A name that the user types in its place: a new one in this folder, or another one for `path`. */
interface Naming {
    folder: string
    isFolder: boolean
    path?: string
}

interface Row extends Entry {
    path: string
    depth: number
    isOpen: boolean
    isNamed: boolean
}

const isPaths = (stored: Partial<string[]> | null) => Array.isArray(stored) && stored.every((path) => typeof path === "string")

const isSameList = (one: string[], other: string[]) => one.length === other.length && one.every((path, index) => path === other[index])

/** All folders above a path in the project. */
function parentsOf(path: string): string[] {
    const folder = folderOf(path)
    return folder ? [...parentsOf(folder), folder] : []
}

function NameField(props: { row: Row; finish: (name: string, isLeft: boolean) => void; cancel: () => void }) {
    let field!: HTMLInputElement
    onMount(() => {
        const { name, isFolder } = props.row
        const dot = isFolder ? -1 : name.lastIndexOf(".")
        field.value = name
        field.focus()
        field.setSelectionRange(0, dot > 0 ? dot : name.length)
    })
    const press = (event: KeyboardEvent) => {
        event.stopPropagation()
        if (event.key === "Enter" && !event.isComposing) props.finish(field.value, false)
        else if (event.key === "Escape") props.cancel()
    }
    // Another window can take the focus for a moment.
    const leave = () => document.hasFocus() && props.finish(field.value, true)
    return <input ref={field} aria-label="Name" spellcheck={false} onKeyDown={press} onBlur={leave} />
}

/** The files of the project. A folder is read when it is opened. */
export default function FilesView() {
    const [open, setOpen] = remembered<string[]>(`folders ${project()?.folder}`, [], isPaths)
    const [entries, setEntries] = createSignal<ReadonlyMap<string, Entry[]>>(new Map())
    const [naming, setNaming] = createSignal<Naming>()
    const [menu, setMenu] = createSignal<{ at: Point; items: Item[] }>()
    const [deleting, setDeleting] = createSignal<Row>()
    const [problem, setProblem] = createSignal<string>()

    const rows = createMemo(() => {
        const [isOpen, named, found] = [new Set(open()), naming(), [] as Row[]]
        const add = (folder: string, depth: number, isIgnored: boolean) => {
            if (named && !named.path && named.folder === folder) {
                found.push({ path: "", name: "", depth, isFolder: named.isFolder, isIgnored: false, isOpen: false, isNamed: true })
            }
            for (const entry of entries().get(folder) ?? []) {
                const path = join(folder, entry.name)
                const row = {
                    ...entry,
                    path,
                    depth,
                    isIgnored: isIgnored || entry.isIgnored,
                    isOpen: entry.isFolder && isOpen.has(path),
                    isNamed: named?.path === path,
                }
                found.push(row)
                if (row.isOpen) add(path, depth + 1, row.isIgnored)
            }
        }
        add("", 0, false)
        return found
    })
    const indexOf = (path: string) => rows().findIndex((row) => row.path === path)
    let show!: (index: number, takesFocus: boolean) => void

    const setFolder = (path: string, isOpen: boolean) => {
        setOpen([...open().filter((other) => other !== path), ...(isOpen && path ? [path] : [])])
    }
    const load = async (folder: string) => {
        try {
            const list = await request<Entry[]>("GET", "/api/files", { path: folder } satisfies Location)
            setEntries(new Map(entries()).set(folder, list))
        } catch (error) {
            if (!(error instanceof RequestError)) throw error
            // Without a connection, the page says so itself, and reads each folder again afterwards.
            if (error.status === 0) return
            setFolder(folder, false)
            // The list above it no longer has a folder that is gone.
            if (error.status !== 404) setProblem(error.message)
        }
    }
    const shown = createMemo(
        () => [
            "",
            ...rows()
                .filter((row) => row.isOpen)
                .map((row) => row.path),
        ],
        undefined,
        { equals: isSameList },
    )
    watch(shown, (folders) => folders.forEach(load))
    // The report of a folder that is new here takes up to a second.
    createEffect(on(shown, (now, before) => now.filter((folder) => !before?.includes(folder)).forEach(load)))

    /** The file to which the tree goes as soon as its folders are there. */
    const [sought, setSought] = createSignal<string>()
    let opened: string | undefined
    createEffect(
        on(
            () => selectedTab()?.path,
            (path) => {
                // The user sees what he has opened here.
                const isKnown = path === opened
                opened = undefined
                if (!path || isKnown || isOutside(path)) return setSought(undefined)
                const closed = parentsOf(path).filter((folder) => !open().includes(folder))
                if (closed.length > 0) setOpen([...open(), ...closed])
                setSought(path)
            },
        ),
    )
    createEffect(() => {
        const index = indexOf(sought() ?? "")
        // A hidden tree cannot scroll.
        if (index < 0 || !showsView("files")) return
        setSought(undefined)
        show(index, false)
    })
    createEffect(() => {
        if (wanted() !== "files" || rows().length === 0) return
        setWanted(undefined)
        show(Math.max(0, indexOf(selectedTab()?.path ?? "")), true)
    })

    /** Returns whether it is done. */
    const act = async (name: "create" | "rename" | "delete", input: NewEntry | Rename | Location): Promise<boolean> => {
        setProblem(undefined)
        try {
            await request("POST", `/api/files/${name}`, { ...input })
            return true
        } catch (error) {
            setProblem((error as Error).message)
            return false
        }
    }
    const openFile = (path: string) => goTo({ kind: "file", path })
    const startNaming = (next: Naming) => {
        setProblem(undefined)
        if (!next.path) setFolder(next.folder, true)
        setNaming(next)
        show(
            rows().findIndex((row) => row.isNamed),
            false,
        )
    }

    let isBusy = false
    const finishNaming = async (typed: string, isLeft: boolean) => {
        const now = naming()
        if (!now || isBusy) return
        const parts = typed.trim().split("/")
        const name = parts.filter((part) => part && part !== ".").join("/")
        if (!name || (now.path && typed === nameIn(now.path))) return setNaming(undefined)
        const path = join(now.folder, name)
        isBusy = true
        const isDone = await (now.path ? act("rename", { from: now.path, to: path }) : act("create", { path, isFolder: now.isFolder }))
        isBusy = false
        // The user can correct the name.
        if (!isDone && !isLeft) return
        if (isDone && now.path) {
            const { moveDocuments } = await import("./documents.ts")
            moveDocuments(now.path, path)
            const from = now.path
            setOpen(open().map((folder) => (isWithin(folder, from) ? path + folder.slice(from.length) : folder)))
        }
        await Promise.all([now.folder, folderOf(path)].map(load))
        setNaming(undefined)
        if (!isDone || isLeft) return
        for (const folder of parentsOf(path)) setFolder(folder, true)
        if (now.path || now.isFolder) show(indexOf(path), true)
        else openFile(path)
    }
    const remove = async ({ path }: Row) => {
        setDeleting(undefined)
        if (!(await act("delete", { path }))) return
        // Unsaved text keeps its tab, which says that the file is gone.
        const isClosed = (tab: Tab) => tab.kind === "file" && isWithin(tab.path, path) && !unsaved().has(tab.path)
        tabs().filter(isClosed).forEach(closeTab)
        setOpen(open().filter((folder) => !isWithin(folder, path)))
        await load(folderOf(path))
    }

    const rowOf = (event: Event) => {
        const element = (event.target as Element).closest<HTMLElement>("[data-index]")
        return element ? rows()[Number(element.dataset.index)] : undefined
    }
    const openMenu = (event: MouseEvent) => {
        if (event.target instanceof HTMLInputElement) return
        event.preventDefault()
        const row = rowOf(event)
        const folder = row?.isFolder ? row.path : folderOf(row?.path ?? "")
        if (row) show(indexOf(row.path), true)
        const items: Item[] = [
            { name: "New file", run: () => startNaming({ folder, isFolder: false }) },
            { name: "New folder", run: () => startNaming({ folder, isFolder: true }) },
        ]
        if (row) {
            items.push(
                { name: "Rename", shortcut: "f2", run: () => rename(row) },
                { name: "Delete", shortcut: "delete", run: () => setDeleting(row) },
            )
        }
        setMenu({ at: { x: event.clientX, y: event.clientY }, items })
    }
    const rename = ({ path, isFolder }: Row) => startNaming({ folder: folderOf(path), isFolder, path })

    const press = (event: KeyboardEvent) => {
        const row = rowOf(event)
        if (!row || event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return
        const index = indexOf(row.path)
        const run = {
            F2: () => rename(row),
            Delete: () => setDeleting(row),
            Home: () => show(0, true),
            End: () => show(rows().length - 1, true),
            ArrowRight: () => {
                if (row.isOpen) show(Math.min(index + 1, rows().length - 1), true)
                else if (row.isFolder) setFolder(row.path, true)
            },
            ArrowLeft: () => {
                if (row.isOpen) setFolder(row.path, false)
                else if (row.depth > 0) show(indexOf(folderOf(row.path)), true)
            },
        }[event.key]
        if (!run) return
        event.preventDefault()
        run()
    }
    const click = (event: MouseEvent, row: Row) => {
        setProblem(undefined)
        if (!row.isFolder) opened = row.path
        // The keyboard makes a click without a count.
        if (row.isFolder) setFolder(row.path, !row.isOpen)
        else if (event.detail === 0) openFile(row.path)
        else previewTab({ kind: "file", path: row.path })
    }

    const Name = (own: { row: Row }) => (
        <button
            type="button"
            class="name"
            classList={{ ignored: own.row.isIgnored }}
            aria-expanded={own.row.isFolder ? own.row.isOpen : undefined}
            aria-pressed={own.row.isFolder ? undefined : own.row.path === selectedTab()?.path}
            onClick={(event) => click(event, own.row)}
            onDblClick={() => !own.row.isFolder && openFile(own.row.path)}
            onPointerEnter={({ currentTarget: name }) => {
                name.title = name.scrollWidth > name.clientWidth ? own.row.name : ""
            }}
        >
            <Icon row={own.row} />
            {own.row.name}
        </button>
    )
    const Icon = (own: { row: Row }) => (
        <>
            <span class="chevron">
                <Show when={own.row.isFolder}>
                    <Dynamic component={own.row.isOpen ? ChevronDown : ChevronRight} size={14} />
                </Show>
            </span>
            <FileIcon path={own.row.name} isFolder={own.row.isFolder} isOpen={own.row.isOpen} />
        </>
    )

    return (
        // biome-ignore lint/a11y/noStaticElementInteractions: the buttons in the rows have the focus
        <div
            class="files"
            onKeyDown={press}
            onContextMenu={openMenu}
            // What the user does here counts more than a file that is still sought.
            on:pointerdown={() => setSought(undefined)}
            on:wheel={{ handleEvent: () => setSought(undefined), passive: true }}
        >
            <Rows rows={rows()} keyOf={(row) => row.path} onReady={(ready) => (show = ready)}>
                {(row) => (
                    <div class="entry" style={{ "--depth": row().depth }}>
                        <Show when={row().isNamed} fallback={<Name row={row()} />}>
                            <Icon row={row()} />
                            <NameField row={row()} finish={finishNaming} cancel={() => setNaming(undefined)} />
                        </Show>
                    </div>
                )}
            </Rows>
            <Show when={problem()}>
                <div class="notice error">✗ {problem()}</div>
            </Show>
            <Show when={menu()}>{(menu) => <Menu {...menu()} close={() => setMenu(undefined)} />}</Show>
            <Show when={deleting()}>
                {(row) => (
                    <Dialog
                        question={`Delete "${row().name}"?`}
                        choices={[{ name: "Delete", run: () => remove(row()) }]}
                        cancel={() => setDeleting(undefined)}
                    />
                )}
            </Show>
        </div>
    )
}
