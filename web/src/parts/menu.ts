export interface Item {
    name: string
    shortcut?: string
    run: () => void
}

/** A place in the window. */
export interface Point {
    x: number
    y: number
}

/** How the menu that is open closes itself, which gives the focus back to where it was. */
let openLeave: (() => void) | undefined

/** The menu that has opened remembers how to close itself, and forgets it when it is gone. */
export function rememberClose(leave: (() => void) | undefined) {
    openLeave = leave
}

/** Closes the menu that is open, if there is one, as a press elsewhere does. */
export function closeMenu() {
    openLeave?.()
}

/** Opens a menu, such as that of a right click. Its code is loaded with the first one, and a press in the meantime gives it up. */
export async function openMenu(at: Point, items: Item[]) {
    const loading = new AbortController()
    for (const name of ["pointerdown", "keydown"]) {
        addEventListener(name, () => loading.abort(), { capture: true, signal: loading.signal })
    }
    const { showMenu } = await import("./menu.tsx")
    if (loading.signal.aborted) return
    loading.abort()
    showMenu(at, items)
}
