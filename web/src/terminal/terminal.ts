import "@xterm/xterm/css/xterm.css"
import { ClipboardAddon } from "@xterm/addon-clipboard"
import { FitAddon } from "@xterm/addon-fit"
import { type ITheme, Terminal as Xterm } from "@xterm/xterm"
import { onCleanup } from "solid-js"
import { project } from "../server.ts"
import type { Area } from "../types/Area.ts"
import type { Size } from "../types/Size.ts"
import { createCtrl } from "./extra-keys.ts"
import { followLinks } from "./links.ts"
import { pasteText } from "./paste.ts"
import { followTouch, isIn } from "./touch.ts"
import { saiWidths } from "./widths.ts"

const COLORS = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"] as const

/** The colors of style.css, light or dark as this element has them. */
function themeOf(element: HTMLElement): ITheme {
    const probe = element.appendChild(document.createElement("span"))
    const color = (name: string) => {
        probe.style.color = `var(--${name})`
        return getComputedStyle(probe).color
    }
    const theme: ITheme = { background: color("background"), foreground: color("text"), cursor: color("text") }
    theme.cursorAccent = theme.background
    theme.selectionBackground = color("selected")
    for (const name of COLORS) {
        const value = color(name === "blue" ? "accent" : name)
        theme[name] = value
        theme[`bright${name[0].toUpperCase()}${name.slice(1)}` as "brightRed"] = value
    }
    theme.brightBlack = color("dim")
    probe.remove()
    return theme
}

/**
 * xterm.js does the work of these sequences as often as their number says: scroll, insert and delete lines, tabs, and repeat.
 * It ends that of all others at the edge of the screen. A file can have any number, and programs say 999 for "all".
 */
const REPEATING = ["S", "T", "L", "M", "I", "Z", "b"]
const MAX_REPEATED = 1000
/** Between two pieces of output, in bytes, the page can do something else. */
const PIECE = 1024
/** How many rows a step of the wheel scrolls in sai and in most other programs. */
const WHEEL_ROWS = 3

interface Options {
    /** Has the font and the colors. */
    pane: HTMLElement
    container: HTMLElement
    /** How many lines stay above the screen. */
    scrollback: number
    isShown: () => boolean
    /** Tells the server that this tab is used now, and which size fits here. */
    use: (size: Size) => void
    /** Whether what the program copies now goes to the clipboard. */
    canCopy?: () => boolean
    /** The folder of the program, when it is not that of the page. */
    folder?: () => string | undefined
    /** Where a tap takes the focus, which opens the keyboard. Without it, every tap does, and with null none. */
    input?: () => Area | null | undefined
}

/** A terminal whose program the server runs, and which all tabs of the browser show. It has the size of the tab that was used last. */
export function createTerminal({ pane, container, scrollback, isShown, use: say, canCopy = () => true, folder, input }: Options) {
    const font = (name: string) => getComputedStyle(pane).getPropertyValue(name)
    const xterm = new Xterm({
        fontFamily: font("--code-font"),
        fontSize: Number.parseInt(font("--size"), 10),
        theme: themeOf(pane),
        scrollback,
        macOptionIsMeta: true,
        // For `unicode`.
        allowProposedApi: true,
    })
    xterm.unicode.register(saiWidths)
    xterm.unicode.activeVersion = saiWidths.version
    const fit = new FitAddon()
    xterm.loadAddon(fit)
    // A program may copy, but not read what the user has copied elsewhere.
    const copy = async (_: unknown, text: string) => {
        if (canCopy()) await navigator.clipboard?.writeText(text).catch(() => {})
    }
    xterm.loadAddon(new ClipboardAddon(undefined, { readText: () => "", writeText: copy }))
    for (const final of REPEATING) {
        // Without an answer that it is done, xterm.js does it itself.
        xterm.parser.registerCsiHandler({ final }, ([count]) => Number(count) > MAX_REPEATED)
    }
    xterm.open(container)

    // A hidden terminal cannot be measured, so it keeps its last size.
    let size: Size | undefined
    const measure = () => {
        const fitting = fit.proposeDimensions()
        if (fitting?.cols && fitting.rows) size = { columns: fitting.cols, rows: fitting.rows }
    }
    // Only the input of the tab that was used last counts.
    const use = () => {
        if (size && isShown() && document.visibilityState === "visible") say(size)
    }
    // A window that is only visible must not take the terminal from the one in use.
    const useInFront = () => document.hasFocus() && use()

    const end = new AbortController()
    const { signal } = end
    for (const event of ["focus", "keydown", "pointerdown", "wheel", "paste"]) {
        container.addEventListener(event, use, { capture: true, passive: true })
    }
    const observer = new ResizeObserver(() => {
        measure()
        useInFront()
    })
    observer.observe(container)
    document.addEventListener("visibilitychange", useInFront, { signal })
    addEventListener("focus", useInFront, { signal })
    onCleanup(() => {
        end.abort()
        observer.disconnect()
        xterm.dispose()
    })

    followLinks(xterm, container, signal, folder ?? (() => project()?.folder))
    // In a tab of another size, this place is another row by the time the program hears of the press.
    const isForeign = () => size !== undefined && (xterm.cols !== size.columns || xterm.rows !== size.rows)
    const takeOver = (event: MouseEvent) => {
        if (!isForeign()) return
        event.preventDefault()
        event.stopPropagation()
        xterm.focus()
    }
    container.addEventListener("mousedown", takeOver, { capture: true })

    // xterm.js makes of a tap and a swipe what it makes of a click and the wheel.
    const hasMouse = () => xterm.modes.mouseTrackingMode !== "none"
    const screen = () => (xterm.element?.querySelector(".xterm-screen") ?? container).getBoundingClientRect()
    const send = (event: MouseEvent) => xterm.element?.dispatchEvent(event)
    followTouch(container, {
        isForeign,
        step: () => (screen().height / xterm.rows) * (hasMouse() ? WHEEL_ROWS : 1),
        tap: (at) => {
            const { clientX, clientY } = at
            const area = input?.()
            const takesFocus = area === undefined || (area && isIn(area, at, screen(), { columns: xterm.cols, rows: xterm.rows }))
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

    const ctrl = createCtrl()
    return {
        xterm,
        ctrl,
        /** Hears what the user types, and what xterm.js answers to the program. */
        onKeys: (hear: (keys: string) => void) => xterm.onData((keys) => hear(ctrl.apply(keys))),
        measure,
        use,
        useInFront,
        write: (output: Uint8Array, done?: () => void) => {
            for (let at = 0; at < output.length; at += PIECE) xterm.write(output.subarray(at, at + PIECE))
            if (done) xterm.write("", done)
        },
        /** After the colors of the pane have changed. */
        recolor: () => {
            xterm.options.theme = themeOf(pane)
        },
        paste: (text: string) => {
            use()
            pasteText(xterm, text)
            xterm.focus()
        },
    }
}
