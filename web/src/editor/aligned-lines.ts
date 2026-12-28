import { getChunks } from "@codemirror/merge"
import { type Range, RangeSet, StateEffect, StateField, type Text } from "@codemirror/state"
import { type BlockInfo, BlockType, Decoration, type DecorationSet, EditorView, WidgetType } from "@codemirror/view"

/** Below this height in pixels, a difference comes from rounding. */
const MIN_SPACE = 0.5

class Space extends WidgetType {
    readonly height: number

    constructor(height: number) {
        super()
        this.height = height
    }
    override eq({ height }: Space) {
        return Math.abs(height - this.height) < MIN_SPACE
    }
    toDOM() {
        const space = document.createElement("div")
        space.style.height = `${this.height}px`
        return space
    }
    override get estimatedHeight() {
        return this.height
    }
}

const border = Decoration.widget({ widget: new Space(0), block: true, side: -1 })

/** Whether there is a block at each line, and not only after the changes. */
const setAtLines = StateEffect.define<boolean>()

/** Those of all lines from the one at `from` to the one at `to`. */
function bordersIn(text: Text, from = 0, to = text.length): Range<Decoration>[] {
    const found: Range<Decoration>[] = []
    for (let next = text.lineAt(from).from; next <= to; next = text.lineAt(next).to + 1) found.push(border.range(next))
    return found
}

/**
 * Empty blocks. Off the screen, CodeMirror estimates the height of all lines between two blocks together.
 * Without one after each change, each space that aligns wrapped lines would change the estimate, and aligning them would never end.
 * In columns of different widths, each line needs one, or the differences of many lines would add up in one place.
 */
export const borders = StateField.define<{ atLines: boolean; set: DecorationSet }>({
    create: () => ({ atLines: false, set: Decoration.none }),
    update({ atLines: before, set }, { state, startState, changes, effects }) {
        const atLines = effects.find((effect) => effect.is(setAtLines))?.value ?? before
        const now = getChunks(state)
        if (atLines && !before) set = Decoration.set(bordersIn(state.doc))
        else if (atLines || !now || (atLines === before && now.chunks === getChunks(startState)?.chunks)) {
            set = set.map(changes)
            // Only the lines that have changed can have none now, or one inside.
            const renew = (_: number, __: number, from: number, to: number) => {
                const { from: filterFrom } = state.doc.lineAt(from)
                const { to: filterTo } = state.doc.lineAt(to)
                set = set.update({ filterFrom, filterTo, filter: () => false, add: bordersIn(state.doc, filterFrom, filterTo) })
            }
            if (atLines) changes.iterChangedRanges(renew)
        } else {
            const ends = now.chunks.map(({ toA, toB }) => (now.side === "a" ? toA : toB))
            set = Decoration.set(ends.filter((end) => end <= state.doc.length).map((end) => border.range(end)))
        }
        return { atLines, set }
    },
    provide: (field) => EditorView.decorations.from(field, ({ set }) => set),
})

const setSpaces = StateEffect.define<DecorationSet>()

/** What is below the lines that have fewer rows here than on the other side. */
export const spaces = StateField.define<DecorationSet>({
    create: () => Decoration.none,
    update: (spaces, { effects, changes }) => effects.find((effect) => effect.is(setSpaces))?.value ?? spaces.map(changes),
    provide: (field) => EditorView.decorations.from(field),
})

/** The line in its block, which also has what stands above and below it. */
export const textOf = (block: BlockInfo) =>
    (Array.isArray(block.type) ? block.type.find(({ type }) => type === BlockType.Text) : undefined) ?? block

/** Where unchanged lines start on both sides: all of them, those that one side draws at least, or those that both do. */
function unchangedLines(a: EditorView, b: EditorView, which: "all" | "either" | "both"): [number, number][] {
    const text = a.state.doc
    const lines: [number, number][] = []
    let [startA, startB] = [0, 0]
    for (const { fromA, toA, toB } of [...(getChunks(a.state)?.chunks ?? []), { fromA: text.length + 1, toA: 0, toB: 0 }]) {
        const distance = startB - startA
        let [first, last] = [startA, fromA]
        if (which !== "all") {
            const [outer, inner] = which === "either" ? [Math.min, Math.max] : [Math.max, Math.min]
            first = Math.max(first, outer(a.viewport.from, b.viewport.from - distance))
            last = Math.min(last, inner(a.viewport.to, b.viewport.to - distance) + 1)
        }
        for (let from = first; from < last; from = text.lineAt(from).to + 1) lines.push([from, from + distance])
        startA = toA
        startB = toB
    }
    return lines
}

/**
 * Gives an unchanged line the same height on both sides. The package aligns only the changes.
 * With `isNew`, all lines have other heights than before. Otherwise, only those that are drawn can have.
 * Without a block at each line, CodeMirror does not know the height of one that is not drawn.
 */
export function alignLines(a: EditorView, b: EditorView, isNew: boolean) {
    const views = [a, b]
    const atLines = a.lineWrapping && a.contentDOM.clientWidth !== b.contentDOM.clientWidth
    for (const view of views) {
        if (view.state.field(borders).atLines !== atLines) view.dispatch({ effects: setAtLines.of(atLines) })
    }
    const lines = unchangedLines(a, b, !atLines ? "both" : isNew ? "all" : "either")
    const texts = lines.map((starts) => views.map((view, side) => textOf(view.lineBlockAt(starts[side]))))
    for (const [side, view] of views.entries()) {
        const add = texts.flatMap((text) => {
            const missing = text[1 - side].height - text[side].height
            if (missing < MIN_SPACE) return []
            return Decoration.widget({ widget: new Space(missing), block: true, side: 1 }).range(text[side].to)
        })
        const [from, to] = [texts[0]?.[side].from ?? 0, texts.at(-1)?.[side].to ?? 0]
        const now = view.state.field(spaces)
        const next = isNew ? Decoration.set(add) : now.update({ filter: (at) => at < from || at > to, add })
        if (!RangeSet.eq([now], [next])) view.dispatch({ effects: setSpaces.of(next) })
    }
}
