/** The page without a browser, connected to a language server whose answers a test gives. */
import { mock } from "node:test"
import type { Text } from "@codemirror/state"
import type * as lsp from "vscode-languageserver-protocol"
import type { Ended } from "../src/types/Ended.ts"
import type { LanguageServer } from "../src/types/LanguageServer.ts"
import type { Save } from "../src/types/Save.ts"
import type { Together } from "../src/types/Together.ts"

const ty: LanguageServer = { name: "ty", hasEnvironments: false, files: { py: "python" } }
/** One that each part of the project has for itself. */
const parted: LanguageServer = { name: "parted", hasEnvironments: true, files: { part: "part" } }
/** What is on disk. */
export const files = new Map<string, string>()
/** What the page has asked for about the servers themselves. */
export const posted: string[] = []
export const listeners = new Map<string, () => void>()
/** The connections to the language server, the latest one last. */
export const connections: Socket[] = []
let main!: Socket

interface Message {
    id?: number
    method?: string
    // biome-ignore lint/suspicious/noExplicitAny: each method has other ones
    params?: any
}

class Socket {
    address: string
    sent: Message[] = []
    onopen = () => {}
    onclose: (() => void) | null = () => {}
    onmessage: ((_: { data: string }) => void) | null = null

    constructor(address: string) {
        this.address = address
        if (address.endsWith("/socket")) main = this
        else connections.push(this)
    }

    close() {}
    send(text: string) {
        this.sent.push(JSON.parse(text))
    }
    say(message: object) {
        this.onmessage?.({ data: JSON.stringify(message) })
    }
    /** What the page has sent with this method. */
    got(method: string) {
        return this.sent.filter((message) => message.method === method).map((message) => message.params)
    }
    end(ended: Ended) {
        this.say({ jsonrpc: "2.0", method: "sai/ended", params: ended })
        this.onclose?.()
    }
}

const hashOf = (text: string | undefined) => `hash of ${text}`
const refuse = (error: string) => Response.json({ error }, { status: 409 })

/** Files that cannot be written. */
export const locked = new Set<string>()

/** Saves one file, or all or none of several. */
function save(input: Save | Together): Response {
    const wanted = "files" in input ? input.files : [input]
    for (const { path, hash } of wanted) {
        if (hash !== hashOf(files.get(path))) return refuse(`${path} has changed on disk.`)
        if (locked.has(path)) return Response.json({ error: `Cannot write ${path}.` }, { status: 500 })
    }
    for (const { path, text } of wanted) files.set(path, text)
    return Response.json("files" in input ? null : { hash: hashOf(input.text) })
}

const storage = { getItem: () => null, setItem: () => {}, removeItem: () => {} }
Object.assign(globalThis, {
    WebSocket: Socket,
    addEventListener: (name: string, listener: () => void) => listeners.set(name, listener),
    // CodeMirror looks at the styles.
    document: { visibilityState: "visible", addEventListener: () => {}, documentElement: { style: {} } },
    localStorage: storage,
    sessionStorage: storage,
    history: { replaceState: () => {} },
    location: { hash: "", search: "", protocol: "http:", host: "a" },
    fetch: async (address: string, init?: RequestInit) => {
        const path = new URL(address, "http://a").searchParams.get("path") ?? ""
        if (address.includes("/api/languages/")) {
            if (init?.method === "POST") posted.push(`${address.split("/").at(-1)} ${init.body}`)
            return Response.json(address.includes("/part?") ? { folder: path.split("/")[0], environment: null, isChosen: false } : null)
        }
        if (address.includes("/api/languages?")) return Response.json({ servers: [], warning: null })
        if (!address.includes("/api/file")) return Response.json({ id: "1", folder: "/work", version: "1", languageServers: [ty, parted] })
        if (init?.method !== "GET") return save(JSON.parse(String(init?.body)))
        return Response.json({ text: files.get(path), hash: hashOf(files.get(path)) })
    },
})

const { documentAt } = await import("../src/editor/documents.ts")
const { serverFor } = await import("../src/language/language.ts")
const { start } = await import("../src/server.ts")
const { closeTab, openTab, tabs } = await import("../src/page/tabs.ts")

export const settle = async () => {
    for (let index = 0; index < 5; index++) await new Promise((done) => setImmediate(done))
}
export const pass = async (time: number) => {
    mock.timers.tick(time)
    // Without a sign of life, the page would give up all its connections.
    main.say({ type: "alive" })
    await settle()
}
mock.timers.enable({ apis: ["setTimeout"] })
start()
await settle()
main.say({ type: "alive" })
export const server = serverFor(ty, "")
export const latest = () => connections[connections.length - 1]
export const text = (path: string) => documentAt(path).text() as Text

export async function open(path: string, content: string) {
    files.set(path, content)
    openTab({ kind: "file", path })
    const document = documentAt(path)
    await settle()
    server.open(document)
    return document
}

/** The language server accepts the page. */
export async function answer() {
    latest().say({ type: "alive" })
    const id = latest().sent.find((message) => message.method === "initialize")?.id
    const capabilities: lsp.ServerCapabilities = {
        textDocumentSync: 2,
        codeActionProvider: true,
        diagnosticProvider: { interFileDependencies: true, workspaceDiagnostics: false },
    }
    latest().say({ jsonrpc: "2.0", id, result: { capabilities } })
    await settle()
}

/** Closes everything, so that the next test starts with a new connection. */
export async function reset() {
    tabs().forEach(closeTab)
    await pass(3000)
    connections.length = 0
    files.clear()
    locked.clear()
}
