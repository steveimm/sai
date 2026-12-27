import { type Part, setSize, sizes } from "./panes.ts"

/** How far an arrow key moves a border, in pixels. */
const STEP = 16

/** The line next to a pane. It changes the size of the pane, and what is on its other side gets the rest. */
export function Border(props: { pane: Part; isShown: boolean }) {
    const isFirst = () => props.pane === "left"
    const isBelow = () => props.pane === "bottom" || props.pane === "commits"
    const sizeOf = (element: HTMLElement) => (isBelow() ? element.offsetHeight : element.offsetWidth)
    const resize = (border: HTMLElement, change: (pane: HTMLElement) => number) => {
        const neighbors = [border.previousElementSibling, border.nextElementSibling] as HTMLElement[]
        const [pane, other] = isFirst() ? neighbors : neighbors.reverse()
        const { minWidth, minHeight } = getComputedStyle(other)
        const room = sizeOf(other) - Number.parseFloat(isBelow() ? minHeight : minWidth)
        setSize(props.pane, Math.max(0, Math.min(change(pane), sizeOf(pane) + room)))
        // The pane does not get smaller than style.css allows.
        setSize(props.pane, sizeOf(pane))
    }
    const drag = (event: PointerEvent & { currentTarget: HTMLElement }) => {
        if (!event.currentTarget.hasPointerCapture(event.pointerId)) return
        resize(event.currentTarget, (pane) => {
            const { left, right, bottom } = pane.getBoundingClientRect()
            if (isBelow()) return bottom - event.clientY
            return isFirst() ? event.clientX - left : right - event.clientX
        })
    }
    const press = (event: KeyboardEvent & { currentTarget: HTMLElement }) => {
        const [less, more] = isBelow() ? ["ArrowUp", "ArrowDown"] : ["ArrowLeft", "ArrowRight"]
        const step = { [less]: -STEP, [more]: STEP }[event.key]
        if (step) resize(event.currentTarget, (pane) => sizeOf(pane) + (isFirst() ? step : -step))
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
