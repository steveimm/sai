import { closeSearchPanel } from "@codemirror/search"
import { StateEffect } from "@codemirror/state"
import { EditorView, showTooltip, type TooltipView } from "@codemirror/view"
import { createSignal, Show } from "solid-js"
import { render } from "solid-js/web"
import { Options } from "../parts/fields.tsx"
import type { Query } from "../types/Query.ts"
import { INVALID, queryOf, searchOf } from "./find.tsx"
import { occurrences, selectOccurrence, setOccurrences } from "./occurrences.ts"
import { pattern } from "./scroll-marks.ts"

function switches(view: EditorView): TooltipView {
    const dom = document.createElement("div")
    dom.className = "fields occurrences"
    const [query, setQuery] = createSignal(view.state.field(occurrences))
    const change = (query: Query) => view.dispatch({ effects: setOccurrences.of(searchOf(query)) })
    const destroy = render(
        () => (
            <Show when={query()}>
                {(current) => (
                    <>
                        <div class="line">
                            <Options query={queryOf(current())} setQuery={change} />
                        </div>
                        <Show when={!current().valid}>
                            <span class="invalid">✗ {INVALID}</span>
                        </Show>
                    </>
                )}
            </Show>
        ),
        dom,
    )
    return { dom, destroy, update: ({ state }) => setQuery(state.field(occurrences)) }
}

const options = [
    occurrences,
    pattern.from(occurrences),
    showTooltip.compute([occurrences, "selection"], (state) =>
        state.field(occurrences) ? { pos: state.selection.main.from, above: true, create: switches } : null,
    ),
    EditorView.theme({
        ".cm-tooltip.occurrences": {
            padding: "2px",
            background: "var(--background)",
            color: "var(--text)",
            border: "1px solid var(--line)",
            font: "var(--size) var(--font)",
        },
    }),
]

export function addSelection(view: EditorView) {
    closeSearchPanel(view)
    if (view.state.field(occurrences, false) === undefined) view.dispatch({ effects: StateEffect.appendConfig.of(options) })
    const next = selectOccurrence(view.state)
    if (next) view.dispatch(next)
}
