import { type Part, setSize, sizes } from "./panes.ts"

/** How far an arrow key moves a border, in pixels. */
const STEP = 16

/** The line next to a pane. It changes the size of the pane, and what is on its other side gets the rest. */
export function Border(props: { pane: Part; isShown: boolean }) {
    const isFirst = () => props.pane === "left" || props.pane === "before"
    const isBelow = () => props.pane === "bottom" || props.pane === "commits"
    const sizeOf = (element: HTMLElement) => (isBelow() ? element.offsetHeight : element.offsetWidth)
    /** Moves it to the right or down by so many pixels. */
    const move = (border: HTMLElement, distance: number) => {
        const neighbors = [border.previousElementSibling, border.nextElementSibling] as HTMLElement[]
        const [pane, other] = isFirst() ? neighbors : neighbors.reverse()
        const { minWidth, minHeight } = getComputedStyle(other)
        const both = sizeOf(pane) + sizeOf(other)
        const max = both - Number.parseFloat(isBelow() ? minHeight : minWidth)
        const size = sizeOf(pane) + (isFirst() ? distance : -distance)
        const set = Math.max(0, Math.min(size, max))
        setSize(props.pane, set, both)
        // The pane does not get smaller than style.css allows, and only then is the size set again.
        const settled = sizeOf(pane)
        if (settled !== set) setSize(props.pane, settled, both)
    }
    const drag = (event: PointerEvent & { currentTarget: HTMLElement }) => {
        const border = event.currentTarget
        if (!border.hasPointerCapture(event.pointerId)) return
        const { left, top } = border.getBoundingClientRect()
        move(border, isBelow() ? event.clientY - top : event.clientX - left)
    }
    const press = (event: KeyboardEvent & { currentTarget: HTMLElement }) => {
        const [less, more] = isBelow() ? ["ArrowUp", "ArrowDown"] : ["ArrowLeft", "ArrowRight"]
        const step = { [less]: -STEP, [more]: STEP }[event.key]
        if (step) move(event.currentTarget, step)
    }
    return (
        // biome-ignore lint/a11y/useSemanticElements: no element of HTML is a border that moves
        <div
            class="border"
            role="separator"
            aria-orientation={isBelow() ? "horizontal" : "vertical"}
            aria-valuenow={sizes()[props.pane]}
            tabIndex={0}
            hidden={!props.isShown}
            onPointerDown={(event) => event.currentTarget.setPointerCapture(event.pointerId)}
            onPointerMove={drag}
            onKeyDown={press}
        />
    )
}
