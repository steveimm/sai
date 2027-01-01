import { createEffect, createSignal, lazy, onMount, Show } from "solid-js"
import { nameOf } from "../page/keys.ts"
import { hasRung, setHasRung, setShowsAgents, showSai, showsSai } from "../page/panes.ts"
import { isPhone } from "../page/phone.ts"
import { isDark } from "../page/theme.ts"
import { nameIn } from "../paths.ts"
import { attach, attached, connection, listen, project, sai, say, sendPart, wholePath, write } from "../server.ts"
import type { FromPage } from "../types/FromPage.ts"
import type { Terminal } from "../types/Terminal.ts"
import { pasteToSai, sendImages, takePaste } from "./paste.ts"
import { createTerminal } from "./terminal.ts"

const KeyRow = lazy(() => import("./key-row.tsx"))
const Message = lazy(() => import("./message.tsx"))

export const nameOfAgent = () => (sai()?.id ? attached()?.name || "sai" : undefined)

/** The file the user asked to add when no agent was attached. */
let mention: { path: string; lines: string } | undefined
const [generation, setGeneration] = createSignal(1)
let paste = (_: string) => {}
let focus = () => {}

export function cancelMention() {
    mention = undefined
}

export function chooseAgent(id?: string) {
    showSai()
    if (attach(id)) setGeneration(generation() + 1)
    else focus()
}

/** Shows sai and names a file or a folder in its input, as if the user had pasted it. `lines` are such as `#10-20`. */
export function addToSai(path: string, lines = "") {
    showSai()
    if (!sai()?.id) {
        mention = { path, lines }
        return setShowsAgents(true)
    }
    const name = sai()?.folder === project()?.folder ? path : wholePath(path)
    paste(`@${/\s/.test(name) ? `"${name}"` : name}${lines} `)
}

/** The terminal of the agent attached to this tab. */
export function Sai() {
    addEventListener("focus", () => isSeen() && setHasRung(false))
    createEffect(() => isSeen() && setHasRung(false))
    createEffect(() => {
        const title = [nameIn(project()?.folder ?? "") || "sai", nameOfAgent()].filter(Boolean).join(" · ")
        document.title = hasRung() ? `● ${title}` : title
    })

    // A new terminal drops any queued output and responses of the old one.
    return (
        <Show when={generation()} keyed>
            {(_key) => <AgentPane />}
        </Show>
    )
}

const isSeen = () => showsSai() && document.hasFocus()

function AgentPane() {
    let pane!: HTMLElement
    let container!: HTMLDivElement
    const [terminal, setTerminal] = createSignal<Terminal>()

    const [shared, setShared] = createSignal<ReturnType<typeof createTerminal>>()

    /** The images and messages that are on their way, in this order, and what follows when one is there. */
    const [sending, setSending] = createSignal<{ type: FromPage["type"]; received?: () => void }[]>([])
    const isSending = (type: FromPage["type"]) => sending().some((message) => message.type === type)
    const announce = (message: FromPage, received?: () => void) => {
        setSending([...sending(), { type: message.type, received }])
        say(message)
    }
    const received = () => {
        const [first, ...others] = sending()
        setSending(others)
        first?.received?.()
    }

    const sayColors = () => say({ type: "colors", isDark: isDark() })

    onMount(() => {
        const shared = setShared(
            createTerminal({
                pane,
                container,
                scrollback: 0,
                isShown: showsSai,
                folder: () => sai()?.folder,
                use: (size) => say({ type: "use", size }),
            }),
        )
        const { xterm } = shared
        focus = () => xterm.focus()

        // Keys and pastes can follow a click on New agent before its terminal has started.
        const pending: Array<() => void> = []
        const send = (action: () => void) => {
            if (terminal()?.progress === "running") action()
            else if (terminal()?.progress !== "ended") pending.push(action)
        }
        const type = (keys: string) => send(() => write(keys))
        paste = (text) => {
            shared.use()
            pasteToSai(type, text)
            focus()
        }
        createEffect(() => {
            if (!sai()?.id || !mention) return
            const { path, lines } = mention
            cancelMention()
            addToSai(path, lines)
        })
        const show = (next: Terminal, isFirst: boolean) => {
            if (terminal()?.isDark !== next.isDark) {
                pane.style.colorScheme = next.isDark ? "dark" : "light"
                shared.recolor()
            }
            xterm.resize(next.size.columns, next.size.rows)
            setTerminal(next)
            if (next.progress === "ended") {
                cancelMention()
                setSending([])
                // The last bytes of a process can still be in the write queue.
                xterm.write("", () => xterm.reset())
                return
            }
            if (isFirst) {
                setSending([])
                xterm.reset()
                shared.measure()
                sayColors()
                if (next.progress === "waiting") shared.use()
                else shared.useInFront()
            }
            if (next.progress === "running") for (const action of pending.splice(0)) action()
        }
        createEffect(sayColors)
        listen({ terminal: show, output: shared.write, received })

        xterm.onData(type)
        xterm.onBell(() => setHasRung(!isSeen()))
        xterm.attachCustomKeyEventHandler((event) => {
            if (event.type !== "keydown") return true
            if (event.key === "Enter" && terminal()?.progress === "ended") {
                // Otherwise, the new sai gets this key too.
                event.preventDefault()
                if (!event.repeat) chooseAgent()
                return false
            }
            // xterm.js sends the same for enter with and without shift. sai adds a line for alt+enter too.
            if (event.key === "Enter" && event.shiftKey) {
                event.preventDefault()
                type("\x1b\r")
                return false
            }
            // The browser pastes, because sai would take the clipboard of its own computer.
            return nameOf(event) !== "ctrl+v"
        })
        container.addEventListener(
            "paste",
            (event) => takePaste(event, paste, (images) => send(() => sendImages(images, announce, sendPart))),
            {
                capture: true,
            },
        )

        // On a phone, the field below has the keyboard. This one still hears a keyboard that is connected.
        createEffect(() => {
            if (xterm.textarea) xterm.textarea.inputMode = isPhone() ? "none" : ""
        })
        createEffect(() => {
            if (showsSai()) focus()
            else xterm.blur()
        })
    })

    return (
        <section class="sai" ref={pane} hidden={!showsSai()}>
            <div class="screen" ref={container} />
            <Show when={isPhone() && shared()}>
                {(shared) => (
                    <>
                        <KeyRow keys={["esc", "tab", "↑", "↓"]} terminal={shared()} />
                        <Message
                            isOff={connection() !== "open" || terminal()?.progress !== "running" || isSending("message")}
                            send={(text, received) => {
                                shared().use()
                                announce({ type: "message", text }, received)
                            }}
                        />
                    </>
                )}
            </Show>
            <Show when={isSending("image") && connection() === "open"}>
                <div class="notice late">Sending the image</div>
            </Show>
            <Show when={terminal()?.progress === "ended" && connection() === "open"}>
                <div class="notice detached">
                    No agent attached
                    <button type="button" class="action" onClick={() => chooseAgent()}>
                        New agent
                    </button>
                    <button type="button" class="action" onClick={() => setShowsAgents(true)}>
                        Attach existing agent
                    </button>
                </div>
            </Show>
        </section>
    )
}
