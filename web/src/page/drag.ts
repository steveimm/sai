import { canDrop, type Dragged, dropTab, type Place, type Side, sidesAt } from "./drop.ts"

/** How far the pointer moves until a press is no click any more, in pixels. */
const MIN_DISTANCE = 5

/** The place of a drop, and what it covers on the screen. */
interface Goal {
    place: Place
    area: DOMRect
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
        const places = [...sides, undefined].map((side) => ({ group: Number(element.dataset.group), side }))
        const place = places.find((place) => canDrop(dragged, place))
        return place && { place, area: halfOf(area, place.side) }
    }
}

/**
 * Follows the pointer after a press on a file or a tab, which becomes a drag when it moves.
 * The press can be over already, because this code is loaded with the first one.
 */
export function hold(start: PointerEvent, dragged: Dragged) {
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
        goal = isCancelled ? undefined : goalAt(event, dragged)
        mark.hidden = !goal
        if (!goal) return
        const { x, y, width, height } = goal.area
        mark.style.cssText = `left: ${x}px; top: ${y}px; width: ${width}px; height: ${height}px`
    }
    const end = () => {
        listening.abort()
        // The click that belongs to the release comes right after it.
        setTimeout(() => cover.remove())
    }
    const move = (event: PointerEvent) => {
        if ((event.buttons & 1) === 0) return end()
        const distance = Math.hypot(event.clientX - start.clientX, event.clientY - start.clientY)
        if (!cover.isConnected && distance < MIN_DISTANCE) return
        if (!cover.isConnected) document.body.append(cover)
        look(event)
    }
    const release = (event: PointerEvent) => {
        if (event.button !== 0) return
        // The groups can have changed since the last move.
        if (cover.isConnected) look(event)
        end()
        if (goal) dropTab(dragged, goal.place)
    }
    const cancel = () => {
        isCancelled = true
        goal = undefined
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
