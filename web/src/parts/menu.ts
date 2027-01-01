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
