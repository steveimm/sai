import "./files.css"
import CopyMinus from "lucide-solid/icons/copy-minus"
import FilePlus from "lucide-solid/icons/file-plus"
import FolderPlus from "lucide-solid/icons/folder-plus"
import { createEffect, createMemo, createSignal, on, onCleanup, onMount, Show, untrack } from "solid-js"
import { unsaved } from "../editor/unsaved.ts"
import { hold } from "../page/drag.ts"
import { isFocusLost, mayTakeFocus } from "../page/focus.ts"
import { deleteKey, holdsMod } from "../page/keys.ts"
import { setSought, setWanted, showsView, sought, wanted } from "../page/panes.ts"
import { closeTabs, goTo, openTab, previewTab, selectedTab, type Tab } from "../page/tabs.ts"
import { createAttempt } from "../parts/attempt.ts"
import { Button } from "../parts/button.tsx"
import { copyItems } from "../parts/copy.ts"
import { type Item, openMenu } from "../parts/menu.ts"
import { Problem } from "../parts/problem.tsx"
import { Rows, type ShowRow } from "../parts/rows.tsx"
import { folderOf, isOutside, isWithin, join, nameIn, parentsOf } from "../paths.ts"
import { isPaths, isText, remembered } from "../remembered.ts"
import { project, RequestError, request, watch } from "../server.ts"
import { addToSai } from "../terminal/sai.tsx"
import type { Download } from "../types/Download.ts"
import type { Entry } from "../types/Entry.ts"
import type { Location } from "../types/Location.ts"
import type { NewEntry } from "../types/NewEntry.ts"
import type { Ready } from "../types/Ready.ts"
import { DeleteDialog, mayReplace } from "./questions.tsx"
import { createSelection, movedInto } from "./selection.ts"
import { createTarget } from "./target.ts"
import { isIn, keyOf, type Naming, partsOf, type Row, rowsOf } from "./tree.ts"
import { pressIn, rowOf } from "./tree-keys.ts"
import { FileRow, TreeField } from "./tree-row.tsx"
import { Uploads } from "./upload.tsx"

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
    let view!: HTMLDivElement
    const [open, setOpen] = remembered<string[]>(`folders ${project()?.folder}`, [], isPaths)
    const [entries, setEntries] = createSignal<ReadonlyMap<string, Entry[]>>(new Map())
    const [naming, setNaming] = createSignal<Naming>()
    const [deleting, setDeleting] = createSignal<string[]>()
    const { attempt, problem, setProblem } = createAttempt()
    const [warning, setWarning] = createSignal<string>()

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
    const selection = createSelection(rows, current)
    const indexOf = (path: string) => rows().findIndex((row) => isIn(row, path))
    /** The rows of many paths, without a search through all rows for each of them. */
    const rowsAt = (paths: string[]) => {
        const wanted = new Set(paths)
        return rows().filter((row) => !row.isNamed && partsOf(row).some((path) => wanted.has(path)))
    }
    let show!: ShowRow
    /** Whether the user has gone to no other row and to no other part of the page while he had to wait. */
    const isWaiting = () => mayTakeFocus(".files") && !document.activeElement?.closest("[data-index]")

    const openFolders = (paths: string[]) => {
        const closed = paths.filter((path) => !open().includes(path))
        if (closed.length > 0) setOpen([...open(), ...closed])
    }
    const openFolder = (path: string) => openFolders(path ? [...parentsOf(path), path] : [])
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
        const lists = [...new Set(folders)].flatMap((folder) => [folder, rows()[indexOf(folder)]?.folder ?? folder])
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
                selection.select([])
                setSought(!path || isKnown || isOutside(path) ? undefined : path)
            },
        ),
    )
    const seek = async (goal: string) => {
        const folders = parentsOf(goal)
        openFolders(folders)
        // The lists can be older than the file.
        if (indexOf(goal) < 0) await load(["", ...folders])
        // The user has done something else in the meantime, or a hidden tree cannot scroll.
        if (sought() !== goal || !showsView("files")) return
        setSought(undefined)
        const index = indexOf(goal)
        if (index >= 0) show(index, false)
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
    const act = async (name: "create" | "delete", input: NewEntry | Location) =>
        (await attempt(() => request("POST", `/api/files/${name}`, { ...input }))) !== undefined
    const openFile = (path: string) => goTo({ kind: "file", path })
    const startNaming = (next: Naming) => {
        setProblem(undefined)
        // In a closed row that is shared, it would have no row when this one splits.
        openFolder(next.folder)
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

    /** An open folder stays open under its new path, also when it is in one that has got another path. */
    const followFolders = (moved: ReadonlyMap<string, string>) => {
        const follow = (folder: string) => {
            const from = [folder, ...parentsOf(folder)].find((path) => moved.has(path))
            return from === undefined ? folder : moved.get(from) + folder.slice(from.length)
        }
        const folders = new Set(open().map(follow))
        // Each change of it makes all rows again.
        if (open().some((folder) => !folders.has(folder))) setOpen([...folders])
    }
    const rename = async (from: string, to: string) => {
        const isDone = await attempt(async () => {
            const { renameFile } = await import("../editor/moves.ts")
            await renameFile(from, to)
            return true
        })
        if (isDone) followFolders(new Map([[from, to]]))
        return isDone
    }
    /** Shows what has arrived in a folder, and selects it when it is more than one. */
    const reveal = async (folder: string, names: string[], takesFocus: () => boolean) => {
        openFolder(folder)
        await refresh([folder])
        const found = rowsAt(names.map((name) => join(folder, name)))
        if (found.length === 0) return
        selection.select(found.length > 1 ? found.map((row) => row.path) : [])
        show(rows().indexOf(found[0]), takesFocus())
    }
    const move = async (from: string[], to: string) => {
        const done = await attempt(async () => {
            const { moveFiles } = await import("../editor/moves.ts")
            const replaced: string[] = []
            while (true) {
                const moved = await moveFiles({ from, to, replaced })
                if (moved.asks.length === 0) return moved
                if (!(await mayReplace(moved.asks))) return
                replaced.push(...moved.asks)
            }
        })
        if (!done) return
        followFolders(new Map(from.map((path) => [path, join(to, nameIn(path))])))
        await refresh(from.map(folderOf))
        if (done.problem) setProblem(done.problem)
        await reveal(to, from.map(nameIn), isWaiting)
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
        const isDone = await (now.path ? rename(now.path, path) : act("create", { path, isFolder: now.isFolder }))
        isBusy = false
        // The user can correct the name.
        if (!isDone && !isLeft) return
        await refresh([now.folder, folderOf(path)])
        // The user can have started another one in the meantime.
        if (naming() === now) setNaming(undefined)
        if (!isDone || isLeft) return
        openFolders(parentsOf(path))
        if (now.path || now.isFolder) show(indexOf(path), isWaiting())
        else if (isWaiting()) openFile(path)
        else openTab({ kind: "file", path })
    }
    const remove = async (paths: string[]) => {
        setDeleting(undefined)
        const index = rows().indexOf(rowsAt(paths)[0])
        const gone: string[] = []
        for (const path of paths) {
            if (!(await act("delete", { path }))) break
            gone.push(path)
        }
        if (gone.length === 0) return
        const isGone = (path: string) => gone.some((folder) => isWithin(path, folder))
        // Unsaved text keeps its tab, which says that the file is gone.
        const isClosed = (tab: Tab) => tab.kind === "file" && isGone(tab.path) && !unsaved().has(tab.path)
        closeTabs(isClosed)
        // The user looks at the place of what he has deleted, and not at the file that is selected now.
        setSought(undefined)
        setOpen(open().filter((folder) => !isGone(folder)))
        await refresh(gone.map(folderOf))
        if (isWaiting()) show(Math.min(index, rows().length - 1), true)
    }
    const keep = () => {
        setDeleting(undefined)
        // The row can be gone by now.
        if (isFocusLost()) show(undefined, true)
    }

    let chooseFiles = (_: string, __: boolean) => {}
    const showUploaded = (folder: string, names: string[], isWaiting: boolean) =>
        reveal(folder, names, () => isWaiting && mayTakeFocus(".files"))
    const download = async (paths: string[]) => {
        setWarning(undefined)
        const ready = await attempt(() => request<Ready>("POST", "/api/files/download", { paths } satisfies Download))
        if (!ready) return
        if (ready.leftOut) setWarning(`Not in the download, because it cannot be read or its name is not UTF-8: ${ready.leftOut}`)
        const link = document.createElement("a")
        link.href = ready.address
        // Without it, the browser asks about unsaved text, and an error would take the place of the page.
        link.download = ""
        link.click()
    }

    /** What is at an element of the tree, and the folder for what is new there. In a row with several folders, it is the one below it. */
    const placeAt = (target: Element) => {
        const row = rowOf({ target }, rows())
        const path = target.closest<HTMLElement>("[data-path]")?.dataset.path ?? row?.path ?? ""
        return { row, path, folder: row?.isNamed ? row.folder : row?.isFolder ? path : folderOf(path) }
    }
    const { target, pointAt } = createTarget({ view: () => view, folderAt: (element) => placeAt(element).folder, openFolder })
    /** Each row can have another file before the drag ends. */
    const drag = (event: PointerEvent) => {
        const { row, path } = placeAt(event.target as Element)
        if (!row) return
        const paths = selection.actingOn(row, path)
        const tab: Tab = { kind: "file", path }
        // Only a single file can go to the editor.
        hold(event, paths.length > 1 || row.isFolder ? undefined : { tab }, {
            pointAt: (at) => pointAt(at, (folder) => movedInto(paths, folder).length > 0),
            drop() {
                const folder = target()
                if (folder !== undefined) move(movedInto(paths, folder), folder)
            },
        })
    }
    const mention = (paths: string[]) => {
        const folders = new Set(rows().flatMap((row) => (row.isFolder ? partsOf(row) : [])))
        addToSai(paths.map((path) => (folders.has(path) ? `${path}/` : path)))
    }
    const showMenu = (event: MouseEvent) => {
        if (event.target instanceof HTMLInputElement) return
        event.preventDefault()
        const { row, path, folder } = placeAt(event.target as Element)
        if (row && (event.target as Element).closest(".sticky")) {
            // The list stays where it is, and no key acts on a row that is not marked.
            show(undefined, true)
            setChosen(row.path)
        } else if (row) show(indexOf(row.path), true)
        const paths = row ? selection.actingOn(row, path) : [path]
        const isOne = paths.length === 1
        if (isOne) selection.select([])
        const items: Item[] = []
        // What is about one folder or one name is not there for several rows.
        if (isOne) {
            items.push(
                { name: "New file", run: () => startNaming({ folder, isFolder: false }) },
                { name: "New folder", run: () => startNaming({ folder, isFolder: true }) },
            )
        }
        if (row && isOne) items.push({ name: "Rename", shortcut: "f2", run: () => startRenaming(path, row.isFolder) })
        if (row) {
            items.push(
                { name: "Delete", shortcut: deleteKey, run: () => setDeleting(paths) },
                { name: "Add to sai", run: () => mention(paths) },
            )
        }
        if (isOne) {
            items.push(
                { name: "Upload", run: () => chooseFiles(folder, false) },
                { name: "Upload folder", run: () => chooseFiles(folder, true) },
            )
        }
        items.push({ name: "Download", run: () => download(paths) })
        if (row) items.push(...copyItems(paths, attempt))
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
        const row = rowOf(event, rows())
        if (!row || row.isNamed) return
        setChosen(row.path)
        selection.focus(row.path)
    }
    const startRenaming = (path: string, isFolder: boolean) => startNaming({ folder: folderOf(path), isFolder, path })
    const switchFolder = (row: Row) => (row.isOpen ? closeFolders : openFolders)(partsOf(row))

    const press = (event: KeyboardEvent) => {
        setSought(undefined)
        selection.pressKey()
        if (event.key === "Escape") selection.select([])
        const others = (row: Row) => ({
            F2: () => startRenaming(row.path, row.isFolder),
            Delete: () => setDeleting(selection.actingOn(row)),
        })
        pressIn({ rows: rows(), show, switchFolder, others }, event)
    }
    const click = (event: MouseEvent, row: Row) => {
        leaveField()
        setProblem(undefined)
        if (selection.click(event, row)) return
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
            classList={{ target: target() === "" }}
            ref={view}
            onKeyDown={press}
            onFocusIn={choose}
            onContextMenu={showMenu}
            // What the user does here counts more than a file that is still sought.
            on:pointerdown={(event) => {
                setSought(undefined)
                selection.hold(event)
            }}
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
                                isPicked={selection.selected().includes(row().path)}
                                target={target()}
                                onClick={(event) => click(event, row())}
                                onDblClick={(event) => !row().isFolder && !holdsMod(event) && !event.shiftKey && openFile(row().path)}
                                onPointerDown={drag}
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
            <Uploads
                view={view}
                target={target()}
                pointAt={pointAt}
                attempt={attempt}
                done={showUploaded}
                onReady={(choose) => (chooseFiles = choose)}
            />
            <Problem text={warning()} isWarning close={() => setWarning(undefined)} />
            <Problem text={problem()} close={() => setProblem(undefined)} />
            <Show when={deleting()}>{(paths) => <DeleteDialog paths={paths()} remove={() => remove(paths())} cancel={keep} />}</Show>
        </div>
    )
}
