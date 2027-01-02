import type { Point } from "../parts/menu.ts"
import { canDrop, type Destination, type Dragged, dropTab, type Side, sidesAt } from "./drop.ts"

/** How far the pointer moves until a press is no click any more, in pixels. */
const MIN_DISTANCE = 5

/** Where a drop goes, and what it covers on the screen. */
interface Goal {
    to: Destination
    area: DOMRect
}

/** Another place that takes what is dragged, next to the groups of the middle. */
export interface Place {
    /** Shows where a drop goes. Without a point, the drag is over or elsewhere. */
    pointAt: (at?: Point) => void
    /** Takes the drop, where `pointAt` has shown it last. */
    drop: () => void
}

function halfOf({ x, y, width, height }: DOMRect, side: Side | undefined): DOMRect {
    if (side === "left" || side === "right") return new DOMRect(side === "left" ? x : x + width / 2, y, width / 2, height)
    if (side === "top" || side === "bottom") return new DOMRect(x, side === "top" ? y : y + height / 2, width, height / 2)
    return new DOMRect(x, y, width, height)
}

/** Where a drop goes at a point. An edge where no group fits counts as the middle of its group, and so do the tabs. */
function goalAt({ clientX, clientY }: PointerEvent, dragged: Dragged): Goal | undefined {
    for (const element of document.querySelectorAll<HTMLElement>("[data-group]")) {
        const area = element.getBoundingClientRect()
        const isInside = clientX >= area.left && clientX < area.right && clientY >= area.top && clientY < area.bottom
        if (!isInside) continue
        const isText = clientY >= (element.querySelector(".views")?.getBoundingClientRect().top ?? 0)
        const sides = isText ? sidesAt((clientX - area.left) / area.width, (clientY - area.top) / area.height) : []
        const targets = [...sides, undefined].map((side) => ({ group: Number(element.dataset.group), side }))
        const to = targets.find((target) => canDrop(dragged, target))
        return to && { to, area: halfOf(area, to.side) }
    }
}

/**
 * Follows the pointer after a press on a file or a tab, which becomes a drag when it moves. Without `dragged`, no group takes it.
 * The press can be over already, because this code is loaded with the first one.
 */
export function hold(start: PointerEvent, dragged: Dragged | undefined, place?: Place) {
    // A finger scrolls the list.
    if (start.button !== 0 || start.pointerType !== "mouse") return
    const listening = new AbortController()
    /** It lies over the page, so nothing below the pointer notices the drag, and the release is no click on what was pressed. */
    const cover = document.createElement("div")
    const mark = cover.appendChild(document.createElement("div"))
    cover.className = "drag"
    mark.className = "goal"
    let goal: Goal | undefined
    let isCancelled = false

    const look = (event: PointerEvent) => {
        goal = isCancelled || !dragged ? undefined : goalAt(event, dragged)
        mark.hidden = !goal
        if (!goal) return
        const { x, y, width, height } = goal.area
        mark.style.cssText = `left: ${x}px; top: ${y}px; width: ${width}px; height: ${height}px`
    }
    const end = () => {
        listening.abort()
        place?.pointAt()
        // The click that belongs to the release comes right after it.
        setTimeout(() => cover.remove())
    }
    const move = (event: PointerEvent) => {
        if ((event.buttons & 1) === 0) return end()
        const distance = Math.hypot(event.clientX - start.clientX, event.clientY - start.clientY)
        if (!cover.isConnected && distance < MIN_DISTANCE) return
        if (!cover.isConnected) document.body.append(cover)
        look(event)
        place?.pointAt(isCancelled || goal ? undefined : { x: event.clientX, y: event.clientY })
    }
    const release = (event: PointerEvent) => {
        if (event.button !== 0) return
        // The groups can have changed since the last move.
        if (cover.isConnected) look(event)
        // In the other place, what the user has seen counts, because its rows can move at any time.
        if (!goal) place?.drop()
        end()
        if (dragged && goal) dropTab(dragged, goal.to)
    }
    const cancel = () => {
        isCancelled = true
        goal = undefined
        place?.pointAt()
        mark.hidden = true
    }
    const press = (event: KeyboardEvent) => {
        if (event.key !== "Escape" || !cover.isConnected) return
        event.preventDefault()
        event.stopPropagation()
        cancel()
    }
    const { signal } = listening
    addEventListener("pointermove", move, { signal })
    addEventListener("pointerup", release, { signal })
    addEventListener("pointerdown", end, { capture: true, signal })
    addEventListener("pointercancel", end, { signal })
    addEventListener("blur", cancel, { signal })
    addEventListener("keydown", press, { capture: true, signal })
}
