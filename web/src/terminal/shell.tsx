import { createEffect, createSignal, onCleanup, onMount, Show } from "solid-js"
import { mayTakeFocus } from "../page/focus.ts"
import { nameOf } from "../page/keys.ts"
import { isTerminal, showsShell } from "../page/panes.ts"
import { isPhone } from "../page/phone.ts"
import { isDark } from "../page/theme.ts"
import { connection, openSocket, RETRY, type Socket } from "../server.ts"
import type { ToPage } from "../types/ToPage.ts"
import { createCtrl } from "./extra-keys.ts"
import KeyRow from "./key-row.tsx"
import { takePaste } from "./paste.ts"
import { createTerminal } from "./terminal.ts"
import { goOn, setWantsFocus, shownTab, wantsFocus } from "./terminals.ts"

const SCROLLBACK = 5000
/** After how many bytes the page says that it has shown them. The server stops when too many are on their way. */
const CONFIRM_AFTER = 32 << 10
/** Many programs choose colors for a dark terminal only. */
const CONTRAST = 4.5

/** A terminal with a shell. It is made when it is shown for the first time, and gets the end of the output then. */
export default function ShellView(props: { id: string }) {
    let container!: HTMLDivElement
    const isShown = () => showsShell() && shownTab() === props.id
    const ctrl = createCtrl()
    const [shared, setShared] = createSignal<ReturnType<typeof createTerminal>>()

    onMount(() => {
        let socket: Socket | undefined
        let retry: ReturnType<typeof setTimeout> | undefined
        /** Whether xterm.js reads an old output. Nobody waits for its answers any more, and the shell would take them for keys. */
        let isOld = false

        const terminal = createTerminal({
            pane: container,
            container,
            scrollback: SCROLLBACK,
            isShown,
            use: (size) => socket?.say({ type: "use", size }),
            canCopy: () => !isOld,
        })
        setShared(terminal)
        const { xterm } = terminal
        xterm.options.minimumContrastRatio = CONTRAST
        createEffect(() => {
            isDark()
            terminal.recolor()
        })
        createEffect(() => {
            if (!isShown() || wantsFocus() !== props.id) return
            setWantsFocus(undefined)
            if (mayTakeFocus(".terminals")) xterm.focus()
        })

        const write = (keys: string) => !isOld && socket?.write(keys)
        xterm.onData((keys) => write(ctrl.apply(keys)))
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
            socket?.say({ type: "start" })
        }
        const connect = () => {
            clearTimeout(retry)
            if (socket || connection() !== "open") return
            let isNextOld = false
            let unconfirmed = 0
            const hearAny = (data: string | ArrayBuffer, isFirst: boolean) => {
                if (typeof data === "string") {
                    const message: ToPage = JSON.parse(data)
                    isNextOld = message.type === "again"
                    return hear(message, isFirst)
                }
                const wasOld = isNextOld
                isNextOld = false
                terminal.write(new Uint8Array(data), () => {
                    if (wasOld) isOld = false
                    unconfirmed += data.byteLength
                    if (unconfirmed < CONFIRM_AFTER) return
                    next.say({ type: "read", bytes: unconfirmed })
                    unconfirmed = 0
                })
            }
            const next = openSocket(`/terminal?${new URLSearchParams({ id: props.id })}`, hearAny, () => {
                disconnect()
                retry = setTimeout(connect, RETRY)
            })
            socket = next
        }
        const disconnect = () => {
            clearTimeout(retry)
            socket?.close()
            socket = undefined
        }
        createEffect(() => {
            if (connection() === "open") connect()
            else disconnect()
        })

        onCleanup(() => {
            disconnect()
            // The tab with its cross can have it too.
            const hadFocus = document.activeElement?.closest(".terminals") != null
            if (showsShell() && (!isTerminal() || shownTab())) queueMicrotask(() => goOn(hadFocus))
        })
    })

    return (
        <>
            <div class="shell">
                <div class="screen" ref={container} />
            </div>
            <Show when={isPhone() && shared()}>
                {(terminal) => <KeyRow keys={["esc", "tab", "↑", "↓", "←", "→"]} ctrl={ctrl} terminal={terminal()} />}
            </Show>
        </>
    )
}
