import ChevronDown from "lucide-solid/icons/chevron-down"
import ChevronRight from "lucide-solid/icons/chevron-right"
import { createEffect, createMemo, createSignal, For, on, onCleanup, onMount, Show, untrack } from "solid-js"
import { Dynamic } from "solid-js/web"
import { createAttempt } from "./attempt.ts"
import { Dialog } from "./dialog.tsx"
import { FileIcon } from "./file-icon.tsx"
import { isFocusLost, mayTakeFocus } from "./focus.ts"
import { type Item, openMenu } from "./menu.tsx"
import { setSought, setWanted, showsView, sought, wanted } from "./panes.ts"
import { folderOf, isOutside, isWithin, join, nameIn, parentsOf } from "./paths.ts"
import { remembered } from "./remembered.ts"
import { Rows, type ShowRow } from "./rows.tsx"
import { project, RequestError, request, watch } from "./server.ts"
import { closeTab, goTo, openTab, previewTab, selectedTab, type Tab, tabs } from "./tabs.ts"
import { isIn, keyOf, type Naming, partsOf, type Row, rowsOf } from "./tree.ts"
import type { Entry } from "./types/Entry.ts"
import type { Location } from "./types/Location.ts"
import type { NewEntry } from "./types/NewEntry.ts"
import type { Rename } from "./types/Rename.ts"
import { unsaved } from "./unsaved.ts"

const isPaths = (stored: Partial<string[]> | null) => Array.isArray(stored) && stored.every((path) => typeof path === "string")

const isSameList = (one: string[], other: string[]) => one.length === other.length && one.every((path, index) => path === other[index])

function NameField(props: { name: string; isFolder: boolean; finish: (name: string, isLeft: boolean) => void; cancel: () => void }) {
    let field!: HTMLInputElement
    onMount(() => {
        const { name, isFolder } = props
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
    // Some browsers say that a field has lost the focus when it is removed.
    let isGone = false
    onCleanup(() => {
        isGone = true
    })
    // Another window can take the focus for a moment.
    const leave = () => !isGone && document.hasFocus() && props.finish(field.value, true)
    return <input ref={field} aria-label="Name" spellcheck={false} onKeyDown={press} onBlur={leave} />
}

/** The files of the project. A folder is read when it is opened. */
export default function FilesView() {
    const [open, setOpen] = remembered<string[]>(`folders ${project()?.folder}`, [], isPaths)
    const [entries, setEntries] = createSignal<ReadonlyMap<string, Entry[]>>(new Map())
    const [naming, setNaming] = createSignal<Naming>()
    const [deleting, setDeleting] = createSignal<string>()
    const { attempt, problem, setProblem } = createAttempt()

    const rows = createMemo(() => rowsOf(entries(), open(), naming()))
    const indexOf = (path: string) => rows().findIndex((row) => isIn(row, path))
    let show!: ShowRow
    /** Whether the user has gone to no other row and to no other part of the page while he had to wait. */
    const isWaiting = () => mayTakeFocus(".files") && !document.activeElement?.closest("[data-index]")

    const openFolders = (paths: string[]) => {
        const closed = paths.filter((path) => !open().includes(path))
        if (closed.length > 0) setOpen([...open(), ...closed])
    }
    const closeFolders = (paths: string[]) => setOpen(open().filter((path) => !paths.includes(path)))
    let asked = 0
    /** Which request the list of a folder is from. */
    const answered = new Map<string, number>()
    const read = async (folder: string) => {
        const number = ++asked
        try {
            return { folder, number, list: await request<Entry[]>("GET", "/api/files", { path: folder } satisfies Location) }
        } catch (error) {
            if (!(error instanceof RequestError)) throw error
            // Without a connection, the page says so itself, and reads each folder again afterwards.
            if (error.status === 0) return
            closeFolders([folder])
            // The list above it no longer has a folder that is gone.
            if (error.status !== 404) setProblem(error.message)
        }
    }
    /** Reads some folders, and shows them at once. When a row splits, the inner one would be gone until its own list is there. */
    const load = async (folders: string[]) => {
        const answers = await Promise.all(folders.map(read))
        const next = new Map(entries())
        for (const found of answers) {
            // An older answer can come last.
            if (!found || found.number < (answered.get(found.folder) ?? 0)) continue
            answered.set(found.folder, found.number)
            next.set(found.folder, found.list)
        }
        setEntries(next)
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
    /** Reads folders again, and the lists with their rows, because what is in a folder decides whether it shares its row. */
    const refresh = (folders: string[]) => {
        const lists = folders.flatMap((folder) => [folder, rows()[indexOf(folder)]?.folder ?? folder])
        return load([...new Set(lists)])
    }
    const sharing = createMemo(() => rows().flatMap((row) => partsOf(row).slice(0, -1)), undefined, { equals: isSameList })
    watch(() => [...shown(), ...sharing()], refresh)
    // The report of a folder that is new here takes up to a second.
    createEffect(
        on(shown, (now, before) => {
            for (const folder of now) if (!before?.includes(folder)) load([folder])
        }),
    )

    let opened: string | undefined
    createEffect(
        on(
            () => selectedTab()?.path,
            (path) => {
                // The user sees what he has opened here.
                const isKnown = path === opened
                opened = undefined
                setSought(!path || isKnown || isOutside(path) ? undefined : { path, isFolder: false })
            },
        ),
    )
    const seek = async (goal: NonNullable<ReturnType<typeof sought>>) => {
        const folders = parentsOf(goal.path)
        openFolders(folders)
        // The lists can be older than the file.
        if (indexOf(goal.path) < 0) await load(["", ...folders])
        // The user has done something else in the meantime, or a hidden tree cannot scroll.
        if (sought() !== goal || !showsView("files")) return
        setSought(undefined)
        const index = indexOf(goal.path)
        if (index < 0) return
        if (goal.isFolder) openFolders(partsOf(rows()[index]))
        show(index, goal.isFolder && mayTakeFocus(".files"))
    }
    createEffect(() => {
        const goal = sought()
        if (goal && showsView("files")) untrack(() => seek(goal))
    })
    createEffect(() => {
        if (wanted() !== "files" || !entries().has("")) return
        setWanted(undefined)
        const index = indexOf(selectedTab()?.path ?? "")
        show(index < 0 ? undefined : index, true)
    })

    /** Returns whether it is done. */
    const act = async (name: "create" | "rename" | "delete", input: NewEntry | Rename | Location) =>
        (await attempt(() => request("POST", `/api/files/${name}`, { ...input }))) !== undefined
    const openFile = (path: string) => goTo({ kind: "file", path })
    const startNaming = (next: Naming) => {
        setProblem(undefined)
        // In a closed row that is shared, it would have no row when this one splits.
        if (next.folder) openFolders([...parentsOf(next.folder), next.folder])
        setNaming(next)
        show(
            rows().findIndex((row) => row.isNamed),
            false,
        )
    }
    // It ends for good, or the field would come back and take the focus when a file has this name again.
    createEffect(() => naming() && !rows().some((row) => row.isNamed) && setNaming(undefined))
    const endNaming = (isLeft: boolean) => {
        const { path, folder } = naming() ?? {}
        setNaming(undefined)
        const index = indexOf(path ?? folder ?? "")
        if (!isLeft) show(index < 0 ? undefined : index, true)
    }

    let isBusy = false
    const finishNaming = async (typed: string, isLeft: boolean) => {
        const now = naming()
        if (!now || isBusy) return
        const parts = typed.trim().split("/")
        const name = parts.filter((part) => part && part !== ".").join("/")
        if (!name || (now.path && typed === nameIn(now.path))) return endNaming(isLeft)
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
        await refresh([now.folder, folderOf(path)])
        setNaming(undefined)
        if (!isDone || isLeft) return
        openFolders(parentsOf(path))
        if (now.path || now.isFolder) show(indexOf(path), isWaiting())
        else if (isWaiting()) openFile(path)
        else openTab({ kind: "file", path })
    }
    const remove = async (path: string) => {
        setDeleting(undefined)
        const index = indexOf(path)
        if (!(await act("delete", { path }))) return
        // Unsaved text keeps its tab, which says that the file is gone.
        const isClosed = (tab: Tab) => tab.kind === "file" && isWithin(tab.path, path) && !unsaved().has(tab.path)
        tabs().filter(isClosed).forEach(closeTab)
        // The user looks at the place of what he has deleted, and not at the file that is selected now.
        setSought(undefined)
        setOpen(open().filter((folder) => !isWithin(folder, path)))
        await refresh([folderOf(path)])
        if (isWaiting()) show(Math.min(index, rows().length - 1), true)
    }
    const keep = () => {
        setDeleting(undefined)
        // The row can be gone by now.
        if (isFocusLost()) show(undefined, true)
    }

    const rowOf = (event: Event) => {
        const element = (event.target as Element).closest<HTMLElement>("[data-index]")
        return element ? rows()[Number(element.dataset.index)] : undefined
    }
    const showMenu = (event: MouseEvent) => {
        if (event.target instanceof HTMLInputElement) return
        event.preventDefault()
        const row = rowOf(event)
        // In a row with several folders, it is about the one below the pointer.
        const path = (event.target as Element).closest<HTMLElement>("[data-path]")?.dataset.path ?? row?.path ?? ""
        const folder = row?.isFolder ? path : folderOf(path)
        if (row) show(indexOf(row.path), true)
        const items: Item[] = [
            { name: "New file", run: () => startNaming({ folder, isFolder: false }) },
            { name: "New folder", run: () => startNaming({ folder, isFolder: true }) },
        ]
        if (row) {
            items.push(
                { name: "Rename", shortcut: "f2", run: () => rename(path, row.isFolder) },
                { name: "Delete", shortcut: "delete", run: () => setDeleting(path) },
            )
        }
        openMenu({ x: event.clientX, y: event.clientY }, items)
    }
    const rename = (path: string, isFolder: boolean) => startNaming({ folder: folderOf(path), isFolder, path })
    const switchFolder = (row: Row) => (row.isOpen ? closeFolders : openFolders)(partsOf(row))

    const press = (event: KeyboardEvent) => {
        setSought(undefined)
        if (event.ctrlKey || event.altKey || event.metaKey || event.shiftKey) return
        const row = rowOf(event)
        const index = row ? rows().indexOf(row) : -1
        const run = {
            Home: () => show(0, true),
            End: () => show(rows().length - 1, true),
            ...(row && {
                F2: () => rename(row.path, row.isFolder),
                Delete: () => setDeleting(row.path),
                ArrowRight: () => {
                    if (row.isOpen) show(Math.min(index + 1, rows().length - 1), true)
                    else if (row.isFolder) switchFolder(row)
                },
                ArrowLeft: () => {
                    if (row.isOpen) switchFolder(row)
                    else if (row.depth > 0) show(indexOf(row.folder), true)
                },
            }),
        }[event.key]
        if (!run) return
        event.preventDefault()
        run()
    }
    const click = (event: MouseEvent, row: Row) => {
        setProblem(undefined)
        if (!row.isFolder) opened = row.path
        // The keyboard makes a click without a count.
        if (row.isFolder) switchFolder(row)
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
            <Show when={own.row.name.includes("/")} fallback={own.row.name}>
                <For each={partsOf(own.row)}>
                    {(path, index) => (
                        <>
                            <Show when={index() > 0}>
                                <span class="folder">/</span>
                            </Show>
                            <span class="part" data-path={path}>
                                {nameIn(path)}
                            </span>
                        </>
                    )}
                </For>
            </Show>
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
            onContextMenu={showMenu}
            // What the user does here counts more than a file that is still sought.
            on:pointerdown={() => setSought(undefined)}
            on:wheel={{ handleEvent: () => setSought(undefined), passive: true }}
        >
            <Rows rows={rows()} keyOf={keyOf} onReady={(ready) => (show = ready)}>
                {(row) => (
                    <div class="entry" style={{ "--depth": row().depth }}>
                        <Show when={row().isNamed} fallback={<Name row={row()} />}>
                            <Icon row={row()} />
                            <NameField
                                name={nameIn(naming()?.path ?? "")}
                                isFolder={row().isFolder}
                                finish={finishNaming}
                                cancel={() => endNaming(false)}
                            />
                        </Show>
                    </div>
                )}
            </Rows>
            <Show when={problem()}>
                <div class="notice error">✗ {problem()}</div>
            </Show>
            <Show when={deleting()}>
                {(path) => (
                    <Dialog question={`Delete "${path()}"?`} choices={[{ name: "Delete", run: () => remove(path()) }]} cancel={keep} />
                )}
            </Show>
        </div>
    )
}
