import { LSPClient, LSPPlugin, Workspace, type WorkspaceFile } from "@codemirror/lsp-client"
import type { Text } from "@codemirror/state"
import type { DecorationSet, EditorView } from "@codemirror/view"
import { createEffect, createRoot, createSignal, untrack } from "solid-js"
import type * as lsp from "vscode-languageserver-protocol"
import { changesTo } from "../editor/compare.ts"
import { type Document, documents } from "../editor/documents.ts"
import { isInFocusedGroup } from "../page/focus.ts"
import { isOutside } from "../paths.ts"
import { connection, openSocket, project, RETRY, type Socket, wholePath } from "../server.ts"
import type { Ended } from "../types/Ended.ts"
import type { LanguageServer } from "../types/LanguageServer.ts"
import { clean, highlightLanguage } from "./documentation.ts"
import { sameDiagnostics, showErrors, withoutRepeated } from "./errors.ts"
import { askParts, languageIn } from "./languages.ts"
import { wantedServer } from "./programs.ts"
import { read, setTokens } from "./tokens.ts"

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

/** What the page can do with completions, fixes and new names. What a server resolves later comes only for the one that is chosen. */
const EDITS: lsp.TextDocumentClientCapabilities = {
    completion: {
        completionItem: { labelDetailsSupport: true, resolveSupport: { properties: ["additionalTextEdits", "documentation"] } },
    },
    codeAction: {
        codeActionLiteralSupport: {
            codeActionKind: { valueSet: ["quickfix", "refactor", "refactor.extract", "refactor.inline", "refactor.rewrite"] },
        },
        dataSupport: true,
        disabledSupport: true,
        isPreferredSupport: true,
        resolveSupport: { properties: ["edit"] },
    },
    rename: { prepareSupport: true },
}

/** A server names the files by their address. Each one writes it differently, so only paths are compared. */
export function pathOf(uri: string): string | undefined {
    if (!uri.startsWith("file://")) return undefined
    const [path, folder] = [decodeURIComponent(uri.slice("file://".length)), `${project()?.folder}/`]
    return path.startsWith(folder) ? path.slice(folder.length) : path
}

export function uriOf(path: string): string {
    return `file://${wholePath(path).split("/").map(encodeURIComponent).join("/")}`
}

/** A document that the server has open. It stays that until its last tab is closed, also while nothing shows it. */
export class OpenFile implements WorkspaceFile {
    readonly uri: string
    readonly path: string
    readonly document: Document
    readonly languageId: string
    /** The editors and the diffs that show it, in all groups. */
    readonly views = new Set<EditorView>()
    /** Those that do not show the last errors, because the server does not have their text. */
    readonly behind = new Set<EditorView>()
    version = 0
    /** The text that the server knows. */
    doc: Text
    /** The text that the errors of the server are for. It has said none for this one yet. */
    errorsDoc: Text | undefined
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
        const shown = [...this.views].filter((view) => view.dom.clientWidth > 0)
        // Two groups can show the same file, and the user types in the focused one.
        return shown.find((view) => isInFocusedGroup(view.dom)) ?? shown[0] ?? null
    }

    showTokens() {
        const { tokens, doc } = this
        if (tokens?.text !== doc) return
        for (const view of this.views) {
            const plugin = LSPPlugin.get(view)
            // The user can have typed since the server got the text.
            if (plugin?.syncedDoc.eq(doc)) view.dispatch({ effects: setTokens.of(tokens.found.map(plugin.unsyncedChanges)) })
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
            // Two views with the same text have two objects for it.
            const plugins = [...file.views].flatMap((view) => (view.state.doc.eq(now) ? (LSPPlugin.get(view) ?? []) : []))
            const known = plugins.find((plugin) => plugin.syncedDoc.eq(prevDoc))
            const changes = now.eq(prevDoc) ? undefined : (known?.unsyncedChanges ?? changesTo(prevDoc, now))
            for (const plugin of plugins) plugin.clear()
            if (!changes) return []
            file.doc = now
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

/** Runs something again only after its last run has ended, and once for all that wanted it meanwhile. */
function oneByOne(run: () => Promise<void>) {
    let [isRunning, isWanted] = [false, false]
    return async () => {
        isWanted = isRunning
        if (isRunning) return
        isRunning = true
        do {
            isWanted = false
            await run()
        } while (isWanted)
        isRunning = false
    }
}

/** The texts that a server has from the page, by path. */
export type Known = Map<string, { doc: Text; version: number }>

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
    /** The texts of files that the server has only for the next answer. */
    const lent: Known = new Map()

    const work = new Set<lsp.ProgressToken>()
    let quiet: ReturnType<typeof setTimeout> | undefined
    const look = () => {
        clearTimeout(quiet)
        if (work.size > 0) setWorking(true)
        else quiet = setTimeout(() => setWorking(false), QUIET_AFTER)
    }

    /** What the server sends by itself, and what it answers when it is asked. Both count, such as cargo and rust-analyzer itself. */
    const [sent, answered] = [new Map<string, lsp.Diagnostic[]>(), new Map<string, lsp.Diagnostic[]>()]
    const take = (from: typeof sent, path: string, found: lsp.Diagnostic[]) => {
        // Many files of a library have errors when they are looked at alone.
        if (isOutside(path)) return
        from.set(path, found)
        const all = withoutRepeated([...(answered.get(path) ?? []), ...(sent.get(path) ?? [])])
        const file = files.files.find((file) => file.path === path)
        // The report is for the text that the server has now, until it says again.
        if (file) file.errorsDoc = file.doc
        const now = untrack(errors)
        // The same report again, such as after a sync, must not reach the views again.
        const before = now.get(path)
        if (before && sameDiagnostics(before, all)) return
        if (all.length > 0) now.set(path, all)
        else if (!now.delete(path)) return
        setErrors(now)
        for (const view of file?.views ?? []) showErrors(view, file as OpenFile, all)
    }

    /** The file on screen comes first. */
    const inOrder = () => files.files.toSorted((one, other) => Number(other.getView() !== null) - Number(one.getView() !== null))
    /** Asks for the errors of all open files, because a change in one of them can lead to errors in others. */
    const ask = oneByOne(async () => {
        if (!client.serverCapabilities?.diagnosticProvider) return
        for (const file of inOrder()) {
            const { version } = file
            const params = { textDocument: { uri: file.uri } }
            const request = client.request<typeof params, lsp.DocumentDiagnosticReport>("textDocument/diagnostic", params)
            const report = await request.catch(() => undefined)
            if (report?.kind === "full" && file.version === version) take(answered, file.path, report.items)
        }
    })

    /** Asks what the names on screen stand for. */
    const color = oneByOne(async () => {
        const provider = client.serverCapabilities?.semanticTokensProvider
        if (!provider) return
        for (const file of files.files.filter((file) => file.getView())) {
            const { doc: text } = file
            const params = { textDocument: { uri: file.uri } }
            const request = client.request<typeof params, lsp.SemanticTokens | null>("textDocument/semanticTokens/full", params)
            const answer = await request.catch(() => null)
            if (!answer || file.doc !== text) continue
            file.tokens = { text, found: read(answer.data, provider.legend, text) }
            file.showTokens()
        }
    })

    /** A server lists the names of all packages when it is asked for the first time, which can take a second. */
    const warmUp = () => {
        const [file] = inOrder()
        if (!file || !client.serverCapabilities?.completionProvider) return
        const params = { textDocument: { uri: file.uri }, position: { line: file.doc.lines - 1, character: 0 } }
        client.request("textDocument/completion", params).catch(() => {})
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
                // The errors of an older text are replaced soon.
                if (path && (version == null || !file || version === file.version)) take(sent, path, diagnostics)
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
                    workspace: {
                        workspaceEdit: { documentChanges: true },
                        diagnostics: { refreshSupport: true },
                        semanticTokens: { refreshSupport: true },
                    },
                    textDocument: { diagnostic: {}, publishDiagnostics: { versionSupport: true }, semanticTokens: TOKENS, ...EDITS },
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

    let socket: Socket | undefined
    let reason: Ended | undefined
    const connect = (isReturning = false) => {
        if (socket || files.files.length === 0 || untrack(connection) !== "open") return
        setState({ type: "starting" })
        setMessage(undefined)
        const query = new URLSearchParams({ server: known.name, folder, isReturning: String(isReturning) })
        const handlers = new Set<(message: string) => void>()
        const hear = (data: unknown) => {
            for (const handle of handlers) handle(data as string)
        }
        const begin = () => {
            files.isConnected = true
            client.connect({
                send: (message) => socket?.send(message),
                subscribe: (handler) => handlers.add(handler),
                unsubscribe: (handler) => handlers.delete(handler),
            })
            setWorking(true)
            const start = () => {
                setState({ type: "ready" })
                look()
                ask()
                color()
                warmUp()
            }
            // The first answer can take any time, such as while the server reads a large project.
            // biome-ignore lint/complexity/useLiteralKeys: it is private
            for (const { timeout } of client["requests"]) clearTimeout(timeout)
            // It fails when the connection has ended before that, which `disconnect` handles.
            client.initializing.then(start, () => {})
        }
        socket = openSocket(`/language?${query}`, (data, isFirst) => (isFirst ? begin() : hear(data)), disconnect)
    }
    const disconnect = () => {
        if (!socket) return
        socket.close()
        socket = undefined
        files.isConnected = false
        lent.clear()
        client.disconnect()
        // Nobody answers them any more, and the completion would wait for that.
        // biome-ignore lint/complexity/useLiteralKeys: it is private
        for (const request of client["requests"].splice(0)) request.reject({ code: -32800, message: "The connection has ended." })
        work.clear()
        answered.clear()
        for (const path of [...sent.keys(), ...errors().keys()]) take(sent, path, [])

        const ended = reason
        reason = undefined
        if (ended && ended.type !== "outdated") return setState(ended)
        setState({ type: "starting" })
        // It has ended for another environment, or because of one that is new.
        if (ended) askParts().then(() => connect())
        else setTimeout(connect, RETRY)
    }
    // The user turns to this tab again. Another folder can have installed the program in the meantime.
    addEventListener("focus", () => {
        const now = untrack(state)
        if (now.type === "taken" || (now.type === "missing" && !now.text)) connect(true)
    })

    const close = (file: OpenFile) => {
        files.files = files.files.filter((other) => other !== file)
        // Nobody asks for them again.
        take(answered, file.path, [])
        if (files.isConnected) client.didClose(file.uri)
        if (files.files.length === 0) disconnect()
    }

    createRoot(() => {
        createEffect(() => {
            if (connection() !== "open") disconnect()
            else if (untrack(state).type === "starting") connect()
        })
        createEffect(() => {
            const open = new Map(documents().map((document) => [document, document.path()]))
            for (const file of files.files.filter(({ document, path }) => open.get(document) !== path)) close(file)
        })
        // Its program was just installed, or the user has started it in the view. An installation does not start one that was stopped.
        createEffect(() => {
            if (wantedServer()?.name === known.name && untrack(state).type !== "ready") connect(true)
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
        connect: () => connect(),
        isOpen: (path: string) => files.files.some((file) => file.path === path),
        texts: (): Known => new Map([...lent, ...files.files.map(({ path, doc, version }) => [path, { doc, version }] as const)]),
        /** Gives the server the text of a file that it has not open, in place of what it has read from the disk. */
        lend(path: string, doc: Text) {
            if (!files.isConnected || lent.has(path) || files.files.some((file) => file.path === path)) return
            lent.set(path, { doc, version: 0 })
            client.didOpen({ uri: uriOf(path), languageId: languageIn(known, path), version: 0, doc, getView: () => null })
        },
        takeBack(paths = [...lent.keys()]) {
            for (const path of paths) if (lent.delete(path)) client.didClose(uriOf(path))
        },
        /** The file that a view shows. */
        fileOf: (view: EditorView) => files.files.find((file) => file.views.has(view)),
        /** The view on screen that shows a document. */
        viewOf: (document: Document) => files.files.find((file) => file.document === document)?.getView() ?? undefined,
        /** Another server has the document now. */
        close(document: Document) {
            files.files.filter((file) => file.document === document).forEach(close)
        },
        /** The file that the server has open for a document. */
        open(document: Document): OpenFile {
            for (const other of servers.values()) if (other.client !== client) other.close(document)
            const open = files.files.find((file) => file.document === document && file.path === document.path())
            if (open) return open
            this.takeBack([document.path()])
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

/** Tells after an answer whether the user still waits for it: in the same group, with the same text and the same cursor. */
export function waitIn(view: EditorView): () => boolean {
    const { doc, selection } = view.state
    return () => view.state.doc === doc && view.state.selection.eq(selection) && isInFocusedGroup(view.dom)
}

export function serverOfView(view: EditorView): Server | undefined {
    const client = LSPPlugin.get(view)?.client
    return client && [...servers.values()].find((server) => server.client === client)
}
