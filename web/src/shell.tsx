import { createEffect, onCleanup, onMount } from "solid-js"
import { mayTakeFocus } from "./focus.ts"
import { nameOf } from "./keys.ts"
import { showsBottom } from "./panes.ts"
import { takePaste } from "./paste.ts"
import { connection, openSocket, RETRY } from "./server.ts"
import { createTerminal } from "./terminal.ts"
import { goOn, setWantsFocus, shownTab, wantsFocus } from "./terminals.ts"
import { isDark } from "./theme.ts"
import type { FromPage } from "./types/FromPage.ts"
import type { ToPage } from "./types/ToPage.ts"

const SCROLLBACK = 5000
/** After how many bytes the page says that it has shown them. The server stops when too many are on their way. */
const CONFIRM_AFTER = 32 << 10
/** Many programs choose colors for a dark terminal only. */
const CONTRAST = 4.5

/** A terminal with a shell. It is made when it is shown for the first time, and gets the end of the output then. */
export default function ShellView(props: { id: string }) {
    let container!: HTMLDivElement
    const isShown = () => showsBottom() && shownTab() === props.id

    onMount(() => {
        let current: WebSocket | undefined
        /** The same one after the login. */
        let socket: WebSocket | undefined
        let retry: ReturnType<typeof setTimeout> | undefined
        /** Whether xterm.js reads an old output. Nobody waits for its answers any more, and the shell would take them for keys. */
        let isOld = false
        let unconfirmed = 0

        const say = (message: FromPage) => socket?.send(JSON.stringify(message))
        const terminal = createTerminal({
            pane: container,
            container,
            scrollback: SCROLLBACK,
            isShown,
            use: (size) => say({ type: "use", size }),
            canCopy: () => !isOld,
        })
        const { xterm } = terminal
        xterm.options.minimumContrastRatio = CONTRAST
        createEffect(() => {
            isDark()
            terminal.recolor()
        })
        createEffect(() => {
            if (!isShown() || wantsFocus() !== props.id) return
            setWantsFocus(undefined)
            if (mayTakeFocus(".bottom")) xterm.focus()
        })

        const write = (keys: string) => !isOld && socket?.send(new TextEncoder().encode(keys))
        xterm.onData(write)
        xterm.attachCustomKeyEventHandler((event) => {
            const name = nameOf(event)
            if (event.type === "keydown" && name === "ctrl+shift+c") {
                event.preventDefault()
                document.execCommand("copy")
            }
            // Firefox itself pastes with the second one.
            return name !== "ctrl+shift+c" && name !== "ctrl+shift+v"
        })
        container.addEventListener("paste", (event) => takePaste(event, terminal.paste), { capture: true })

        const hear = (message: ToPage, isFirst: boolean) => {
            if (message.type === "again") {
                xterm.write("\x1bc", () => {
                    isOld = true
                })
            }
            if (message.type !== "terminal") return
            xterm.resize(message.size.columns, message.size.rows)
            if (!isFirst) return
            terminal.measure()
            if (message.progress !== "waiting") return terminal.useInFront()
            terminal.use()
            say({ type: "start" })
        }
        const connect = () => {
            clearTimeout(retry)
            if (current || connection() !== "open") return
            const next = openSocket(`/terminal?${new URLSearchParams({ id: props.id })}`)
            next.binaryType = "arraybuffer"
            current = next
            let isNextOld = false
            next.onmessage = ({ data }: MessageEvent<string | ArrayBuffer>) => {
                const isFirst = socket !== next
                socket = next
                if (typeof data === "string") {
                    const message: ToPage = JSON.parse(data)
                    isNextOld = message.type === "again"
                    return hear(message, isFirst)
                }
                const wasOld = isNextOld
                isNextOld = false
                xterm.write(new Uint8Array(data), () => {
                    if (wasOld) isOld = false
                    unconfirmed += data.byteLength
                    if (unconfirmed < CONFIRM_AFTER) return
                    if (socket === next) say({ type: "read", bytes: unconfirmed })
                    unconfirmed = 0
                })
            }
            next.onclose = () => {
                disconnect()
                retry = setTimeout(connect, RETRY)
            }
        }
        const disconnect = () => {
            clearTimeout(retry)
            if (current) current.onmessage = current.onclose = null
            current?.close()
            current = socket = undefined
            unconfirmed = 0
        }
        createEffect(() => {
            if (connection() === "open") connect()
            else disconnect()
        })

        onCleanup(() => {
            disconnect()
            // The tab with its cross can have it too.
            const hadFocus = document.activeElement?.closest(".bottom") != null
            if (showsBottom()) queueMicrotask(() => goOn(hadFocus))
        })
    })

    return (
        <div class="shell">
            <div class="screen" ref={container} />
        </div>
    )
}
