import type { Terminal } from "@xterm/xterm"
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
/** How many rows a step of the wheel scrolls in sai and in most other programs. */
const WHEEL_ROWS = 3

interface Options {
    /** Whether the terminal still has the size of another tab, where the same place is another row. */
    isForeign: () => boolean
    /** How far a finger moves for one step of the wheel, in pixels. 0 while the terminal is hidden. */
    step: () => number
    tap: (at: Touch) => void
    /** Scrolls what was under the finger at first. The steps are positive towards the end. */
    scroll: (steps: number, from: Touch) => void
}

/** Tells taps from swipes. The browser does nothing with either of them by itself, see `touch-action` of the screen. */
export function followFinger(container: EventTarget, { isForeign, step, tap, scroll }: Options) {
    let finger: { from: Touch; isForeign: boolean; isSwipe: boolean; steps: number } | undefined
    const follow = (at: Touch) => {
        if (!finger) return
        const { from } = finger
        if (Math.hypot(at.clientX - from.clientX, at.clientY - from.clientY) > SLACK) finger.isSwipe = true
        const size = step()
        // The page can show something else before the finger lifts.
        if (!finger.isSwipe || size === 0) return
        const steps = Math.trunc((from.clientY - at.clientY) / size)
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
        if (finger && !finger.isSwipe && !finger.isForeign && step() > 0) tap(at)
        finger = undefined
    })
    listen("touchcancel", () => {
        finger = undefined
    })
}

/** Lets xterm.js make of taps and swipes what it makes of clicks and the wheel. `input` says where a tap takes the focus, or everywhere. */
export function followTouch(xterm: Terminal, container: HTMLElement, isForeign: () => boolean, input?: () => Area[] | undefined) {
    const hasMouse = () => xterm.modes.mouseTrackingMode !== "none"
    const screen = () => (xterm.element?.querySelector(".xterm-screen") ?? container).getBoundingClientRect()
    const send = (event: MouseEvent) => xterm.element?.dispatchEvent(event)
    followFinger(container, {
        isForeign,
        step: () => (screen().height / xterm.rows) * (hasMouse() ? WHEEL_ROWS : 1),
        tap: (at) => {
            const { clientX, clientY } = at
            const size = { columns: xterm.cols, rows: xterm.rows }
            const takesFocus = input?.()?.some((area) => isIn(area, at, screen(), size)) ?? true
            // xterm.js focuses its field with every press.
            if (!takesFocus && xterm.textarea) xterm.textarea.focus = () => {}
            for (const name of ["mousedown", "mouseup"]) send(new MouseEvent(name, { clientX, clientY, bubbles: true, cancelable: true }))
            if (xterm.textarea) Reflect.deleteProperty(xterm.textarea, "focus")
        },
        scroll: (steps, { clientX, clientY }) => {
            if (!hasMouse() && xterm.buffer.active.type === "normal") return xterm.scrollLines(steps)
            const wheel = {
                deltaY: Math.sign(steps),
                deltaMode: WheelEvent.DOM_DELTA_LINE,
                clientX,
                clientY,
                bubbles: true,
                cancelable: true,
            }
            for (let step = 0; step < Math.abs(steps); step++) send(new WheelEvent("wheel", wheel))
        },
    })
}
