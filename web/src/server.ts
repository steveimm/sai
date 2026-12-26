import { type Accessor, createEffect, createSignal, onCleanup, untrack } from "solid-js"
import type { Failure } from "./types/Failure.ts"
import type { FromPage } from "./types/FromPage.ts"
import type { Git } from "./types/Git.ts"
import type { Terminal } from "./types/Terminal.ts"
import type { ToPage } from "./types/ToPage.ts"
import type { Welcome } from "./types/Welcome.ts"

export const RETRY = 2000
/** The server says something every 10 seconds. After this time without a word, the connection is dead. */
const SILENCE = 20_000
const PROJECT = "/api/project"

/**
 * `refused` means that the token is not that of this server, which makes a new one at each start.
 * `replaced` means that another project has this address, and `outdated` that sai has another version. Unsaved text keeps the page open then.
 */
type Connection = "starting" | "open" | "lost" | "refused" | "replaced" | "outdated"

const [connection, setConnection] = createSignal<Connection>("starting")
const [project, setProject] = createSignal<Welcome>()
/** Null without a repository, and undefined until the server has looked. */
const [git, setGit] = createSignal<Git | null>()

let mayReload = () => true

export { connection, git, project }

/** Sets what has to be true before the page loads itself again. */
export function checkBeforeReload(check: () => boolean) {
    mayReload = check
}

/** A request that the server has refused, with a sentence for the user. Without an answer, the status is 0. */
export class RequestError extends Error {
    status: number

    constructor(status: number, message: string) {
        super(message)
        this.status = status
    }
}

interface Options {
    token?: string
    signal?: AbortSignal
}

const fail = () => {
    throw new RequestError(0, "There is no connection to sai serve.")
}

/** The input of a GET request goes into the address, so it can only have text, numbers and booleans. */
export async function request<Output>(
    method: string,
    path: string,
    input: Record<string, unknown> = {},
    options: Options = {},
): Promise<Output> {
    return (await send(method, path, input, options)).json().catch(fail)
}

/** Yields the values of an answer that has each one in a line of its own, together with all others that have arrived by then. */
export async function* requestLines<Output>(path: string, input: Record<string, unknown>, signal: AbortSignal): AsyncGenerator<Output[]> {
    const { body } = await send("POST", path, input, { signal })
    if (!body) return
    let rest = ""
    for await (const part of body.pipeThrough(new TextDecoderStream())) {
        const lines = (rest + part).split("\n")
        rest = lines.pop() ?? ""
        if (lines.length > 0) yield lines.map((line) => JSON.parse(line))
    }
}

async function send(
    method: string,
    path: string,
    input: Record<string, unknown>,
    { token = ownToken, signal }: Options,
): Promise<Response> {
    const isGet = method === "GET"
    const query = isGet ? `?${new URLSearchParams(Object.entries(input).map(([name, value]) => [name, String(value)]))}` : ""
    const headers: Record<string, string> = { authorization: `Bearer ${token}` }
    if (!isGet) headers["content-type"] = "application/json"
    const body = isGet ? null : JSON.stringify(input)
    const either = AbortSignal.any([alive.signal, ...(signal ? [signal] : [])])
    const reply = await fetch(path + query, { method, headers, body, signal: either }).catch(fail)
    // Another server has this address now, and only `connect` may talk to it.
    if (reply.status === 401 && path !== PROJECT) fail()
    if (!reply.ok) throw new RequestError(reply.status, ((await reply.json().catch(fail)) as Failure).error)
    return reply
}

/** Ends when the connection is dead, because a request would wait for its answer forever. */
let alive = new AbortController()

function endRequests() {
    alive.abort()
    alive = new AbortController()
}

function storedToken(): string {
    return localStorage.getItem("token") ?? ""
}

/** That of the server to which this page belongs. The stored one can already be that of another project. */
let ownToken = ""

/** A token from the address. Any other page can open this one with a wrong one, so it is stored only when the server takes it. */
let givenToken: string | undefined

/** The part of an address after `#` is never sent, so only this page knows the token. */
function takeToken() {
    givenToken = /^#token=(\w+)$/.exec(location.hash)?.[1]
    if (givenToken) history.replaceState(null, "", location.pathname)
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
    // The address can change until the server has answered, and only this token was tried then.
    const given = givenToken
    givenToken = undefined
    const token = given ?? storedToken()
    let welcome: Welcome
    try {
        welcome = await request("GET", PROJECT, {}, { token, signal: AbortSignal.timeout(SILENCE) })
    } catch (error) {
        if (error instanceof RequestError && error.status === 401) {
            if (given) connect()
            else setConnection("refused")
        } else {
            givenToken ??= given
            endRequests()
            retry()
        }
        return
    }
    if (given) localStorage.setItem("token", given)

    const known = project()
    if (!known || known.folder === welcome.folder) ownToken = token
    // Another version of the page or another project has this address now.
    if (known && (known.folder !== welcome.folder || known.version !== welcome.version)) {
        if (mayReload()) return location.reload()
        setConnection(known.folder === welcome.folder ? "outdated" : "replaced")
        // The user can get rid of the unsaved text, or start the right server again.
        setTimeout(connect, RETRY)
        return
    }
    if (!known) setProject(welcome)
    open()
}

function retry() {
    setConnection("lost")
    setTimeout(connect, RETRY)
}

/** Opens a WebSocket of this page and logs in. */
export function openSocket(path: string): WebSocket {
    const next = new WebSocket(`${location.protocol.replace("http", "ws")}//${location.host}${path}`)
    next.onopen = () => next.send(JSON.stringify({ type: "login", token: ownToken } satisfies FromPage))
    return next
}

function open() {
    const next = openSocket("/socket")
    next.binaryType = "arraybuffer"
    const lose = () => {
        clearTimeout(silence)
        // A dead connection takes long to close, and nothing it still brings may count.
        next.onmessage = null
        next.onclose = null
        next.close()
        socket = undefined
        retry()
    }
    const giveUp = () => {
        endRequests()
        lose()
    }
    let silence = setTimeout(giveUp, SILENCE)
    next.onmessage = ({ data }: MessageEvent<string | ArrayBuffer>) => {
        clearTimeout(silence)
        silence = setTimeout(giveUp, SILENCE)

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
    next.onclose = lose
}

function hear(message: ToPage, isFirst: boolean) {
    if (message.type === "git") setGit(message.state)
    else if (message.type === "terminal") listener?.terminal(message, isFirst)
    else if (message.type === "changed") {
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
