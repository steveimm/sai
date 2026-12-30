import { findNext, findPrevious, getSearchQuery, replaceNext, SearchQuery, search, setSearchQuery } from "@codemirror/search"
import { type EditorView, type Panel, runScopeHandlers } from "@codemirror/view"
import { createSignal, lazy } from "solid-js"
import { render } from "solid-js/web"
import { Fields } from "../parts/fields.tsx"
import type { Query } from "../types/Query.ts"
import { matchAt, type Range, scrollMarks } from "./scroll-marks.ts"

const Actions = lazy(() => import("./find-actions.tsx"))

export const INVALID = "Invalid regular expression"

export function queryOf({ search, caseSensitive, wholeWord, regexp }: SearchQuery): Query {
    return { text: search, isCaseSensitive: caseSensitive, isWholeWord: wholeWord, isRegex: regexp }
}

export function searchOf({ text, isCaseSensitive, isWholeWord, isRegex }: Query, replace = "") {
    return new SearchQuery({
        search: text,
        caseSensitive: isCaseSensitive,
        wholeWord: isWholeWord,
        regexp: isRegex,
        replace,
        literal: true,
    })
}

/** The search in a file. Its state and its commands are those of CodeMirror. */
function createPanel(view: EditorView): Panel {
    const [shown, setShown] = createSignal(getSearchQuery(view.state))
    const [count, setCount] = createSignal("")
    let matches: readonly Range[] = []
    let selectFirst = false
    const showCount = () => {
        const current = matchAt(matches, view.state.selection.main)
        setCount(matches.length ? `${current + 1} of ${matches.length}` : "No matches")
        return matches[current]
    }
    const marks = view.plugin(scrollMarks)
    if (marks) {
        marks.onMatches = (found) => {
            matches = found
            const match = showCount()
            if (selectFirst && match && view.root.activeElement === field) {
                view.dispatch({ selection: { anchor: match.from, head: match.to }, scrollIntoView: true, userEvent: "select.search" })
            }
            selectFirst = false
        }
    }

    const change = (query: Query, replace: string) => {
        const next = searchOf(query, replace)
        view.dispatch({ effects: setSearchQuery.of(next) })
        selectFirst = next.valid && view.root.activeElement === field
    }
    const press = (event: KeyboardEvent, isReplacement: boolean) => {
        if (!runScopeHandlers(view, event, "search-panel")) {
            if (event.key !== "Enter" || event.isComposing || !(event.target instanceof HTMLInputElement)) return
            if (isReplacement) replaceNext(view)
            else (event.shiftKey ? findPrevious : findNext)(view)
        }
        event.preventDefault()
    }
    let field!: HTMLInputElement
    const dom = document.createElement("div")
    const destroy = render(
        () => (
            <Fields
                query={queryOf(shown())}
                setQuery={(query) => change(query, shown().replace)}
                replacement={shown().replace}
                setReplacement={(text) => change(queryOf(shown()), text)}
                isReadOnly={view.state.readOnly}
                replaceButtons={<Actions view={view} replace />}
                onReady={(ready) => {
                    field = ready
                    // CodeMirror gives this field the focus.
                    field.setAttribute("main-field", "true")
                }}
                press={press}
                problem={shown().search && !shown().valid ? INVALID : undefined}
            >
                <div class="line">
                    <span class="caption" aria-live="polite">
                        {count()}
                    </span>
                    <div class="line">
                        <Actions view={view} />
                    </div>
                </div>
            </Fields>
        ),
        dom,
    )
    return {
        dom,
        top: true,
        destroy: () => {
            if (marks) marks.onMatches = undefined
            destroy()
        },
        mount: () => field.select(),
        update: ({ state, docChanged, selectionSet }) => {
            const query = getSearchQuery(state)
            if (docChanged || !shown().eq(query)) {
                matches = []
                setCount("")
                setShown(query)
                selectFirst = false
            } else if (selectionSet) {
                selectFirst = false
                if (matches.length) showCount()
            }
        },
    }
}

/** Without `literal`, `\n` would be a line break here, and two characters in the search of the project. */
export const find = search({ top: true, literal: true, createPanel })
