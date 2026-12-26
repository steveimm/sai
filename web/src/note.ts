import { StateEffect, StateField } from "@codemirror/state"
import { type EditorView, showTooltip, type Tooltip } from "@codemirror/view"

const setNote = StateEffect.define<Tooltip | null>()

/** A short text at a place in the code. It goes when the user does anything else. */
export const notes = StateField.define<Tooltip | null>({
    create: () => null,
    update(note, transaction) {
        const effect = transaction.effects.find((effect) => effect.is(setNote))
        if (effect) return effect.value
        return transaction.docChanged || transaction.selection ? null : note
    },
    provide: (field) => showTooltip.from(field),
})

export function showNote(view: EditorView, pos: number, text: string, kind = "") {
    const create = () => {
        const dom = document.createElement("div")
        dom.className = `cm-note ${kind}`
        dom.textContent = text
        return { dom }
    }
    view.dispatch({ effects: setNote.of({ pos, above: true, create }) })
}
