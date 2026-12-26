import {
    acceptCompletion,
    autocompletion,
    CompletionContext,
    type CompletionResult,
    type CompletionSource,
    completionStatus,
    startCompletion,
} from "@codemirror/autocomplete"
import { serverCompletionSource } from "@codemirror/lsp-client"
import { type Extension, Prec, type Text } from "@codemirror/state"
import { type EditorView, keymap } from "@codemirror/view"

/** How long after a key the list is asked for, in milliseconds, as in VS Code. Who types fast never stops for longer. */
const OPEN_AFTER = 10
/** How long the user has to stop typing before a list that is not complete is asked for again, in milliseconds. */
const RENEW_AFTER = 100

/** A newer list, for exactly this place in this text. */
let renewed: { text: Text; at: number; result: CompletionResult } | undefined

/**
 * Many servers say that their list is not complete, and CodeMirror would turn it off after each key until the next one arrives.
 * So it stays, shows what fits, and is only replaced when the server knows something new.
 */
const complete: CompletionSource = async (context) => {
    const { view, state, pos } = context
    if (!view) return null
    if (renewed?.text === state.doc && renewed.at === pos) return renewed.result
    stopRenewing()
    const result = await serverCompletionSource(context)
    return result && keep(result, view)
}

function keep(result: CompletionResult, view: EditorView): CompletionResult {
    if (result.validFor) return result
    const known = new Set(result.options.map((option) => option.label))
    return {
        ...result,
        update: (current, from, to, { state }) => {
            if (!/^\w*$/.test(state.sliceDoc(from, to))) return null
            renew(view, known)
            return { ...current, from, to }
        },
    }
}

let timer: ReturnType<typeof setTimeout> | undefined
/** Counts what makes an older renewal wrong. */
let turn = 0

function stopRenewing() {
    clearTimeout(timer)
    turn++
}

function renew(view: EditorView, known: Set<string>) {
    stopRenewing()
    const own = turn
    timer = setTimeout(async () => {
        const { doc: text, selection } = view.state
        const at = selection.main.head
        const result = await serverCompletionSource(new CompletionContext(view.state, at, true, view))
        const isNow =
            own === turn && view.state.doc === text && view.state.selection.main.head === at && completionStatus(view.state) === "active"
        if (!result || !isNow || result.options.every((option) => known.has(option.label))) return
        renewed = { text, at, result: keep(result, view) }
        startCompletion(view)
    }, RENEW_AFTER)
}

export const completion: Extension = [
    autocompletion({
        override: [complete],
        activateOnTypingDelay: OPEN_AFTER,
        icons: false,
        optionClass: ({ type }) => `cm-kind-${type}`,
    }),
    Prec.highest(keymap.of([{ key: "Tab", run: acceptCompletion }])),
]
