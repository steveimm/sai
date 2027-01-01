import { type Part, percentOf, setSize, sizes } from "./panes.ts"

/** How far an arrow key moves a border, in pixels. */
const STEP = 16

interface Props {
    /** Whether it is between something above and something below. */
    isBelow: boolean
    size: number
    isShown: boolean
    area?: string
    /** Moves it to the right or down by so many pixels. */
    move: (border: HTMLElement, distance: number) => void
}

/** A line that the user can move with the pointer and the arrow keys. */
function Line(props: Props) {
    const drag = (event: PointerEvent & { currentTarget: HTMLElement }) => {
        const border = event.currentTarget
        if (!border.hasPointerCapture(event.pointerId)) return
        const { left, top } = border.getBoundingClientRect()
        props.move(border, props.isBelow ? event.clientY - top : event.clientX - left)
    }
    const press = (event: KeyboardEvent & { currentTarget: HTMLElement }) => {
        const [less, more] = props.isBelow ? ["ArrowUp", "ArrowDown"] : ["ArrowLeft", "ArrowRight"]
        const step = { [less]: -STEP, [more]: STEP }[event.key]
        if (step) props.move(event.currentTarget, step)
    }
    return (
        // biome-ignore lint/a11y/useSemanticElements: no element of HTML is a border that moves
        <div
            class="border"
            role="separator"
            aria-orientation={props.isBelow ? "horizontal" : "vertical"}
            aria-valuenow={props.size}
            tabIndex={0}
            hidden={!props.isShown}
            style={{ inset: props.area }}
            onPointerDown={(event) => event.currentTarget.setPointerCapture(event.pointerId)}
            onPointerMove={drag}
            onKeyDown={press}
        />
    )
}

/** The line next to a pane. It changes the size of the pane, and what is on its other side gets the rest. */
export function Border(props: { pane: Part; isShown: boolean }) {
    const isFirst = () => props.pane === "left" || props.pane === "before"
    const isBelow = () => props.pane === "bottom" || props.pane === "commits"
    const sizeOf = (element: HTMLElement) => (isBelow() ? element.offsetHeight : element.offsetWidth)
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
    return <Line isBelow={isBelow()} size={sizes()[props.pane]} isShown={props.isShown} move={move} />
}

/** The line between two groups of the middle, or between its two parts. */
export function ShareBorder(props: { isBelow: boolean; share: number; area: string; setShare: (share: number) => void }) {
    const move = (border: HTMLElement, distance: number) => {
        const whole = border.parentElement as HTMLElement
        const length = props.isBelow ? whole.clientHeight : whole.clientWidth
        const at = () => (props.isBelow ? border.offsetTop : border.offsetLeft)
        const set = (place: number) => {
            const share = percentOf(Math.max(0, Math.min(place, length)), length)
            if (share !== props.share) props.setShare(share)
        }
        const wanted = Math.round(at() + distance)
        set(wanted)
        // The border stops where a group would get too small, and only then is the share set again.
        if (at() !== wanted) set(at())
    }
    return <Line isBelow={props.isBelow} size={props.share} isShown area={props.area} move={move} />
}
