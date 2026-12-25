import { type Accessor, createEffect, createSignal, onCleanup, untrack } from "solid-js"
import type { Failure } from "./types/Failure.ts"
import type { FromPage } from "./types/FromPage.ts"
import type { Git } from "./types/Git.ts"
import type { Terminal } from "./types/Terminal.ts"
import type { ToPage } from "./types/ToPage.ts"
import type { Welcome } from "./types/Welcome.ts"

const RETRY = 2000

/** `refused` means that the token is not that of this server, which makes a new one at each start. */
type Connection = "starting" | "open" | "lost" | "refused"

const [connection, setConnection] = createSignal<Connection>("starting")
const [project, setProject] = createSignal<Welcome>()
/** Null without a repository, and undefined until the server has looked. */
const [git, setGit] = createSignal<Git | null>()

export { connection, git, project }

/** A request that the server has refused, with a sentence for the user. Without an answer, the status is 0. */
export class RequestError extends Error {
    status: number

    constructor(status: number, message: string) {
        super(message)
        this.status = status
    }
}

/** The input of a GET request goes into the address, so it can only have text, numbers and booleans. */
export async function request<Output>(method: string, path: string, input: Record<string, unknown> = {}): Promise<Output> {
    const isGet = method === "GET"
    const query = isGet ? `?${new URLSearchParams(Object.entries(input).map(([name, value]) => [name, String(value)]))}` : ""
    const headers: Record<string, string> = { authorization: `Bearer ${token()}` }
    if (!isGet) headers["content-type"] = "application/json"
    const reply = await fetch(path + query, { method, headers, body: isGet ? null : JSON.stringify(input) }).catch(() => {
        throw new RequestError(0, "There is no connection to sai serve.")
    })
    if (!reply.ok) throw new RequestError(reply.status, ((await reply.json()) as Failure).error)
    return reply.json()
}

function token(): string {
    return localStorage.getItem("token") ?? ""
}

/** The part of an address after `#` is never sent, so only this page knows the token. */
function takeToken() {
    const given = /^#token=(\w+)$/.exec(location.hash)?.[1]
    if (!given) return
    localStorage.setItem("token", given)
    history.replaceState(null, "", location.pathname)
}

let socket: WebSocket | undefined

/** Connects now, and again whenever the connection is lost. */
export function start() {
    takeToken()
    addEventListener("hashchange", () => {
        takeToken()
        if (connection() === "refused") connect()
    })
    // Another tab has got a new token.
    addEventListener("storage", (event) => {
        if (event.key === "token" && connection() === "refused") connect()
    })
    document.addEventListener("visibilitychange", sendShown)
    connect()
}

async function connect() {
    let welcome: Welcome
    try {
        welcome = await request<Welcome>("GET", "/api/project")
    } catch (error) {
        if (error instanceof RequestError && error.status === 401) setConnection("refused")
        else retry()
        return
    }
    const known = project()
    // Another version of the page or another project has this address now.
    if (known && (known.folder !== welcome.folder || known.version !== welcome.version)) return location.reload()
    if (!known) setProject(welcome)
    open()
}

function retry() {
    setConnection("lost")
    setTimeout(connect, RETRY)
}

function open() {
    const next = new WebSocket(`${location.protocol.replace("http", "ws")}//${location.host}/socket`)
    next.binaryType = "arraybuffer"
    next.onopen = () => next.send(JSON.stringify({ type: "login", token: token() } satisfies FromPage))
    next.onmessage = ({ data }: MessageEvent<string | ArrayBuffer>) => {
        // The first message is the answer to the login.
        const isFirst = socket !== next
        if (isFirst) {
            socket = next
            setConnection("open")
            sendShown()
        }
        if (typeof data === "string") hear(JSON.parse(data), isFirst)
        else listener?.output(new Uint8Array(data))
    }
    next.onclose = () => {
        socket = undefined
        retry()
    }
}

function hear(message: ToPage, isFirst: boolean) {
    if (message.type === "git") setGit(message.state)
    else if (message.type === "terminal") listener?.terminal(message, isFirst)
    else {
        const changed = new Set(message.paths)
        for (const watcher of watchers) {
            const paths = untrack(watcher.paths).filter((path) => changed.has(path))
            if (paths.length > 0) watcher.changed(paths)
        }
    }
}

/** Without a connection, nothing is sent. */
export function say(message: FromPage) {
    socket?.send(JSON.stringify(message))
}

/** Keys for sai. */
export function write(keys: string) {
    socket?.send(new TextEncoder().encode(keys))
}

/** The pane of sai. */
interface Listener {
    /** Each connection starts with this, and a full picture follows. */
    terminal: (terminal: Terminal, isFirst: boolean) => void
    output: (bytes: Uint8Array) => void
}

let listener: Listener | undefined

export function listen(to: Listener) {
    listener = to
}

interface Watcher {
    paths: Accessor<string[]>
    changed: (paths: string[]) => void
}

const watchers = new Set<Watcher>()

/**
 * Reports the files and folders of a view that have changed on disk, for as long as the view is there.
 * Each one is reported once at the start and after each connection, because it can have changed before.
 */
export function watch(paths: Accessor<string[]>, changed: (paths: string[]) => void) {
    const watcher = { paths, changed }
    watchers.add(watcher)
    createEffect(() => {
        paths()
        sendShown()
    })
    onCleanup(() => {
        watchers.delete(watcher)
        sendShown()
    })
}

function sendShown() {
    const paths = new Set([...watchers].flatMap((watcher) => untrack(watcher.paths)))
    say({ type: "show", paths: [...paths], isVisible: document.visibilityState === "visible" })
}
