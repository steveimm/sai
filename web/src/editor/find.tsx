import {
    closeSearchPanel,
    findNext,
    findPrevious,
    getSearchQuery,
    replaceAll,
    replaceNext,
    SearchQuery,
    search,
    selectMatches,
    setSearchQuery,
} from "@codemirror/search"
import { type EditorView, type Panel, runScopeHandlers } from "@codemirror/view"
import ArrowDown from "lucide-solid/icons/arrow-down"
import ArrowUp from "lucide-solid/icons/arrow-up"
import ListChecks from "lucide-solid/icons/list-checks"
import Replace from "lucide-solid/icons/replace"
import ReplaceAll from "lucide-solid/icons/replace-all"
import X from "lucide-solid/icons/x"
import { createSignal } from "solid-js"
import { render } from "solid-js/web"
import { Button } from "../parts/button.tsx"
import { Fields } from "../parts/fields.tsx"
import type { Query } from "../types/Query.ts"

/** The search in a file. Its state and its commands are those of CodeMirror. */
function createPanel(view: EditorView): Panel {
    const [shown, setShown] = createSignal(getSearchQuery(view.state))
    const query = (): Query => {
        const { search, caseSensitive, wholeWord, regexp } = shown()
        return { text: search, isCaseSensitive: caseSensitive, isWholeWord: wholeWord, isRegex: regexp }
    }
    const change = ({ text, isCaseSensitive, isWholeWord, isRegex }: Query, replace: string) => {
        const next = { search: text, caseSensitive: isCaseSensitive, wholeWord: isWholeWord, regexp: isRegex, replace, literal: true }
        view.dispatch({ effects: setSearchQuery.of(new SearchQuery(next)) })
    }
    const press = (event: KeyboardEvent, isReplacement: boolean) => {
        if (!runScopeHandlers(view, event, "search-panel")) {
            if (event.key !== "Enter" || event.isComposing || !(event.target instanceof HTMLInputElement)) return
            if (isReplacement) replaceNext(view)
            else (event.shiftKey ? findPrevious : findNext)(view)
        }
        event.preventDefault()
    }
    const button = (name: string, icon: typeof X, run: (view: EditorView) => boolean, shortcut?: string) => (
        <Button name={name} icon={icon} size={16} shortcut={shortcut} press={() => run(view)} />
    )

    const selectAll = () => {
        view.focus()
        return selectMatches(view)
    }

    let field!: HTMLInputElement
    const dom = document.createElement("div")
    const destroy = render(
        () => (
            <Fields
                query={query()}
                setQuery={(query) => change(query, shown().replace)}
                replacement={shown().replace}
                setReplacement={(text) => change(query(), text)}
                isReadOnly={view.state.readOnly}
                replaceButtons={
                    <>
                        {button("Replace", Replace, replaceNext, "enter")}
                        {button("Replace all", ReplaceAll, replaceAll)}
                    </>
                }
                onReady={(ready) => {
                    field = ready
                    // CodeMirror gives this field the focus.
                    field.setAttribute("main-field", "true")
                }}
                press={press}
                problem={shown().search && !shown().valid ? "Invalid regular expression" : undefined}
            >
                {button("Previous", ArrowUp, findPrevious, "shift+enter")}
                {button("Next", ArrowDown, findNext, "enter")}
                {button("Select all", ListChecks, selectAll)}
                {button("Close", X, closeSearchPanel, "esc")}
            </Fields>
        ),
        dom,
    )
    return {
        dom,
        top: true,
        destroy,
        mount: () => field.select(),
        update: ({ transactions }) => {
            const effects = transactions.flatMap((transaction) => transaction.effects)
            for (const effect of effects) if (effect.is(setSearchQuery)) setShown(effect.value)
        },
    }
}

/** Without `literal`, `\\n` would be a line break here, and two characters in the search of the project. */
export const find = search({ top: true, literal: true, createPanel })
