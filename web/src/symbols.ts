import { LSPPlugin } from "@codemirror/lsp-client"
import type { SelectionRange, Text } from "@codemirror/state"
import { type Command, Decoration, type DecorationSet, type EditorView, type KeyBinding, ViewPlugin } from "@codemirror/view"
import { createSignal } from "solid-js"
import type * as lsp from "vscode-languageserver-protocol"
import { documents } from "./documents.ts"
import { pathOf, serverOfView } from "./language.ts"
import { leadTo, places, setPlaces } from "./languages.ts"
import type { Item, Point } from "./menu.tsx"
import { showNote } from "./note.ts"
import { setBottomOpen, showsBottom } from "./panes.ts"
import { isOutside } from "./paths.ts"
import { request } from "./server.ts"
import { goTo, previewTab, selectedTab, type Tab } from "./tabs.ts"
import type { Match } from "./types/Match.ts"
import type { Wanted } from "./types/Wanted.ts"
import { isEditable } from "./unsaved.ts"

/** How much of a line the list shows before a match, and of the match and what follows it. */
const MAX_BEFORE = 60
const MAX_TEXT = 200

export type Found = Omit<Match, "start">

/** The places of a symbol in the project, by file. */
export interface Places {
    title: string
    files: { path: string; matches: Found[] }[]
}

/** Whether the pane at the bottom was opened only for the places in it. */
let isOpenedForPlaces = false

function showPlaces(found: Places) {
    isOpenedForPlaces = !showsBottom() || (isOpenedForPlaces && places() !== undefined)
    setPlaces(found)
    setBottomOpen(true)
}

/** Goes back to the errors, or closes the pane when it was not open before. */
function hidePlaces(): boolean {
    if (!showsBottom() || !places()) return false
    setPlaces(undefined)
    if (isOpenedForPlaces) setBottomOpen(false)
    return true
}

/** The menu of a right click in the code. */
export const [menu, setMenu] = createSignal<{ at: Point; items: Item[] }>()

/** The tab for a place. A diff stays when it is about the same file. */
export function tabFor(path: string): Tab {
    const tab = selectedTab()
    return tab?.path === path && isEditable(tab) ? tab : { kind: "file", path }
}

export const placeOf = ({ start }: lsp.Range) => ({ line: start.line + 1, column: start.character + 1 })

/** A place in its line, in the form of a match of the search. */
export function matchIn(line: string, { start, end }: lsp.Range): Found {
    const to = end.line === start.line ? end.character : line.length
    const before = line.slice(0, start.character).trimStart()
    return {
        ...placeOf({ start, end }),
        length: to - start.character,
        before: before.length > MAX_BEFORE ? `…${before.slice(-MAX_BEFORE)}` : before,
        text: line.slice(start.character, to).slice(0, MAX_TEXT),
        after: line.slice(to).slice(0, MAX_TEXT),
    }
}

/** Gets the lines of the places, those of open files with their unsaved text. */
async function placesIn(title: string, found: Map<string, lsp.Range[]>): Promise<Places> {
    const paths = [...found.keys()].sort()
    const texts = new Map<string, Text | undefined>(documents().map((document) => [document.path(), document.text()]))
    const closed = paths.filter((path) => !texts.get(path))
    const lineOf = (range: lsp.Range) => range.start.line
    const wanted: Wanted = { files: closed.map((path) => ({ path, lines: (found.get(path) ?? []).map(lineOf) })) }
    const lines = closed.length > 0 ? await request<string[][]>("POST", "/api/lines", { ...wanted }) : []
    const read = new Map(closed.map((path, index) => [path, lines[index]]))
    const files = paths.map((path) => {
        const [ranges, text] = [found.get(path) ?? [], texts.get(path)]
        const lineAt = (index: number) => {
            const line = lineOf(ranges[index])
            return text ? (line < text.lines ? text.line(line + 1).text : "") : (read.get(path)?.[index] ?? "")
        }
        return { path, matches: ranges.map((range, index) => matchIn(lineAt(index), range)) }
    })
    return { title, files }
}

const count = (number: number, one: string) => `${number} ${one}${number === 1 ? "" : "s"}`

/** Asks the server where the symbol at the cursor is defined or used. One place is opened, and several are shown in the list. */
function find(method: "definition" | "references", name: string): Command {
    return (view) => {
        const [plugin, server] = [LSPPlugin.get(view), serverOfView(view)]
        if (!plugin || !server) return false
        const { doc, selection } = view.state
        const { head } = selection.main
        const word = view.state.wordAt(head)
        const search = async () => {
            const params = { textDocument: { uri: plugin.uri }, position: plugin.toPosition(head), context: { includeDeclaration: true } }
            plugin.client.sync()
            const answer = await plugin.client.request<typeof params, lsp.Location | lsp.Location[] | null>(
                `textDocument/${method}`,
                params,
            )
            // The user has gone on.
            if (view.state.doc !== doc || !view.state.selection.eq(selection)) return

            const found = new Map<string, lsp.Range[]>()
            for (const { uri, range } of [answer ?? []].flat()) {
                const path = pathOf(uri)
                if (!path) continue
                const ranges = found.get(path) ?? []
                const isKnown = ranges.some(({ start }) => start.line === range.start.line && start.character === range.start.character)
                if (!isKnown) found.set(path, [...ranges, range])
                if (isOutside(path)) leadTo(path, server.known)
            }
            const all = [...found].flatMap(([path, ranges]) => ranges.map((range) => ({ path, range })))
            if (all.length === 0) {
                const isBusy = server.state().type === "starting" || (server.isReady() && server.isWorking())
                const reason = isBusy ? `${server.known.name} is not ready yet` : `${server.known.name} does not run`
                showNote(view, head, server.isReady() && !isBusy ? `No ${name}` : reason)
            } else if (all.length === 1 && method === "definition") {
                goTo(tabFor(all[0].path), placeOf(all[0].range), previewTab)
            } else {
                const symbol = word ? doc.sliceString(word.from, word.to) : "this"
                showPlaces(await placesIn(`${count(all.length, name)} ${method === "references" ? "to" : "of"} ${symbol}`, found))
            }
        }
        search().catch((error) => showNote(view, Math.min(head, view.state.doc.length), error.message ?? String(error)))
        return true
    }
}

const goToDefinition = find("definition", "definition")
const findReferences = find("references", "reference")

export const symbolKeys: KeyBinding[] = [
    { key: "F12", run: goToDefinition, shift: findReferences },
    { key: "Escape", run: hidePlaces },
]

/** The word at a point, and not the one next to it in an empty part of the line. */
function wordAt(view: EditorView, { x, y }: Point) {
    const pos = view.posAtCoords({ x, y })
    const word = pos === null ? null : view.state.wordAt(pos)
    const [start, end] = word ? [view.coordsAtPos(word.from, 1), view.coordsAtPos(word.to, -1)] : []
    const isInside = start && end && (start.top !== end.top || (x >= start.left && x <= end.right))
    return isInside ? word : null
}

const link = Decoration.mark({ class: "cm-link" })

/** While ctrl is held, the word below the pointer is a link to its definition. */
export const pointer = ViewPlugin.fromClass(
    class {
        readonly view: EditorView
        decorations: DecorationSet = Decoration.none
        word: SelectionRange | null = null
        point: Point | undefined

        constructor(view: EditorView) {
            this.view = view
            addEventListener("keydown", this.look, { capture: true })
            addEventListener("keyup", this.look, { capture: true })
        }

        look = (event: KeyboardEvent | MouseEvent) => {
            const isHeld = event.ctrlKey || event.metaKey
            const word = isHeld && this.point ? wordAt(this.view, this.point) : null
            if (word?.from === this.word?.from && word?.to === this.word?.to) return
            this.word = word
            this.decorations = word ? Decoration.set(link.range(word.from, word.to)) : Decoration.none
            this.view.dispatch({})
        }

        update({ docChanged }: { docChanged: boolean }) {
            if (!docChanged) return
            this.word = null
            this.decorations = Decoration.none
        }

        destroy() {
            removeEventListener("keydown", this.look, { capture: true })
            removeEventListener("keyup", this.look, { capture: true })
        }
    },
    {
        decorations: (plugin) => plugin.decorations,
        eventHandlers: {
            mousemove(event) {
                this.point = { x: event.clientX, y: event.clientY }
                this.look(event)
            },
            mouseleave(event) {
                this.point = undefined
                this.look(event)
            },
            mousedown(event, view) {
                const word =
                    event.button === 0 && (event.ctrlKey || event.metaKey) ? wordAt(view, { x: event.clientX, y: event.clientY }) : null
                if (!word) return false
                event.preventDefault()
                view.dispatch({ selection: { anchor: view.posAtCoords({ x: event.clientX, y: event.clientY }) ?? word.from } })
                view.focus()
                return goToDefinition(view)
            },
            contextmenu(event, view) {
                const at = { x: event.clientX, y: event.clientY }
                const pos = view.posAtCoords(at)
                // With shift, the user wants the menu of the browser. Firefox does not even ask then.
                if (pos === null || event.shiftKey) return false
                event.preventDefault()
                const { from, to } = view.state.selection.main
                if (pos < from || pos > to) view.dispatch({ selection: { anchor: pos } })
                setMenu({ at, items: itemsFor(view, wordAt(view, at) !== null) })
                return true
            },
        },
    },
)

/** The browser does not let a page read what was copied elsewhere when the connection is not encrypted. */
function itemsFor(view: EditorView, isOnWord: boolean): Item[] {
    const isSelected = !view.state.selection.main.empty
    const edit = (name: "cut" | "copy") => () => {
        view.focus()
        document.execCommand(name)
    }
    const paste = async () => {
        const text = await navigator.clipboard.readText().catch(() => "")
        if (text) view.dispatch(view.state.replaceSelection(text), { userEvent: "input.paste", scrollIntoView: true })
    }
    const symbol: Item[] = [
        { name: "Go to definition", shortcut: "f12", run: () => goToDefinition(view) },
        { name: "Find references", shortcut: "shift+f12", run: () => findReferences(view) },
    ]
    const canPaste = !view.state.readOnly && navigator.clipboard?.readText
    return [
        ...(isOnWord ? symbol : []),
        ...(isSelected && !view.state.readOnly ? [{ name: "Cut", shortcut: "ctrl+x", run: edit("cut") }] : []),
        ...(isSelected ? [{ name: "Copy", shortcut: "ctrl+c", run: edit("copy") }] : []),
        ...(canPaste ? [{ name: "Paste", shortcut: "ctrl+v", run: paste }] : []),
    ]
}
