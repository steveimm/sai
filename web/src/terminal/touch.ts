import type { Area } from "../types/Area.ts"
import type { Size } from "../types/Size.ts"

/** Whether a place on the page is in this part of a terminal, whose text fills `screen`. */
export function isIn(area: Area, { clientX, clientY }: Pick<Touch, "clientX" | "clientY">, screen: DOMRect, size: Size): boolean {
    const column = Math.floor(((clientX - screen.x) / screen.width) * size.columns)
    const row = Math.floor(((clientY - screen.y) / screen.height) * size.rows)
    return column >= area.column && column < area.column + area.columns && row >= area.row && row < area.row + area.rows
}

/** How far a finger can move in a tap, in pixels. */
const SLACK = 10

interface Options {
    /** Whether the terminal still has the size of another tab, where the same place is another row. */
    isForeign: () => boolean
    /** How far a finger moves for one step of the wheel, in pixels. */
    step: () => number
    tap: (at: Touch) => void
    /** Scrolls what was under the finger at first. The steps are positive towards the end. */
    scroll: (steps: number, from: Touch) => void
}

/** Tells taps from swipes. The browser does nothing with either of them by itself, see `touch-action` of the screen. */
export function followTouch(container: EventTarget, { isForeign, step, tap, scroll }: Options) {
    let finger: { from: Touch; isForeign: boolean; isSwipe: boolean; steps: number } | undefined
    const follow = (at: Touch) => {
        if (!finger) return
        const { from } = finger
        if (Math.hypot(at.clientX - from.clientX, at.clientY - from.clientY) > SLACK) finger.isSwipe = true
        if (!finger.isSwipe) return
        const steps = Math.trunc((from.clientY - at.clientY) / step())
        if (steps !== finger.steps) scroll(steps - finger.steps, from)
        finger.steps = steps
    }
    const listen = (name: string, hear: (event: TouchEvent) => void) => {
        const hearFirst = (event: Event) => {
            // xterm.js has gestures of its own, which scroll without the program.
            event.stopPropagation()
            hear(event as TouchEvent)
        }
        container.addEventListener(name, hearFirst, { capture: true, passive: false })
    }

    listen("touchstart", ({ touches }) => {
        // A second finger ends both, until all are lifted.
        finger = touches.length === 1 ? { from: touches[0], isForeign: isForeign(), isSwipe: false, steps: 0 } : undefined
    })
    listen("touchmove", ({ touches }) => follow(touches[0]))
    listen("touchend", (event) => {
        // Otherwise, the browser would add a click.
        event.preventDefault()
        const [at] = event.changedTouches
        follow(at)
        // The first tap after another tab only takes its size over, which `pointerdown` has done.
        if (finger && !finger.isSwipe && !finger.isForeign) tap(at)
        finger = undefined
    })
    listen("touchcancel", () => {
        finger = undefined
    })
}
