import { createEffect, createSignal, onMount, Show } from "solid-js"
import { hasRung, setHasRung, showSai, showsSai } from "../page/panes.ts"
import { isDark } from "../page/theme.ts"
import { createAttempt } from "../parts/attempt.ts"
import { Problem } from "../parts/problem.tsx"
import { nameIn } from "../paths.ts"
import { connection, listen, project, request, say, write } from "../server.ts"
import type { Paste } from "../types/Paste.ts"
import type { Terminal } from "../types/Terminal.ts"
import { encode, inOrder, takePaste } from "./paste.ts"
import { createTerminal } from "./terminal.ts"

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
    const { attempt, problem, setProblem } = createAttempt()
    const input = inOrder(write, (image) =>
        attempt(async () => request("POST", "/api/paste", { image: image ? await encode(image) : null } satisfies Paste)),
    )

    let focus = () => {}
    const start = () => say({ type: "start" })
    const sayColors = () => say({ type: "colors", isDark: isDark() })

    onMount(() => {
        const shared = createTerminal({
            pane,
            container,
            scrollback: 0,
            isShown: showsSai,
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
            xterm.reset()
            shared.measure()
            sayColors()
            if (next.progress !== "waiting") return shared.useInFront()
            shared.use()
            start()
        }
        createEffect(sayColors)
        listen({ terminal: show, output: shared.write })

        xterm.onData(input.write)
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
                input.write("\x1b\r")
                return false
            }
            // The browser pastes, because sai would take the clipboard of its own computer.
            return !(event.ctrlKey && !event.altKey && event.key === "v")
        })
        container.addEventListener("paste", (event) => takePaste(event, paste, input.send), { capture: true })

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
            <Problem text={problem()} close={() => setProblem(undefined)} />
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
