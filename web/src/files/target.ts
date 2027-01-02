import { createSignal, onCleanup, untrack } from "solid-js"
import type { Point } from "../parts/menu.ts"

/** How long something is held over a folder until it opens, as in VS Code. */
const OPEN_AFTER = 500
/** How near to the edge of the list it scrolls, in pixels. Half a row, so that a folder at the top can still be a target. */
const EDGE = 12
/** How far it scrolls at once, in pixels, and how often, in milliseconds. */
const [STEP, EVERY] = [8, 20]

interface Tree {
    view: () => HTMLElement
    /** The folder for what is dropped on an element, which is empty for the project. */
    folderAt: (element: Element) => string
    openFolder: (folder: string) => void
}

/** The folder of the tree that gets what the user is dragging, from the system or from the tree itself. */
export function createTarget({ view, folderAt, openFolder }: Tree) {
    const [target, setTarget] = createSignal<string>()
    let opening: ReturnType<typeof setTimeout> | undefined
    let scrolling: ReturnType<typeof setInterval> | undefined
    const show = (folder: string | undefined) => {
        if (folder === untrack(target)) return
        setTarget(folder)
        clearTimeout(opening)
        if (folder) opening = setTimeout(() => openFolder(folder), OPEN_AFTER)
    }
    /** Shows where a drop at a point goes, and scrolls near the edges. Without a point, the drag is over or elsewhere. */
    const pointAt = (at?: Point, canTake = (_: string) => true) => {
        clearInterval(scrolling)
        // The cover of a drag lies above the tree.
        const elementAt = () => at && document.elementsFromPoint(at.x, at.y).find((element) => view().contains(element))
        const look = () => {
            const element = elementAt()
            const folder = element && folderAt(element)
            show(folder !== undefined && canTake(folder) ? folder : undefined)
        }
        look()
        const list = view().querySelector(".rows")
        if (!at || !list || !elementAt()) return
        const { top, bottom } = list.getBoundingClientRect()
        const step = at.y < top + EDGE ? -STEP : at.y > bottom - EDGE ? STEP : 0
        if (step === 0) return
        scrolling = setInterval(() => {
            list.scrollTop += step
            look()
        }, EVERY)
    }
    onCleanup(() => pointAt())
    return { target, pointAt }
}
