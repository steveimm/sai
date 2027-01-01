import { createEffect, createRoot, createSignal } from "solid-js"

/** Below it, Code has no room for its strip, both borders and the least widths of its three panes, see style.css. */
const MAX_WIDTH = 725
/** A phone on its side is wider than that, but lower than a tablet. */
const MAX_HEIGHT = 500
/** Less than any keyboard takes of the page, and more than the bars of a browser that come and go. */
const MIN_KEYBOARD = 120

// A narrow window on a computer is none, also with a touch screen next to the mouse.
const query = matchMedia(`(pointer: coarse) and ((max-width: ${MAX_WIDTH}px) or (max-height: ${MAX_HEIGHT}px))`)
const [isPhone, setPhone] = createSignal(query.matches)
query.addEventListener("change", () => setPhone(query.matches))

export { isPhone }

/** On a phone, a field keeps the focus only with its keyboard. So a dialog must not give it back when it is closed. */
export function leaveField() {
    if (isPhone()) (document.activeElement as HTMLElement | null)?.blur()
}

/** Gives phone.css the kind of the screen and the part of it that the keyboard leaves free, which covers the page without a resize. */
export function followScreen() {
    const { classList, style } = document.documentElement
    createRoot(() => createEffect(() => classList.toggle("phone", isPhone())))
    const screen = visualViewport
    if (!screen) return
    let hasKeyboard = false
    const follow = () => {
        // The user has zoomed in, and looks at a part of the page that stays as it is.
        if (screen.scale !== 1) return
        style.setProperty("--free", `${screen.height}px`)
        style.setProperty("--free-top", `${screen.offsetTop}px`)

        const hadKeyboard = hasKeyboard
        hasKeyboard = isPhone() && document.documentElement.clientHeight - screen.height > MIN_KEYBOARD
        // The user has closed it. With the focus, a tap anywhere could open it again, such as one on the row of keys.
        if (hadKeyboard && !hasKeyboard) leaveField()
    }
    for (const event of ["resize", "scroll"]) screen.addEventListener(event, follow)
    follow()
}
