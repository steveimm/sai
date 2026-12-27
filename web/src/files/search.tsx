import Ellipsis from "lucide-solid/icons/ellipsis"
import Replace from "lucide-solid/icons/replace"
import ReplaceAll from "lucide-solid/icons/replace-all"
import { createEffect, createMemo, createSignal, on, onCleanup, Show } from "solid-js"
import { unsaved } from "../editor/unsaved.ts"
import { isFocusLost } from "../page/focus.ts"
import { searched, setWanted, wanted } from "../page/panes.ts"
import { goTo, previewTab, type Tab } from "../page/tabs.ts"
import { Button } from "../parts/button.tsx"
import { Dialog } from "../parts/dialog.tsx"
import { Fields } from "../parts/fields.tsx"
import { FileName, MatchText } from "../parts/found.tsx"
import { Problem } from "../parts/problem.tsx"
import { Rows, type ShowRow } from "../parts/rows.tsx"
import { ignoreRepeated, Small } from "../parts/small.tsx"
import { remembered } from "../remembered.ts"
import { project, RequestError, request, requestLines } from "../server.ts"
import type { Chosen } from "../types/Chosen.ts"
import type { Found } from "../types/Found.ts"
import type { FoundFile } from "../types/FoundFile.ts"
import type { Invalid } from "../types/Invalid.ts"
import type { Match } from "../types/Match.ts"
import type { Query } from "../types/Query.ts"
import type { Replace as Replacement } from "../types/Replace.ts"
import type { Replaced } from "../types/Replaced.ts"
import type { Search } from "../types/Search.ts"

/** How long the user has to stop typing before the search starts, in milliseconds. */
const PAUSE = 200

/** Which files to search, and whether the user sees these fields. */
interface Patterns {
    include: string
    exclude: string
    isOpen: boolean
}

const isPatterns = (stored: Partial<Patterns> | null) =>
    typeof stored?.include === "string" && typeof stored.exclude === "string" && typeof stored.isOpen === "boolean"

/** What a search has found until now. */
interface List {
    asked: Search
    /** When the last part has arrived. */
    since: number
    files: FoundFile[]
    hasMore: boolean
    notSearched: string[]
}

/** A file, or one of its matches below it. */
interface Row {
    /** Another one after each change of the file. */
    id: string
    file: FoundFile
    match?: Match
}

const count = (number: number, one: string, many: string) => `${number.toLocaleString()} ${number === 1 ? one : many}`

/** Searches in all files of the project and replaces what the list shows. */
export default function SearchView() {
    let field!: HTMLInputElement
    let show!: ShowRow
    const [query, setQuery] = createSignal<Query>({ text: "", isCaseSensitive: false, isWholeWord: false, isRegex: false })
    const [patterns, setPatterns] = remembered<Patterns>(
        `patterns ${project()?.folder}`,
        { include: "", exclude: "", isOpen: false },
        isPatterns,
    )
    const include = createMemo(() => patterns().include)
    const exclude = createMemo(() => patterns().exclude)
    const asked = createMemo((): Search => ({ query: query(), include: include(), exclude: exclude() }))
    const [invalid, setInvalid] = createSignal<Invalid>()
    const [replacement, setReplacement] = createSignal("")
    const [list, setList] = createSignal<List>()
    const [isSearching, setSearching] = createSignal(false)
    const [isReplacing, setReplacing] = createSignal(false)
    const [isAsking, setAsking] = createSignal(false)
    /** Why there is no list. */
    const [error, setError] = createSignal<string>()
    /** Why the last replacement has failed or left out files. */
    const [leftOut, setLeftOut] = createSignal<{ text: string; isWarning: boolean }>()
    /** How many matches the last replacement has replaced. */
    const [replaced, setReplaced] = createSignal(0)
    const [opened, setOpened] = createSignal<Match>()

    const rowOf = (file: FoundFile, match?: Match): Row => ({ id: `${file.path}\n${file.hash}\n${match?.start}`, file, match })
    const rows = createMemo(() => list()?.files.flatMap((file) => [rowOf(file), ...file.matches.map((match) => rowOf(file, match))]) ?? [])
    const total = createMemo(() => rows().length - (list()?.files.length ?? 0))
    const summary = () => {
        const [found, files] = [list(), count(list()?.files.length ?? 0, "file", "files")]
        const done = replaced() ? `Replaced ${count(replaced(), "match", "matches")}` : ""
        if (!found || (total() === 0 && isSearching())) return done
        const matches = total() === 0 ? "No matches" : `${count(total(), "match", "matches")} in ${files}`
        return [done, found.hasMore ? `The first ${matches}` : matches].filter(Boolean).join(" · ")
    }

    let running: AbortController | undefined
    let timer: ReturnType<typeof setTimeout> | undefined
    const stop = () => {
        clearTimeout(timer)
        running?.abort()
        setSearching(false)
    }
    const clearNotes = () => {
        setError(undefined)
        setLeftOut(undefined)
        setReplaced(0)
    }
    const closeNotes = () => {
        clearNotes()
        field.focus()
    }
    const searchAgain = () => {
        clearNotes()
        search()
    }
    const search = async () => {
        stop()
        const now = asked()
        if (!now.query.text) {
            setInvalid(undefined)
            return setList(undefined)
        }

        running = new AbortController()
        const { signal } = running
        setSearching(true)
        // The last list stays until there is something new.
        let next: List = { asked: now, since: 0, files: [], hasMore: false, notSearched: [] }
        try {
            for await (const found of requestLines<Found>("/api/search", { ...now }, signal)) {
                if (signal.aborted) return
                const wrong = found.find((one) => one.type === "invalid")
                setInvalid(wrong)
                if (wrong) {
                    setList(undefined)
                    break
                }
                if (next.files.length === 0) show(0, false)
                const end = found.find((one) => one.type === "end")
                next = { ...next, since: performance.now(), files: [...next.files, ...found.filter((one) => one.type === "file")], ...end }
                setList(next)
            }
        } catch (problem) {
            if (signal.aborted) return
            setList(undefined)
            // Without a connection, the page says so itself.
            if (problem instanceof RequestError && problem.status !== 0) setError(problem.message)
        }
        setSearching(false)
    }
    createEffect(
        on(
            asked,
            () => {
                stop()
                clearNotes()
                timer = setTimeout(search, PAUSE)
            },
            { defer: true },
        ),
    )
    onCleanup(stop)
    createEffect(() => {
        if (wanted() !== "search") return
        setWanted(undefined)
        if (searched) setQuery({ ...query(), text: searched, isRegex: false })
        field.focus()
        field.select()
    })

    /** Only a complete list for what the fields say can be replaced, so nothing else gets below the pointer in the meantime. */
    const canReplace = () => total() > 0 && list()?.asked === asked() && !isSearching() && !isReplacing()
    const replace = async (chosen: Row[]) => {
        const now = list()
        if (!now || !canReplace()) return
        const isOpen = ({ file }: Row) => unsaved().has(file.path)
        const choose = ({ file: { path, hash, matches }, match }: Row): Chosen => {
            return { path, hash, starts: (match ? [match] : matches).map(({ start }) => start) }
        }
        const files = chosen.filter((row) => !isOpen(row)).map(choose)
        const unsavedFiles = chosen.filter(isOpen).map(({ file }) => `${file.path} has unsaved text.`)
        setReplacing(true)
        clearNotes()
        try {
            const input = { query: now.asked.query, replacement: replacement(), files } satisfies Replacement
            const done = await request<Replaced>("POST", "/api/replace", input)
            const changed = new Map(done.files.map((file) => [file.path, file]))
            const left = now.files.map((file) => changed.get(file.path) ?? file).filter((file) => file.matches.length > 0)
            setReplaced(done.count)
            const problems = [...unsavedFiles, ...done.problems]
            if (problems.length > 0) setLeftOut({ text: `Not replaced:\n${problems.join("\n")}`, isWarning: true })
            if (list() !== now) return
            setList({ ...now, since: performance.now(), files: left })
            // There was no room for the others until now.
            if (left.length === 0 && now.hasMore) search()
        } catch (problem) {
            setLeftOut({ text: (problem as Error).message, isWarning: false })
        } finally {
            setReplacing(false)
        }
    }

    const open = ({ file, match = file.matches[0] }: Row, isPreview: boolean) => {
        const tab: Tab = { kind: "file", path: file.path }
        setOpened(match)
        if (isPreview) previewTab(tab, match)
        else goTo(tab, match)
    }
    let includeField!: HTMLInputElement
    const switchPatterns = () => {
        setPatterns({ ...patterns(), isOpen: !patterns().isOpen })
        if (patterns().isOpen) includeField.focus()
        else if (isFocusLost()) field.focus()
    }
    const PatternField = (own: { name: "include" | "exclude"; title: string; placeholder?: string; ref?: HTMLInputElement }) => (
        <div hidden={!patterns().isOpen && !invalid()?.[own.name]}>
            <Show when={patterns().isOpen}>
                <label>
                    <span class="caption">{own.title}</span>
                    <div class="field">
                        <input
                            ref={own.ref}
                            placeholder={own.placeholder}
                            spellcheck={false}
                            value={patterns()[own.name]}
                            onInput={(event) => setPatterns({ ...patterns(), [own.name]: event.currentTarget.value })}
                        />
                    </div>
                </label>
            </Show>
            {/* It is also the reason for an empty list when the fields are hidden. */}
            <Show when={invalid()?.[own.name]}>
                <span class="invalid">✗ {invalid()?.[own.name]}</span>
            </Show>
        </div>
    )
    const Entry = (own: { row: Row }) => (
        <>
            <button
                type="button"
                class="name"
                classList={{ match: !!own.row.match }}
                aria-pressed={own.row.match && own.row.match === opened()}
                title={own.row.match ? undefined : own.row.file.path}
                // The keyboard makes a click without a count.
                onClick={(event) => open(own.row, event.detail > 0)}
                onDblClick={() => open(own.row, false)}
            >
                <Show when={own.row.match} fallback={<FileName path={own.row.file.path} />}>
                    {(match) => <MatchText match={match()} />}
                </Show>
            </button>
            <span class="actions">
                <Small
                    name={own.row.match ? "Replace" : "Replace in this file"}
                    icon={own.row.match ? Replace : ReplaceAll}
                    on={[own.row]}
                    since={list()?.since}
                    isOff={!canReplace()}
                    press={replace}
                />
            </span>
            <Show when={!own.row.match}>
                <span class="letter">{own.row.file.matches.length}</span>
            </Show>
        </>
    )

    return (
        // biome-ignore lint/a11y/noStaticElementInteractions: it only looks at the keys of its buttons
        <div class="search" onKeyDown={ignoreRepeated}>
            <Fields
                query={query()}
                setQuery={setQuery}
                replacement={replacement()}
                setReplacement={setReplacement}
                replaceButtons={
                    <>
                        <Button name="Replace all" icon={ReplaceAll} size={16} isOff={!canReplace()} press={() => setAsking(true)} />
                        <Button
                            name="Files to include and exclude"
                            icon={Ellipsis}
                            size={16}
                            isExpanded={patterns().isOpen}
                            isPressed={!patterns().isOpen && (include() + exclude()).trim() !== ""}
                            press={switchPatterns}
                        />
                    </>
                }
                more={
                    <>
                        <PatternField name="include" title="Files to include" placeholder="*.ts, src/**/include" ref={includeField} />
                        <PatternField name="exclude" title="Files to exclude" />
                    </>
                }
                onReady={(ready) => (field = ready)}
                press={(event, isReplacement) =>
                    event.key === "Enter" && event.target instanceof HTMLInputElement && !isReplacement && searchAgain()
                }
            />
            <Problem text={error()} close={closeNotes} />
            <Show when={summary()}>
                <div class="note summary" title={summary()}>
                    <span class="one-line">{summary()}</span>
                    {isSearching() || isReplacing() ? "●" : ""}
                </div>
            </Show>
            <Show when={list()?.notSearched.length}>
                <p class="note one-line" title={list()?.notSearched.join("\n")}>
                    Too large or not readable: {list()?.notSearched.join(", ")}
                </p>
            </Show>
            <Rows rows={rows()} onReady={(ready) => (show = ready)}>
                {(row) => <Entry row={row()} />}
            </Rows>
            {/* Above the list, it would move another match below the pointer. */}
            <Show when={leftOut()}>
                {(problem) => (
                    <div class="left-out">
                        <Problem {...problem()} close={closeNotes} />
                    </div>
                )}
            </Show>
            <Show when={isAsking()}>
                <Dialog
                    question={`Replace ${count(total(), "match", "matches")} in ${count(list()?.files.length ?? 0, "file", "files")}?`}
                    choices={[
                        {
                            name: "Replace",
                            run: () => {
                                setAsking(false)
                                field.focus()
                                replace(list()?.files.map((file) => rowOf(file)) ?? [])
                            },
                        },
                    ]}
                    cancel={() => setAsking(false)}
                />
            </Show>
        </div>
    )
}
