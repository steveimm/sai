import CopyMinus from "lucide-solid/icons/copy-minus"
import FilePlus from "lucide-solid/icons/file-plus"
import FolderPlus from "lucide-solid/icons/folder-plus"
import { type ComponentProps, createEffect, createMemo, createSignal, on, onCleanup, onMount, Show, untrack } from "solid-js"
import { unsaved } from "../editor/unsaved.ts"
import { marks } from "../git/changed.ts"
import { Letter } from "../git/letter.tsx"
import { markOf } from "../git/marks.ts"
import { isFocusLost, mayTakeFocus } from "../page/focus.ts"
import { deleteKey } from "../page/keys.ts"
import { setSought, setWanted, showsView, sought, wanted } from "../page/panes.ts"
import { closeTab, goTo, openTab, previewTab, selectedTab, type Tab, tabs } from "../page/tabs.ts"
import { createAttempt } from "../parts/attempt.ts"
import { Button } from "../parts/button.tsx"
import { copyItems } from "../parts/copy.ts"
import { Dialog } from "../parts/dialog.tsx"
import { type Item, openMenu } from "../parts/menu.tsx"
import { Problem } from "../parts/problem.tsx"
import { Rows, type ShowRow } from "../parts/rows.tsx"
import { folderOf, isOutside, isWithin, join, nameIn, parentsOf } from "../paths.ts"
import { isPaths, isText, remembered } from "../remembered.ts"
import { project, RequestError, request, watch } from "../server.ts"
import { addToSai } from "../terminal/sai.tsx"
import type { Entry } from "../types/Entry.ts"
import type { Location } from "../types/Location.ts"
import type { NewEntry } from "../types/NewEntry.ts"
import type { Rename } from "../types/Rename.ts"
import { isIn, keyOf, type Naming, partsOf, type Row, rowsOf } from "./tree.ts"
import { TreeField, TreeRow } from "./tree-row.tsx"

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

/** A row with what has changed in it. */
function FileRow(props: ComponentProps<typeof TreeRow>) {
    const mark = createMemo(() => markOf(props.item, marks()))
    return (
        <TreeRow {...props} color={mark().color}>
            <Show when={mark().letter}>{(letter) => <Letter letter={letter()} />}</Show>
        </TreeRow>
    )
}

/** The files of the project. A folder is read when it is opened. */
export default function FilesView() {
    let view!: HTMLDivElement
    const [open, setOpen] = remembered<string[]>(`folders ${project()?.folder}`, [], isPaths)
    const [entries, setEntries] = createSignal<ReadonlyMap<string, Entry[]>>(new Map())
    const [naming, setNaming] = createSignal<Naming>()
    const [deleting, setDeleting] = createSignal<string>()
    const { attempt, problem, setProblem } = createAttempt()

    const rows = createMemo(() => rowsOf(entries(), open(), naming()))
    /** The path of the row that had the focus last, until another file is opened. */
    const [chosen, setChosen] = createSignal<string>()
    const rowAt = (path: string | undefined) => rows().find((row) => row.path === path && !row.isNamed)
    /** What the user sees selected: the chosen row, its folder when sai has moved or deleted it, or else the row of the open file. */
    const current = createMemo(() => {
        const path = chosen()
        if (!path) return rowAt(selectedTab()?.path)
        const folderAt = (folder: string) => rows().find((row) => isIn(row, folder) && !row.isNamed)
        return rowAt(path) ?? parentsOf(path).reverse().map(folderAt).find(Boolean)
    })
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
    /** The file for which the folders were opened last. After a reload, those that the user has closed since then stay closed. */
    const [followed, setFollowed] = remembered(`followed ${project()?.folder}`, "", isText)
    let isReloaded = true
    createEffect(
        on(
            () => selectedTab()?.path,
            (path) => {
                // The user sees what he has opened here.
                const isClosed = isReloaded && path === followed() && !parentsOf(path).every((folder) => open().includes(folder))
                const isKnown = path === opened || isClosed
                opened = undefined
                isReloaded = false
                setFollowed(path ?? "")
                setChosen(undefined)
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
        setNaming(undefined)
        if (isLeft) return
        const row = current()
        show(row && rows().indexOf(row), true)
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
            const { moveDocuments } = await import("../editor/documents.ts")
            moveDocuments(now.path, path)
            const from = now.path
            setOpen(open().map((folder) => (isWithin(folder, from) ? path + folder.slice(from.length) : folder)))
        }
        await refresh([now.folder, folderOf(path)])
        // The user can have started another one in the meantime.
        if (naming() === now) setNaming(undefined)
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
        if (row && (event.target as Element).closest(".sticky")) {
            // The list stays where it is, and no key acts on a row that is not marked.
            show(undefined, true)
            setChosen(row.path)
        } else if (row) show(indexOf(row.path), true)
        const items: Item[] = [
            { name: "New file", run: () => startNaming({ folder, isFolder: false }) },
            { name: "New folder", run: () => startNaming({ folder, isFolder: true }) },
        ]
        if (row) {
            items.push(
                { name: "Rename", shortcut: "f2", run: () => rename(path, row.isFolder) },
                { name: "Delete", shortcut: deleteKey, run: () => setDeleting(path) },
                { name: "Add to sai", run: () => addToSai(row.isFolder ? `${path}/` : path) },
                ...copyItems(path, attempt),
            )
        }
        openMenu({ x: event.clientX, y: event.clientY }, items)
    }
    /** The buttons above the tree and the folders at its top take no focus, so they end a field themselves. Its name counts. */
    const leaveField = () => view.querySelector("input")?.blur()
    const createHere = (isFolder: boolean) => {
        const row = current()
        // A row with a field is not selected.
        const folder = naming()?.folder ?? (row?.isFolder ? row.path : row?.folder) ?? ""
        leaveField()
        startNaming({ folder, isFolder })
    }
    const collapse = () => {
        leaveField()
        setOpen([])
        show(0, false)
    }
    const choose = (event: FocusEvent) => {
        const row = rowOf(event)
        if (row && !row.isNamed) setChosen(row.path)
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
        leaveField()
        setProblem(undefined)
        if (!row.isFolder) opened = row.path
        // The keyboard makes a click without a count.
        if (row.isFolder) switchFolder(row)
        else if (event.detail === 0) openFile(row.path)
        else previewTab({ kind: "file", path: row.path })
    }

    return (
        // biome-ignore lint/a11y/noStaticElementInteractions: the buttons in the rows have the focus
        <div
            class="files"
            ref={view}
            onKeyDown={press}
            onFocusIn={choose}
            onContextMenu={showMenu}
            // What the user does here counts more than a file that is still sought.
            on:pointerdown={() => setSought(undefined)}
            on:wheel={{ handleEvent: () => setSought(undefined), passive: true }}
        >
            <div class="head">
                <b class="one-line">{nameIn(project()?.folder ?? "") || project()?.name}</b>
                <Button name="New file" icon={FilePlus} size={16} press={() => createHere(false)} />
                <Button name="New folder" icon={FolderPlus} size={16} press={() => createHere(true)} />
                <Button name="Collapse folders" icon={CopyMinus} size={16} press={collapse} />
            </div>
            <Rows rows={rows()} keyOf={keyOf} parentOf={(row) => row.parent} onReady={(ready) => (show = ready)}>
                {(row, isCopy) => (
                    <Show
                        // Another name gets a new field, and the same one keeps its field when its row changes.
                        when={!isCopy && row().isNamed && naming()}
                        keyed
                        fallback={
                            <FileRow
                                item={row()}
                                isCopy={isCopy}
                                isPressed={row().path === selectedTab()?.path}
                                isChosen={row() === current()}
                                isDim={row().isIgnored}
                                onClick={(event) => click(event, row())}
                                onDblClick={() => !row().isFolder && openFile(row().path)}
                            />
                        }
                    >
                        {({ path = "", isFolder }) => (
                            <TreeField item={row()}>
                                <NameField name={nameIn(path)} isFolder={isFolder} finish={finishNaming} cancel={() => endNaming(false)} />
                            </TreeField>
                        )}
                    </Show>
                )}
            </Rows>
            <Problem text={problem()} close={() => setProblem(undefined)} />
            <Show when={deleting()}>
                {(path) => (
                    <Dialog question={`Delete "${path()}"?`} choices={[{ name: "Delete", run: () => remove(path()) }]} cancel={keep} />
                )}
            </Show>
        </div>
    )
}
