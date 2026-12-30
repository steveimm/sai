import { SearchQuery, setSearchQuery } from "@codemirror/search"
import { EditorSelection, type EditorState, StateEffect, StateField, type TransactionSpec } from "@codemirror/state"

/** The first selection stays the query, even when a later one has another case or matches another part of a pattern. */
export const setOccurrences = StateEffect.define<SearchQuery | null>()
export const occurrences = StateField.define<SearchQuery | null>({
    create: () => null,
    update(query, transaction) {
        for (const effect of transaction.effects) {
            if (effect.is(setOccurrences)) return effect.value
            if (effect.is(setSearchQuery)) return null
        }
        return transaction.selection || transaction.docChanged ? null : query
    },
})

/** Add the next match, wrapping once and skipping all ranges that already have a cursor. */
export function selectOccurrence(state: EditorState): TransactionSpec | undefined {
    const { main, ranges } = state.selection
    const expand = ranges.some((range) => range.empty)
    const selection = expand
        ? EditorSelection.create(
              ranges.map((range) => state.wordAt(range.head) ?? range),
              state.selection.mainIndex,
          )
        : state.selection
    let query = state.field(occurrences)
    if (!query) {
        const { from, to } = selection.main
        const search = state.sliceDoc(from, to)
        if (!search || !selection.ranges.every((range) => state.sliceDoc(range.from, range.to) === search)) {
            return expand ? { selection } : undefined
        }
        const word = state.wordAt(from)
        const wholeWord = word?.from === from && word.to === to
        query = new SearchQuery({ search, caseSensitive: true, wholeWord, literal: true })
    }

    if (!query.valid) return
    const effects = setOccurrences.of(query)
    if (expand) return { selection, effects }

    for (const [start, end] of [
        [main.to, state.doc.length],
        [0, main.from],
    ]) {
        const cursor = query.getCursor(state, start, end)
        let index = 0
        for (let next = cursor.next(); !next.done; next = cursor.next()) {
            const { from, to } = next.value
            if (from === to) continue
            while (index < ranges.length && ranges[index].to <= from) index++
            if (index < ranges.length && ranges[index].from < to) continue
            const selection = state.selection.addRange(EditorSelection.range(from, to))
            return { selection, effects, scrollIntoView: true, userEvent: "select.search" }
        }
    }
    return { effects }
}
