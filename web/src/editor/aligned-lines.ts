import { getChunks } from "@codemirror/merge"
import { type EditorState, type Range, RangeSet, StateEffect, StateField } from "@codemirror/state"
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

/**
 * An empty block after each change. Off the screen, CodeMirror estimates the height of all lines between two blocks together.
 * Without these, each space that aligns wrapped lines would change the estimate, and aligning them would never end.
 */
export const borders = StateField.define<DecorationSet>({
    create: () => Decoration.none,
    update: (borders, { state, startState, changes }) => {
        const now = getChunks(state)
        if (!now || now.chunks === getChunks(startState)?.chunks) return borders.map(changes)
        const ends = now.chunks.map(({ toA, toB }) => (now.side === "a" ? toA : toB))
        return Decoration.set(ends.filter((end) => end <= state.doc.length).map((end) => border.range(end)))
    },
    provide: (field) => EditorView.decorations.from(field),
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

/** Finds where an unchanged line is on the other side, for lines in their order. */
function partners(state: EditorState) {
    const chunks = getChunks(state)?.chunks ?? []
    let index = 0
    return (position: number) => {
        while (index < chunks.length && chunks[index].toA <= position) index++
        if (index < chunks.length && chunks[index].fromA <= position) return
        const above = chunks[index - 1]
        return above ? position - above.toA + above.toB : position
    }
}

const spaceBelow = (position: number, height: number) =>
    Decoration.widget({ widget: new Space(height), block: true, side: 1 }).range(position)

/** What wrapped lines probably need, by their length. A large difference in one place would leave one side empty when it comes on screen. */
function estimate(a: EditorView, b: EditorView): DecorationSet[] {
    const [inA, inB]: Range<Decoration>[][] = [[], []]
    const [columnsA, columnsB] = [a, b].map((view) => Math.max(1, Math.floor(view.contentDOM.clientWidth / view.defaultCharacterWidth)))
    if (a.lineWrapping && columnsA !== columnsB) {
        const partnerOf = partners(a.state)
        let from = 0
        for (const { length } of a.state.doc.iterLines()) {
            const missing = Math.ceil(length / columnsB) - Math.ceil(length / columnsA)
            const partner = missing === 0 ? undefined : partnerOf(from)
            const height = Math.abs(missing) * a.defaultLineHeight
            if (partner !== undefined)
                missing > 0 ? inA.push(spaceBelow(from + length, height)) : inB.push(spaceBelow(partner + length, height))
            from += length + 1
        }
    }
    return [inA, inB].map((found) => Decoration.set(found))
}

/**
 * Gives an unchanged line the same height on both sides. The package aligns only the changes.
 * In columns of different widths, a wrapped line has more rows on one side. With `isNew`, the widths are other ones than before.
 * Lines that are not drawn on both sides keep their space, or what is on screen would move while the user scrolls.
 */
export function alignLines(a: EditorView, b: EditorView, isNew: boolean) {
    const others = new Map(b.viewportLineBlocks.map(textOf).map((line) => [line.from, line]))
    const partnerOf = partners(a.state)
    const pairs = a.viewportLineBlocks.map(textOf).flatMap((line) => {
        const other = others.get(partnerOf(line.from) ?? -1)
        return other ? [[line, other]] : []
    })
    const estimates = isNew ? estimate(a, b) : undefined
    for (const [index, view] of [a, b].entries()) {
        const [first, last] = [pairs[0]?.[index], pairs.at(-1)?.[index]]
        if (!first || !last) return
        const add = pairs.flatMap((pair) => {
            const missing = pair[1 - index].height - pair[index].height
            return missing < MIN_SPACE ? [] : spaceBelow(pair[index].to, missing)
        })
        const now = view.state.field(spaces)
        const next = (estimates?.[index] ?? now).update({ filter: (at) => at < first.from || at > last.to, add })
        if (!RangeSet.eq([now], [next])) view.dispatch({ effects: setSpaces.of(next) })
    }
}
