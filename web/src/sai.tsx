import "@xterm/xterm/css/xterm.css"
import { ClipboardAddon } from "@xterm/addon-clipboard"
import { FitAddon } from "@xterm/addon-fit"
import { type ITheme, Terminal as Xterm } from "@xterm/xterm"
import { createEffect, createSignal, onMount, Show } from "solid-js"
import { followLinks } from "./links.ts"
import { hasRung, setHasRung, showSai, showsSai } from "./panes.ts"
import { pasteText, takePaste } from "./paste.ts"
import { nameIn } from "./paths.ts"
import { connection, listen, project, say, write } from "./server.ts"
import { isDark } from "./theme.ts"
import type { Size } from "./types/Size.ts"
import type { Terminal } from "./types/Terminal.ts"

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

/** Empty when the session has none. */
export const [sessionName, setSessionName] = createSignal("")

let paste = (_: string) => {}

/** Shows sai and puts a text into its input, as if the user had pasted it. */
export function insert(text: string) {
    showSai()
    paste(text)
}

/** The terminal of sai. The server runs sai, and all tabs show the same one. */
export function Sai() {
    let pane!: HTMLElement
    let container!: HTMLDivElement
    const [terminal, setTerminal] = createSignal<Terminal>()

    let focus = () => {}
    const start = () => say({ type: "start" })
    const sayColors = () => say({ type: "colors", isDark: isDark() })

    onMount(() => {
        const font = (name: string) => getComputedStyle(pane).getPropertyValue(name)
        const xterm = new Xterm({
            fontFamily: font("--code-font"),
            fontSize: Number.parseInt(font("--size"), 10),
            theme: themeOf(pane),
            scrollback: 0,
            macOptionIsMeta: true,
        })
        const fit = new FitAddon()
        xterm.loadAddon(fit)
        // A program may copy, but not read what the user has copied elsewhere.
        const copy = (_: unknown, text: string) => navigator.clipboard?.writeText(text).catch(() => {})
        xterm.loadAddon(new ClipboardAddon(undefined, { readText: () => "", writeText: copy }))
        xterm.open(container)

        // A hidden terminal cannot be measured, so it keeps its last size.
        let size: Size | undefined
        const measure = () => {
            const fitting = fit.proposeDimensions()
            if (fitting?.cols && fitting.rows) size = { columns: fitting.cols, rows: fitting.rows }
        }
        // The size is that of the tab that was used last, and only the input of this one counts.
        const use = () => {
            if (size && showsSai() && document.visibilityState === "visible") say({ type: "use", size })
        }
        for (const event of ["focus", "keydown", "pointerdown", "wheel", "paste"]) {
            container.addEventListener(event, use, { capture: true, passive: true })
        }
        // A window that is only visible must not take the terminal from the one in use.
        const useInFront = () => document.hasFocus() && use()
        new ResizeObserver(() => {
            measure()
            useInFront()
        }).observe(container)
        document.addEventListener("visibilitychange", useInFront)
        addEventListener("focus", useInFront)

        followLinks(xterm, container)
        // In a tab of another size, this place is another row by the time sai hears of the press.
        const takeOver = (event: MouseEvent) => {
            const now = terminal()?.size
            if (!size || (now?.columns === size.columns && now.rows === size.rows)) return
            event.preventDefault()
            event.stopPropagation()
            xterm.focus()
        }
        container.addEventListener("mousedown", takeOver, { capture: true })
        focus = () => xterm.focus()
        paste = (text) => {
            use()
            pasteText(xterm, text)
            focus()
        }

        const show = (next: Terminal, isFirst: boolean) => {
            if (terminal()?.isDark !== next.isDark) {
                pane.style.colorScheme = next.isDark ? "dark" : "light"
                xterm.options.theme = themeOf(pane)
            }
            xterm.resize(next.size.columns, next.size.rows)
            setTerminal(next)
            if (!isFirst) return
            xterm.reset()
            measure()
            sayColors()
            if (next.progress !== "waiting") return useInFront()
            use()
            start()
        }
        createEffect(sayColors)
        listen({ terminal: show, output: (bytes) => xterm.write(bytes) })

        xterm.onData(write)
        // A program that has the terminal for a while, such as an editor, has other titles.
        xterm.onTitleChange((title) => {
            const found = /^sai(?: · (.*))?$/.exec(title)
            if (found) setSessionName(found[1] ?? "")
        })
        xterm.onBell(() => setHasRung(!isSeen()))
        xterm.attachCustomKeyEventHandler((event) => {
            if (event.type !== "keydown") return true
            if (event.key === "Enter" && terminal()?.progress === "ended") {
                start()
                return false
            }
            // xterm.js sends the same for enter with and without shift. sai adds a line for alt+enter too.
            if (event.key === "Enter" && event.shiftKey) {
                event.preventDefault()
                write("\x1b\r")
                return false
            }
            // The browser pastes, because sai would take the clipboard of its own computer.
            return !(event.ctrlKey && !event.altKey && event.key === "v")
        })
        container.addEventListener("paste", (event) => takePaste(event, paste, write), { capture: true })

        createEffect(() => {
            if (showsSai()) focus()
            else xterm.blur()
        })
    })

    const isSeen = () => showsSai() && document.hasFocus()
    const look = () => isSeen() && setHasRung(false)
    addEventListener("focus", look)
    createEffect(look)
    createEffect(() => {
        const title = [nameIn(project()?.folder ?? "") || "sai", sessionName()].filter(Boolean).join(" · ")
        document.title = hasRung() ? `● ${title}` : title
    })

    return (
        <section class="sai" ref={pane} hidden={!showsSai()}>
            <div class="screen" ref={container} />
            <Show when={terminal()?.progress === "ended" && connection() === "open"}>
                <button
                    type="button"
                    class="notice"
                    onClick={() => {
                        start()
                        focus()
                    }}
                >
                    sai has ended. <b>enter</b> <span class="dim">start again</span>
                </button>
            </Show>
        </section>
    )
}
