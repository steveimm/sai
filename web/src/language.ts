import { LSPClient, LSPPlugin, Workspace, type WorkspaceFile } from "@codemirror/lsp-client"
import type { ChangeSet, Text } from "@codemirror/state"
import type { DecorationSet, EditorView } from "@codemirror/view"
import { createEffect, createRoot, createSignal, untrack } from "solid-js"
import type * as lsp from "vscode-languageserver-protocol"
import { changesTo } from "./compare.ts"
import { clean, highlightLanguage } from "./documentation.ts"
import { type Document, documents } from "./documents.ts"
import { showErrors, withoutRepeated } from "./errors.ts"
import { askParts, languageIn } from "./languages.ts"
import { isOutside, join } from "./paths.ts"
import { wantedServer } from "./programs.ts"
import { connection, openSocket, project, RETRY } from "./server.ts"
import { read, setTokens } from "./tokens.ts"
import type { Ended } from "./types/Ended.ts"
import type { LanguageServer } from "./types/LanguageServer.ts"

/** How long the user has to stop typing before the server looks for errors, in milliseconds. */
const SYNC_AFTER = 300
/** How long a server has nothing to do before it counts as ready. Its work comes in many small parts. */
const QUIET_AFTER = 500
/** How long an answer can take, also from a server that still reads the project. */
const MAX_WAIT = 60_000
/** Codes of a server that has given up a request, because it has just read something new. */
const IS_BUSY = [-32801, -32802]
const ASK_AGAIN_AFTER = 300
const KINDS =
    "namespace type class enum interface struct typeParameter parameter variable property enumMember event function method macro decorator"
/** The kinds are only a proposal. Each server answers with its own list. */
const TOKENS: lsp.SemanticTokensClientCapabilities = {
    requests: { full: true },
    tokenTypes: KINDS.split(" "),
    tokenModifiers: [],
    formats: ["relative"],
    augmentsSyntaxTokens: true,
}

/** A server names the files by their address. Each one writes it differently, so only paths are compared. */
export function pathOf(uri: string): string | undefined {
    if (!uri.startsWith("file://")) return undefined
    const [path, folder] = [decodeURIComponent(uri.slice("file://".length)), `${project()?.folder}/`]
    return path.startsWith(folder) ? path.slice(folder.length) : path
}

export function uriOf(path: string): string {
    const whole = isOutside(path) ? path : join(project()?.folder ?? "", path)
    return `file://${whole.split("/").map(encodeURIComponent).join("/")}`
}

/** A document that the server has open. It stays that until its last tab is closed, also while nothing shows it. */
export class OpenFile implements WorkspaceFile {
    readonly uri: string
    readonly path: string
    readonly document: Document
    readonly languageId: string
    /** The editor and the diffs that show it. */
    readonly views = new Set<EditorView>()
    /** Those that do not show the last errors, because the server does not have their text. */
    readonly behind = new Set<EditorView>()
    version = 0
    /** The text that the server knows. */
    doc: Text
    /** What the names in a text stand for. */
    tokens: { text: Text; found: DecorationSet } | undefined

    constructor(document: Document, known: LanguageServer) {
        this.document = document
        this.path = document.path()
        this.uri = uriOf(this.path)
        this.languageId = languageIn(known, this.path)
        this.doc = document.text() as Text
    }

    getView(): EditorView | null {
        return [...this.views].find((view) => view.dom.clientWidth > 0) ?? null
    }

    showTokens() {
        const { tokens, doc } = this
        if (tokens?.text !== doc) return
        for (const view of this.views) {
            const plugin = LSPPlugin.get(view)
            // The user can have typed since the server got the text.
            if (plugin?.syncedDoc === doc) view.dispatch({ effects: setTokens.of(tokens.found.map(plugin.unsyncedChanges)) })
        }
    }

    /** During an update of the view, the document does not have the change yet. */
    text(): Text {
        return this.getView()?.state.doc ?? untrack(this.document.text) ?? this.doc
    }
}

/** The texts come from the documents, and views only come and go. */
class Files extends Workspace {
    files: OpenFile[] = []
    isConnected = false

    syncFiles() {
        // The client would keep the changes, and send them to the next server before it has the documents.
        const files = this.isConnected ? this.files : []
        return files.flatMap((file) => {
            const [prevDoc, now] = [file.doc, file.text()]
            if (now === prevDoc) return []
            const plugins = [...file.views].flatMap((view) => (view.state.doc === now ? (LSPPlugin.get(view) ?? []) : []))
            const changes: ChangeSet = plugins.find((plugin) => plugin.syncedDoc === prevDoc)?.unsyncedChanges ?? changesTo(prevDoc, now)
            for (const plugin of plugins) plugin.clear()
            file.doc = now
            if (changes.empty) return []
            file.version++
            return [{ file, prevDoc, changes }]
        })
    }

    openFile(uri: string, _: string, view: EditorView) {
        const file = this.files.find((file) => file.uri === uri)
        file?.views.add(view)
        // The view is still being made.
        if (file) queueMicrotask(() => serverOfView(view)?.show(view, file))
    }

    closeFile(uri: string, view: EditorView) {
        const file = this.files.find((file) => file.uri === uri)
        file?.views.delete(view)
        file?.behind.delete(view)
    }

    connected() {
        for (const file of this.files) {
            file.doc = file.text()
            file.version = 0
            for (const view of file.views) LSPPlugin.get(view)?.clear()
        }
        super.connected()
    }
}

/** What the user can see of a server. */
type State = { type: "starting" | "ready" } | Ended

export type Server = ReturnType<typeof createServer>

function createServer(known: LanguageServer, folder: string) {
    const [state, setState] = createSignal<State>({ type: "starting" })
    const [isWorking, setWorking] = createSignal(true)
    /** The errors of each file, also of those that are not open. It stays the same map. */
    const [errors, setErrors] = createSignal<Map<string, lsp.Diagnostic[]>>(new Map(), { equals: false })
    /** What it has said to the user. */
    const [message, setMessage] = createSignal<string>()
    let files!: Files

    const work = new Set<lsp.ProgressToken>()
    let quiet: ReturnType<typeof setTimeout> | undefined
    const look = () => {
        clearTimeout(quiet)
        if (work.size > 0) setWorking(true)
        else quiet = setTimeout(() => setWorking(false), QUIET_AFTER)
    }

    const take = (path: string, sent: lsp.Diagnostic[]) => {
        // Nobody can correct a file of a library, and some have errors when they are looked at alone.
        if (isOutside(path)) return
        const found = withoutRepeated(sent)
        if (found.length > 0) errors().set(path, found)
        else if (!errors().delete(path)) return
        setErrors(errors())
        const file = files.files.find((file) => file.path === path)
        for (const view of file?.views ?? []) showErrors(view, file as OpenFile, found)
    }
    /** Most servers send the errors by themselves. Those that they give when they are asked are not all, so only the others are asked. */
    let isTold = false
    let isAsking = false
    const ask = async () => {
        if (isTold || isAsking || !client.serverCapabilities?.diagnosticProvider) return
        isAsking = true
        for (const file of files.files) {
            const { version } = file
            const params = { textDocument: { uri: file.uri } }
            const request = client.request<typeof params, lsp.DocumentDiagnosticReport>("textDocument/diagnostic", params)
            const report = await request.catch(() => undefined)
            if (!isTold && report?.kind === "full" && file.version === version) take(file.path, report.items)
        }
        isAsking = false
    }

    let isColoring = false
    let isOutdated = false
    /** Asks what the names on screen stand for, one request after the other. */
    const color = async () => {
        const provider = client.serverCapabilities?.semanticTokensProvider
        isOutdated = isColoring
        if (!provider || isColoring) return
        isColoring = true
        for (const file of files.files.filter((file) => file.getView())) {
            const { doc: text } = file
            const params = { textDocument: { uri: file.uri } }
            const request = client.request<typeof params, lsp.SemanticTokens | null>("textDocument/semanticTokens/full", params)
            const answer = await request.catch(() => null)
            if (!answer || file.doc !== text) continue
            file.tokens = { text, found: read(answer.data, provider.legend, text) }
            file.showTokens()
        }
        isColoring = false
        if (isOutdated) color()
    }

    const client: LSPClient = new LSPClient({
        workspace: (client) => {
            files = new Files(client)
            return files
        },
        timeout: MAX_WAIT,
        sanitizeHTML: clean,
        highlightLanguage,
        notificationHandlers: {
            "sai/ended": (_, ended: Ended) => {
                reason = ended
                return true
            },
            "$/progress": (_, { token, value }: { token: lsp.ProgressToken; value: { kind: string } }) => {
                if (value.kind === "begin") work.add(token)
                else if (value.kind === "end") work.delete(token)
                look()
                return true
            },
            "textDocument/publishDiagnostics": (_, { uri, version, diagnostics }: lsp.PublishDiagnosticsParams) => {
                const path = pathOf(uri)
                const file = files.files.find((file) => file.path === path)
                if (file) isTold = true
                // The errors of an older text are replaced soon.
                if (path && (version == null || !file || version === file.version)) take(path, diagnostics)
                return true
            },
            "workspace/diagnostic/refresh": () => {
                ask()
                return true
            },
            "workspace/semanticTokens/refresh": () => {
                color()
                return true
            },
            "window/showMessage": (_, { type, message }: lsp.ShowMessageParams) => {
                if (type <= 2) setMessage(message)
                return true
            },
            // rust-analyzer says with it that it cannot read the project, and when it can again.
            "experimental/serverStatus": (_, { health, message }: { health: string; message?: string | null }) => {
                setMessage((health !== "ok" && message) || undefined)
                return true
            },
            // The log of the server has it.
            "window/logMessage": () => true,
        },
        extensions: [
            {
                clientCapabilities: {
                    window: { workDoneProgress: true },
                    workspace: { diagnostics: { refreshSupport: true }, semanticTokens: { refreshSupport: true } },
                    textDocument: { publishDiagnostics: { versionSupport: true }, semanticTokens: TOKENS },
                    experimental: { serverStatusNotification: true },
                },
            },
        ],
    })

    // The client would keep a request too until there is a connection, and then send it before the documents.
    const { request } = client
    client.request = async <Params, Result>(method: string, params: Params): Promise<Result> => {
        const { textDocument } = params as Partial<lsp.TextDocumentPositionParams>
        const file = files.files.find((file) => file.uri === textDocument?.uri)
        const [text, end] = [file?.doc, Date.now() + MAX_WAIT]
        // In another text, the place of the question is another one.
        while (untrack(state).type === "ready" && file?.doc === text && Date.now() < end) {
            try {
                return (await request.call(client, method, params)) as Result
            } catch (error) {
                if (!IS_BUSY.includes((error as lsp.ResponseError).code)) throw error
                await new Promise((done) => setTimeout(done, ASK_AGAIN_AFTER))
            }
        }
        return null as Result
    }

    let timer: ReturnType<typeof setTimeout> | undefined
    const sync = () => {
        clearTimeout(timer)
        timer = setTimeout(() => {
            client.sync()
            // A view that is still behind is added again.
            for (const file of files.files) for (const view of [...file.behind]) showErrors(view, file, errors().get(file.path))
            ask()
            color()
        }, SYNC_AFTER)
    }

    let socket: WebSocket | undefined
    let reason: Ended | undefined
    const connect = () => {
        if (socket || files.files.length === 0 || untrack(connection) !== "open") return
        setState({ type: "starting" })
        setMessage(undefined)
        const next = openSocket(`/language?${new URLSearchParams({ server: known.name, folder })}`)
        socket = next
        const handlers = new Set<(message: string) => void>()
        const begin = () => {
            next.onmessage = ({ data }: MessageEvent<string>) => {
                for (const handle of handlers) handle(data)
            }
            files.isConnected = true
            client.connect({
                send: (message) => next.send(message),
                subscribe: (handler) => handlers.add(handler),
                unsubscribe: (handler) => handlers.delete(handler),
            })
            setWorking(true)
            const start = () => {
                setState({ type: "ready" })
                look()
                ask()
                color()
            }
            // It fails when the connection has ended before that, which `disconnect` handles.
            client.initializing.then(start, () => {})
        }
        // The first message is the answer to the login.
        next.onmessage = begin
        next.onclose = disconnect
    }
    const disconnect = () => {
        if (!socket) return
        // A dead connection takes long to close, and nothing it still brings may count.
        socket.onmessage = socket.onclose = null
        socket.close()
        socket = undefined
        files.isConnected = isTold = false
        client.disconnect()
        // Nobody answers them any more, and the completion would wait for that.
        // biome-ignore lint/complexity/useLiteralKeys: it is private
        for (const request of client["requests"].splice(0)) request.reject({ code: -32800, message: "The connection has ended." })
        work.clear()
        for (const path of [...errors().keys()]) take(path, [])

        const ended = reason
        reason = undefined
        if (ended && ended.type !== "outdated") return setState(ended)
        setState({ type: "starting" })
        // It has ended for another environment, or because of one that is new.
        if (ended) askParts().then(connect)
        else setTimeout(connect, RETRY)
    }
    // The user turns to this tab again. Another folder can have installed the program in the meantime.
    addEventListener("focus", () => {
        const now = untrack(state)
        if (now.type === "taken" || (now.type === "missing" && !now.text)) connect()
    })

    const close = (file: OpenFile) => {
        files.files = files.files.filter((other) => other !== file)
        if (files.isConnected) client.didClose(file.uri)
        if (files.files.length === 0) disconnect()
    }

    createRoot(() => {
        createEffect(() => {
            if (connection() !== "open") disconnect()
            else if (untrack(state).type === "starting") connect()
        })
        createEffect(() => {
            const open = documents()
            for (const file of files.files.filter((file) => !open.includes(file.document) || file.document.path() !== file.path)) {
                close(file)
            }
        })
        // Its program was just installed, or the user has started it in the view.
        createEffect(() => {
            if (wantedServer()?.name === known.name && untrack(state).type !== "ready") connect()
        })
        // sai changes files too, also those that no view shows.
        createEffect(() => {
            for (const document of documents()) document.text()
            sync()
        })
    })

    return {
        known,
        folder,
        client,
        state,
        isWorking,
        errors,
        message,
        isReady: () => state().type === "ready",
        /** What is known about a file already. */
        show(view: EditorView, file: OpenFile) {
            showErrors(view, file, errors().get(file.path))
            file.showTokens()
            if (file.tokens?.text !== file.doc) color()
        },
        /** Starts it again after it has ended. */
        connect,
        /** Another server has the document now. */
        close(document: Document) {
            files.files.filter((file) => file.document === document).forEach(close)
        },
        /** The file that the server has open for a document. */
        open(document: Document): OpenFile {
            for (const other of servers.values()) if (other.client !== client) other.close(document)
            const open = files.files.find((file) => file.document === document && file.path === document.path())
            if (open) return open
            const file = new OpenFile(document, known)
            files.files.push(file)
            if (files.isConnected) client.didOpen(file)
            sync()
            // One that has ended starts again only when the user wants it.
            if (untrack(state).type === "starting") connect()
            return file
        },
    }
}

const servers = new Map<string, Server>()

/** The server for a part of the project. */
export function serverFor(known: LanguageServer, folder: string): Server {
    const key = `${known.name} ${folder}`
    let server = servers.get(key)
    if (!server) {
        server = createServer(known, folder)
        servers.set(key, server)
    }
    return server
}

export function serverOfView(view: EditorView): Server | undefined {
    const client = LSPPlugin.get(view)?.client
    return client && [...servers.values()].find((server) => server.client === client)
}
