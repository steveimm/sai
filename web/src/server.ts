import { type Accessor, createEffect, createSignal, onCleanup, untrack } from "solid-js"
import { isOutside, isWithin } from "./paths.ts"
import { storedItem, storeItem } from "./remembered.ts"
import type { Agent } from "./types/Agent.ts"
import type { Failure } from "./types/Failure.ts"
import type { FromPage } from "./types/FromPage.ts"
import type { Git } from "./types/Git.ts"
import type { Open } from "./types/Open.ts"
import type { Shell } from "./types/Shell.ts"
import type { Terminal } from "./types/Terminal.ts"
import type { ToPage } from "./types/ToPage.ts"
import type { Welcome } from "./types/Welcome.ts"

export const RETRY = 2000
/** The server says something every 10 seconds. After this time without a word, the connection is dead. */
const SILENCE = 20_000
const PROJECTS = "/api/projects"
/** Requests with these starts are about no single project. All others go to the one of this page. */
const SHARED = [PROJECTS, "/api/programs", "/api/agents"]

/**
 * `refused`: this server has another token. `outdated`: sai has another version, and unsaved text keeps the page open.
 * `closed`: the user has closed the folder. `missing`: it cannot be opened. `asking`: the user has to allow it first.
 */
type Connection = "starting" | "open" | "lost" | "refused" | "outdated" | "closed" | "missing" | "asking"

const [connection, setConnection] = createSignal<Connection>("starting")
const [project, setProject] = createSignal<Welcome>()
/** Null when git has failed, and undefined until the server has looked. */
const [git, setGit] = createSignal<Git | null>()
/** Before the first list, the page cannot tell whether to start a shell. */
const [terminals, setTerminals] = createSignal<Shell[]>()
/** Whether the folder is still on disk. */
const [exists, setExists] = createSignal(true)
/** The folder about which the page asks, or why it cannot be opened. */
const [reason, setReason] = createSignal("")

let mayReload = () => true

/** The attachment belongs to the tab and stays when its folder changes. An empty ID means the agent has ended. */
const [sai, setSai] = createSignal<{ id: string; folder: string }>()
const [agents, setAgents] = createSignal<Agent[]>([])
const stored = storedItem("sessionStorage", "agent")
let kept = typeof stored === "string" ? stored : undefined

export { agents, connection, exists, git, project, reason, sai, terminals }
export const attached = () => agents().find((agent) => agent.id === sai()?.id)

function remember(id?: string) {
    kept = id
    storeItem("sessionStorage", "agent", JSON.stringify(id ?? null))
}

/** Only the page socket changes. The editor, its unsaved text and the other terminals stay. */
export function attach(id?: string) {
    if (connection() !== "open" || (id && id === sai()?.id)) return false
    disconnect()
    setSai(undefined)
    remember(id)
    open()
    return true
}

/** The whole path of a file. One outside of the project has it already. */
export const wholePath = (path: string) => (isOutside(path) ? path : `${project()?.folder.replace(/\/$/, "")}/${path}`)

/** A whole path with `~` for the folder of the user. */
export function shortPath(path: string): string {
    const home = project()?.home
    return home && isWithin(path, home) ? `~${path.slice(home.length)}` : path
}

/** The address of the page for a folder. */
export const addressOf = (folder: string) => `/?folder=${encodeURIComponent(folder).replaceAll("%2F", "/")}`

/** Names the project of this page for the server, which has a new one each time the folder is opened. */
let projectId = ""

const addressIn = (path: string) => (SHARED.some((start) => path.startsWith(start)) ? path : `/project/${projectId}${path}`)

/** For a request that `fetch` cannot make. `alive` ends with the connection. */
export const access = (path: string) => ({ address: addressIn(path), token: ownToken, alive: alive.signal })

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

/** Whether a request has got no answer. The page says so itself. */
export const isOffline = (error: unknown) => error instanceof RequestError && error.status === 0

interface Options {
    token?: string
    signal?: AbortSignal
    /** Whether it looks at places outside of the project. One that reads a file or a folder there does not need this. */
    isAnywhere?: boolean
}

/** How long the server can take to answer about a place outside. Its drive can hang, and the browser has only a few connections. */
const MAX_OUTSIDE = 5000

export const fail = () => {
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

/** Makes requests of which only the latest one counts, so each one ends the one before. */
export function latestOnly<Output>(method: string, path: string) {
    let last = new AbortController()
    return (input: Record<string, unknown>, isAnywhere: boolean) => {
        last.abort()
        last = new AbortController()
        return request<Output>(method, path, input, { signal: last.signal, isAnywhere })
    }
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

export async function send(method: string, path: string, input: Record<string, unknown>, options: Options): Promise<Response> {
    const { token, signal } = options
    const isGet = method === "GET"
    const late = new AbortController()
    const timer = options.isAnywhere ? setTimeout(() => late.abort(), MAX_OUTSIDE) : undefined
    const query = isGet ? `?${new URLSearchParams(Object.entries(input).map(([name, value]) => [name, String(value)]))}` : ""
    const headers: Record<string, string> = { authorization: `Bearer ${token ?? ownToken}` }
    if (!isGet) headers["content-type"] = "application/json"
    const body = isGet ? null : JSON.stringify(input)
    const either = AbortSignal.any([alive.signal, late.signal, ...(signal ? [signal] : [])])
    const reply = await fetch(addressIn(path) + query, { method, headers, body, signal: either }).catch(() => {
        if (late.signal.aborted) throw new RequestError(504, "The drive does not answer.")
        return fail()
    })
    clearTimeout(timer)
    // Another server has this address now, or the folder was closed, and only `connect` may ask for it again.
    if (token === undefined && [401, 410, 421].includes(reply.status)) fail()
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

/** That of the server to which this page belongs. The stored one can already be that of another server. */
let ownToken = ""

/** A token from the address. Any other page can open this one with a wrong one, so it is stored only when the server takes it. */
let givenToken: string | undefined

/** The part of an address after `#` is never sent, so only this page knows the token. */
function takeToken() {
    givenToken = /^#token=(\w+)$/.exec(location.hash)?.[1]
    if (givenToken) history.replaceState(null, "", location.pathname + location.search)
}

type Data = string | ArrayBuffer

/** The WebSocket of this page. */
let socket: Socket | undefined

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

/** Asks for the project of this page, and opens its folder when this server does not have it. */
async function greet(options: Options, isWanted: boolean): Promise<Welcome> {
    const known = project()
    const open = (folder: string | null, isWanted: boolean) =>
        request<Welcome>("POST", `${PROJECTS}/open`, { folder, isWanted } satisfies Open, options)
    if (!known) return open(new URLSearchParams(location.search).get("folder"), isWanted)
    if (isWanted) return open(known.folder, true)
    return request<Welcome>("GET", "/api/project", {}, options).catch((error) => {
        // A server that has started again knows none of its earlier projects.
        if (error instanceof RequestError && error.status === 421) return open(known.folder, true)
        throw error
    })
}

/** Tries a token that the user has typed, or the whole address with it at its end. Returns whether the server takes it. */
export function logIn(typed: string): Promise<boolean> {
    // A terminal can break it into two lines.
    givenToken = /[0-9a-f]{64}(?=\W*$)/.exec(typed.replace(/\s/g, ""))?.[0]
    return connect()
}

/** Opens the folder of this page, because the user wants it. */
export const openAgain = () => connect(true)

let connecting: Promise<boolean> | undefined

/** Returns whether the server has not refused the token. After a second press of enter, the page still connects only once. */
async function connect(isWanted = false): Promise<boolean> {
    if (socket) return true
    connecting ??= tryToConnect(isWanted).finally(() => {
        connecting = undefined
    })
    return connecting
}

async function tryToConnect(isWanted: boolean): Promise<boolean> {
    // The address can change until the server has answered, and only this token was tried then.
    const given = givenToken
    givenToken = undefined
    const token = given ?? storedToken()
    const accept = () => {
        ownToken = token
        if (given) localStorage.setItem("token", given)
    }
    let welcome: Welcome
    try {
        welcome = await greet({ token, signal: AbortSignal.timeout(SILENCE) }, isWanted)
    } catch (error) {
        const { status, message } = error instanceof RequestError ? error : { status: 0, message: "" }
        const state = ({ 403: "missing", 404: "missing", 410: "closed", 422: "missing", 428: "asking" } as const)[status]
        if (state) {
            accept()
            setReason(message)
            setConnection(state)
        } else if (status === 401) {
            // The one that is stored, or one that the user has entered since then.
            if (given || givenToken) return tryToConnect(isWanted)
            setConnection("refused")
            return false
        } else {
            givenToken ??= given
            endRequests()
            retry()
        }
        return true
    }
    accept()
    projectId = welcome.id

    const known = project()
    if (known && known.version !== welcome.version) {
        if (mayReload()) {
            location.reload()
            return true
        }
        setConnection("outdated")
        // The user can get rid of the unsaved text.
        setTimeout(() => connect(), RETRY)
        return true
    }
    if (!known) {
        // A reload and a bookmark lead to this folder again.
        history.replaceState(null, "", addressOf(welcome.folder))
        setProject(welcome)
    }
    open()
    return true
}

function retry() {
    setConnection("lost")
    setTimeout(() => connect(), RETRY)
}

export type Socket = ReturnType<typeof openSocket>

/**
 * Opens a WebSocket of the project of this page and logs in. `hear` gets the answer to the login first, and nothing is sent before it.
 * After `close`, neither `hear` nor `lose` is called, because a dead connection takes long to close.
 */
export function openSocket(path: string, hear: (data: Data, isFirst: boolean) => void, lose: () => void) {
    const socket = new WebSocket(`${location.protocol.replace("http", "ws")}//${location.host}${addressIn(path)}`)
    socket.binaryType = "arraybuffer"
    let isOpen = false
    socket.onopen = () => socket.send(JSON.stringify({ type: "login", token: ownToken } satisfies FromPage))
    socket.onmessage = ({ data }: MessageEvent<Data>) => {
        const isFirst = !isOpen
        isOpen = true
        hear(data, isFirst)
    }
    socket.onclose = lose
    const sendData = (data: string | Blob | Uint8Array<ArrayBuffer>) => isOpen && socket.send(data)
    return {
        send: sendData,
        say: (message: FromPage) => sendData(JSON.stringify(message)),
        write: (keys: string) => sendData(new TextEncoder().encode(keys)),
        close() {
            socket.onmessage = socket.onclose = null
            socket.close()
        },
    }
}

let disconnect = () => {}

function open() {
    const end = () => {
        clearTimeout(silence)
        socket?.close()
        socket = undefined
    }
    disconnect = end
    const lose = () => {
        end()
        retry()
    }
    const giveUp = () => {
        endRequests()
        lose()
    }
    let silence = setTimeout(giveUp, SILENCE)
    let waiting = false
    const hearAny = (data: Data, isFirst: boolean) => {
        clearTimeout(silence)
        silence = setTimeout(giveUp, SILENCE)
        if (isFirst) {
            setConnection("open")
            setExists(true)
            sendShown()
        }
        if (typeof data !== "string") return listener?.output(new Uint8Array(data))
        const message: ToPage = JSON.parse(data)
        if (message.type === "closed") {
            end()
            endRequests()
            return setConnection("closed")
        }
        hear(message, isFirst)
        // Save the ID before starting, so a reload cannot start a second process.
        if (isFirst && message.type === "terminal") waiting = message.progress === "waiting"
        if (waiting && message.type === "sai" && message.id) {
            waiting = false
            say({ type: "start" })
        }
    }
    socket = openSocket(kept === undefined ? "/socket" : `/socket?sai=${encodeURIComponent(kept)}`, hearAny, lose)
}

function hear(message: ToPage, isFirst: boolean) {
    if (message.type === "git") setGit(message.state)
    else if (message.type === "terminals") setTerminals(message.terminals)
    else if (message.type === "folder") setExists(message.exists)
    else if (message.type === "received") listener?.received()
    else if (message.type === "agents") setAgents(message.agents)
    else if (message.type === "sai") {
        remember(message.id)
        setSai(message)
    } else if (message.type === "terminal") {
        if (message.progress === "ended") {
            remember("")
            setSai(undefined)
        }
        listener?.terminal(message, isFirst)
    } else if (message.type === "changed") {
        const changed = new Set(message.paths)
        for (const watcher of watchers) {
            const paths = untrack(watcher.paths).filter((path) => changed.has(path))
            if (paths.length > 0) watcher.changed(paths)
        }
    }
}

/** Without a connection, nothing is sent. */
export const say = (message: FromPage) => socket?.say(message)

/** Keys for sai. */
export const write = (keys: string) => socket?.write(keys)

/** A part of an image, which was announced before. */
export const sendPart = (part: Blob) => socket?.send(part)

/** The pane of sai. */
interface Listener {
    /** Each connection starts with this, and a full picture follows. */
    terminal: (terminal: Terminal, isFirst: boolean) => void
    output: (bytes: Uint8Array) => void
    /** An announced image has arrived. */
    received: () => void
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
