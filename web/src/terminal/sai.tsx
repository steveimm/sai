import { createEffect, createSignal, onMount, Show } from "solid-js"
import { nameOf } from "../page/keys.ts"
import { hasRung, setHasRung, showSai, showsSai } from "../page/panes.ts"
import { isDark } from "../page/theme.ts"
import { nameIn } from "../paths.ts"
import { connection, isOwnSai, listen, project, sai, say, sendPart, takeOwnSai, wholePath, write } from "../server.ts"
import type { FromPage } from "../types/FromPage.ts"
import type { Terminal } from "../types/Terminal.ts"
import { sendImages, takePaste } from "./paste.ts"
import { createTerminal } from "./terminal.ts"

/** Empty when the session has none. */
export const [sessionName, setSessionName] = createSignal("")

let paste = (_: string) => {}

/** Shows sai and names a file or a folder in its input, as if the user had pasted it. `lines` are such as `#10-20`. */
export function addToSai(path: string, lines = "") {
    showSai()
    const name = isOwnSai() ? path : wholePath(path)
    paste(`@${/\s/.test(name) ? `"${name}"` : name}${lines} `)
}

/** The terminal of sai. The server runs sai, and all tabs with it show the same one. */
export function Sai() {
    let pane!: HTMLElement
    let container!: HTMLDivElement
    const [terminal, setTerminal] = createSignal<Terminal>()

    /** How many images are on their way. */
    const [sending, setSending] = createSignal(0)
    const announce = (message: FromPage) => {
        setSending(sending() + 1)
        say(message)
    }

    let focus = () => {}
    const start = () => say({ type: "start" })
    /** Whether the sai of this folder starts, also when it has ended. */
    let isWanted = false
    const startAgain = () => {
        if (isOwnSai()) return start()
        isWanted = true
        takeOwnSai()
    }
    const sayColors = () => say({ type: "colors", isDark: isDark() })

    onMount(() => {
        const shared = createTerminal({
            pane,
            container,
            scrollback: 0,
            isShown: showsSai,
            folder: () => sai()?.folder,
            use: (size) => say({ type: "use", size }),
        })
        const { xterm } = shared
        focus = () => xterm.focus()
        paste = shared.paste

        const show = (next: Terminal, isFirst: boolean) => {
            if (terminal()?.isDark !== next.isDark) {
                pane.style.colorScheme = next.isDark ? "dark" : "light"
                shared.recolor()
            }
            xterm.resize(next.size.columns, next.size.rows)
            setTerminal(next)
            if (!isFirst) return
            setSending(0)
            xterm.reset()
            shared.measure()
            sayColors()
            if (next.progress !== "waiting" && !isWanted) return shared.useInFront()
            shared.use()
            isWanted = false
            start()
        }
        createEffect(sayColors)
        listen({ terminal: show, output: shared.write, received: () => setSending(sending() - 1) })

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
                // Otherwise, the new sai gets this key too.
                event.preventDefault()
                startAgain()
                return false
            }
            // xterm.js sends the same for enter with and without shift. sai adds a line for alt+enter too.
            if (event.key === "Enter" && event.shiftKey) {
                event.preventDefault()
                write("\x1b\r")
                return false
            }
            // The browser pastes, because sai would take the clipboard of its own computer.
            return nameOf(event) !== "ctrl+v"
        })
        container.addEventListener("paste", (event) => takePaste(event, paste, (images) => sendImages(images, announce, sendPart)), {
            capture: true,
        })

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
            <Show when={sending() > 0 && connection() === "open"}>
                <div class="notice late">Sending the image</div>
            </Show>
            <Show when={terminal()?.progress === "ended" && connection() === "open"}>
                <button
                    type="button"
                    class="notice"
                    onClick={() => {
                        startAgain()
                        focus()
                    }}
                >
                    sai has ended. <b>enter</b> <span class="dim">start again</span>
                </button>
            </Show>
        </section>
    )
}
