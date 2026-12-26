import { StateEffect, StateField } from "@codemirror/state"
import { type EditorView, type Tooltip, showTooltip as tooltips } from "@codemirror/view"

const setNote = StateEffect.define<Tooltip | null>()

/** A short text at a place in the code. It goes when the user does anything else. */
export const notes = StateField.define<Tooltip | null>({
    create: () => null,
    update(note, transaction) {
        const effect = transaction.effects.find((effect) => effect.is(setNote))
        if (effect) return effect.value
        return transaction.docChanged || transaction.selection ? null : note
    },
    provide: (field) => tooltips.from(field),
})

export function showNote(view: EditorView, pos: number, text: string, kind = "") {
    const dom = document.createElement("div")
    dom.className = `cm-note ${kind}`
    dom.textContent = text
    showTooltip(view, pos, () => ({ dom }))
}

export function showTooltip(view: EditorView, pos: number, create: Tooltip["create"]) {
    view.dispatch({ effects: setNote.of({ pos, above: true, create }) })
}

export const closeNote = (view: EditorView) => view.dispatch({ effects: setNote.of(null) })
