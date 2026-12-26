import "./language.css"
import { createEffect, createMemo, createSignal, on, Show } from "solid-js"
import type * as lsp from "vscode-languageserver-protocol"
import { messageOf } from "./errors.ts"
import { FileName, MatchText } from "./found.tsx"
import { type Server, serverNamed } from "./language.ts"
import { places, serverOf, setPlaces } from "./languages.ts"
import { Menu } from "./menu.tsx"
import { setBottomOpen, showsBottom } from "./panes.ts"
import { Rows } from "./rows.tsx"
import { type Found, menu, placeOf, setMenu, tabFor } from "./symbols.ts"
import { goTo, type Place, previewTab, selectedTab } from "./tabs.ts"
import { isEditable } from "./unsaved.ts"

/** A file, or one of its places below it. */
interface Row {
    path: string
    count?: number
    place?: Place
    error?: lsp.Diagnostic
    match?: Found
}

const [ERROR, WARNING] = [1, 2] as const

const isSevere = ({ severity = ERROR }: lsp.Diagnostic) => severity <= WARNING

function rowsOfErrors(errors: ReadonlyMap<string, lsp.Diagnostic[]>): Row[] {
    return [...errors.keys()].sort().flatMap((path) => {
        const found = (errors.get(path) ?? []).filter(isSevere)
        if (found.length === 0) return []
        found.sort(({ range: one }, { range: other }) => one.start.line - other.start.line || one.start.character - other.start.character)
        return [{ path, count: found.length }, ...found.map((error) => ({ path, error, place: placeOf(error.range) }))]
    })
}

/** The errors of the project, or the places that a server has found. */
export function List() {
    const [opened, setOpened] = createSignal<unknown>()
    const selected = createMemo(server)
    const rows = createMemo((): Row[] => {
        const found = places()
        if (!found) return rowsOfErrors(selected()?.errors() ?? new Map())
        return found.files.flatMap(({ path, matches }) => [
            { path, count: matches.length },
            ...matches.map((match) => ({ path, match, place: match })),
        ])
    })
    const open = ({ path, place }: Row, isPreview: boolean) => {
        const next = place ?? rows().find((row) => row.path === path && row.place)?.place
        setOpened(place)
        if (isPreview) previewTab(tabFor(path), next)
        else goTo(tabFor(path), next)
    }
    const Entry = (own: { row: Row }) => (
        <>
            <button
                type="button"
                class="name"
                classList={{ match: !!own.row.match, error: !!own.row.error }}
                aria-pressed={own.row.place && own.row.place === opened()}
                title={(own.row.error && messageOf(own.row.error)) ?? (own.row.place ? undefined : own.row.path)}
                // The keyboard makes a click without a count.
                onClick={(event) => open(own.row, event.detail > 0)}
                onDblClick={() => open(own.row, false)}
            >
                <Show when={own.row.count}>
                    <FileName path={own.row.path} />
                </Show>
                <Show when={own.row.match}>{(match) => <MatchText match={match()} />}</Show>
                <Show when={own.row.error}>
                    {(error) => (
                        <>
                            {error().severity === WARNING ? <span class="yellow">■</span> : <span class="red">✗</span>}{" "}
                            {messageOf(error()).split("\n")[0]}
                        </>
                    )}
                </Show>
            </button>
            <span class="letter">{own.row.count ?? own.row.place?.line}</span>
        </>
    )
    return (
        // The first place gets the focus as soon as its row is there, so that the arrow keys go on from it.
        <Rows rows={rows()} onReady={(show) => createEffect(on(places, (places) => places && queueMicrotask(() => show(1, true))))}>
            {(row) => <Entry row={row()} />}
        </Rows>
    )
}

function Status(props: { server: Server }) {
    const count = (wanted: number) => {
        const all = [...props.server.errors().values()]
        return all.reduce((sum, errors) => sum + errors.filter(({ severity = ERROR }) => severity === wanted).length, 0)
    }
    const name = () => props.server.known.name
    /** Why it does not run, with all that it has said for the tooltip. */
    const ended = () => {
        const state = props.server.state()
        if (state.type === "missing") return { text: `${name()} does not start. Install it with: ${state.install}`, title: state.text }
        if (state.type === "crashed") return { text: `${name()} has ended.`, title: state.text }
    }
    const showErrors = () => {
        setBottomOpen(!showsBottom() || places() !== undefined)
        setPlaces(undefined)
    }
    const isBusy = () => !props.server.isReady() || props.server.isWorking()
    return (
        <>
            <button type="button" title="Errors and warnings" onClick={showErrors}>
                <span classList={{ red: count(ERROR) > 0 }}>✗</span> {count(ERROR)}{" "}
                <span classList={{ yellow: count(WARNING) > 0 }}>■</span> {count(WARNING)}
            </button>
            <Show when={props.server.message()}>
                {(message) => (
                    <span class="yellow one-line" title={message()}>
                        ■ {message().split("\n")[0]}
                    </span>
                )}
            </Show>
            <span class="space" />
            <Show
                when={ended()}
                fallback={
                    <span title={props.server.state().type === "taken" ? "Another tab uses it" : undefined}>
                        {isBusy() ? "○" : "●"} {name()}
                    </span>
                }
            >
                {(ended) => (
                    <>
                        <span class="red one-line" title={ended().title}>
                            ✗ {ended().text}
                        </span>
                        <button type="button" class="action" onClick={props.server.connect}>
                            Start
                        </button>
                    </>
                )}
            </Show>
        </>
    )
}

/** The server of the selected file. */
function server(): Server | undefined {
    const tab = selectedTab()
    const known = tab && isEditable(tab) ? serverOf(tab.path) : undefined
    return known && serverNamed(known)
}

/** The menu of a right click in the code. */
export function RightClick() {
    return <Show when={menu()}>{(menu) => <Menu {...menu()} close={() => setMenu(undefined)} />}</Show>
}

/** What the server says in the line at the bottom. */
export function State() {
    const selected = createMemo(server)
    return <Show when={selected()}>{(server) => <Status server={server()} />}</Show>
}
