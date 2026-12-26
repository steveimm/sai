import assert from "node:assert/strict"
import { beforeEach, mock, test } from "node:test"
import { Text } from "@codemirror/state"
import type * as lsp from "vscode-languageserver-protocol"
import type { Ended } from "../src/types/Ended.ts"
import type { LanguageServer } from "../src/types/LanguageServer.ts"

const ty: LanguageServer = { name: "ty", hasEnvironments: false, files: { py: "python" } }
/** One that each part of the project has for itself. */
const parted: LanguageServer = { name: "parted", hasEnvironments: true, files: { part: "part" } }
const files = new Map<string, string>()
const posted: string[] = []
const listeners = new Map<string, () => void>()
/** The connections to the language server, the latest one last. */
const connections: Socket[] = []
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
    fetch: async (address: string, init: RequestInit) => {
        const path = new URL(address, "http://a").searchParams.get("path") ?? ""
        if (address.includes("/api/languages/")) {
            if (init.method === "POST") posted.push(`${address.split("/").at(-1)} ${init.body}`)
            return Response.json(address.includes("/part?") ? { folder: path.split("/")[0], environment: null, isChosen: false } : null)
        }
        if (address.includes("/api/languages?")) return Response.json({ servers: [], warning: null })
        if (!address.includes("/api/file")) return Response.json({ id: "1", folder: "/work", version: "1", languageServers: [ty, parted] })
        return Response.json({ text: files.get(path), hash: `hash of ${files.get(path)}` })
    },
})

const { documentAt } = await import("../src/documents.ts")
const { pathOf, serverFor, uriOf } = await import("../src/language.ts")
const { start } = await import("../src/server.ts")
const { closeTab, openTab, tabs } = await import("../src/tabs.ts")
const programs = await import("../src/programs.ts")

const settle = async () => {
    for (let index = 0; index < 5; index++) await new Promise((done) => setImmediate(done))
}
const pass = async (time: number) => {
    mock.timers.tick(time)
    // Without a sign of life, the page would give up all its connections.
    main.say({ type: "alive" })
    await settle()
}
mock.timers.enable({ apis: ["setTimeout"] })
start()
await settle()
main.say({ type: "alive" })
const server = serverFor(ty, "")
const latest = () => connections[connections.length - 1]
const text = (path: string) => documentAt(path).text() as Text

async function open(path: string, content: string) {
    files.set(path, content)
    openTab({ kind: "file", path })
    const document = documentAt(path)
    await settle()
    server.open(document)
    return document
}

/** The language server accepts the page. */
async function answer() {
    latest().say({ type: "alive" })
    const id = latest().sent.find((message) => message.method === "initialize")?.id
    const capabilities: lsp.ServerCapabilities = {
        textDocumentSync: 2,
        diagnosticProvider: { interFileDependencies: true, workspaceDiagnostics: false },
    }
    latest().say({ jsonrpc: "2.0", id, result: { capabilities } })
    await settle()
}

const publish = (path: string, version: number | undefined, message: string) => {
    const range = { start: { line: 0, character: 0 }, end: { line: 0, character: 1 } }
    latest().say({ method: "textDocument/publishDiagnostics", params: { uri: uriOf(path), version, diagnostics: [{ range, message }] } })
}
const errorsOf = (path: string) =>
    server
        .errors()
        .get(path)
        ?.map(({ message }) => message)

beforeEach(async () => {
    tabs().forEach(closeTab)
    await pass(3000)
    connections.length = 0
})

test("an address is a path of the project, also with characters that each server writes in its own way", () => {
    for (const path of ["src/a b.py", "src/ä+#%.py", "/usr/include/c++/15/vector"]) assert.equal(pathOf(uriOf(path)), path)
    assert.equal(pathOf("file:///usr/include/c%2B%2B/15/vector"), "/usr/include/c++/15/vector")
    assert.equal(pathOf("file:///usr/include/c++/15/vector"), "/usr/include/c++/15/vector")
    assert.equal(pathOf("file:///work-old/a.py"), "/work-old/a.py")
    assert.equal(pathOf("untitled:a"), undefined)
})

test("the server gets the unsaved text, and all of it again after the connection was lost", async () => {
    const document = await open("a.py", "one\ntwo\n")
    assert.deepEqual(latest().got("textDocument/didOpen"), [])
    await answer()
    assert.equal(latest().got("textDocument/didOpen")[0].textDocument.text, "one\ntwo\n")

    const long = Text.of(["one", ...Array(500).fill("line"), ""])
    document.edit(long)
    document.edit(long.replace(4, 8, Text.of(["new"])))
    await pass(300)
    // Many keys are one message.
    assert.equal(latest().got("textDocument/didChange").length, 1)
    document.edit(text("a.py").replace(0, 3, Text.of(["1"])))
    await pass(300)
    const range = { start: { line: 0, character: 0 }, end: { line: 0, character: 3 } }
    assert.deepEqual(latest().got("textDocument/didChange")[1].contentChanges, [{ range, text: "1" }])

    latest().onclose?.()
    document.edit(text("a.py").replace(0, 1, Text.of(["last"])))
    await pass(3000)
    assert.equal(connections.length, 2)
    await answer()
    assert.match(latest().got("textDocument/didOpen")[0].textDocument.text, /^last\nnew\n/)
    assert.deepEqual(latest().got("textDocument/didChange"), [])

    await open("other.py", "")
    closeTab({ kind: "file", path: "a.py" })
    await settle()
    assert.equal(latest().got("textDocument/didClose").length, 1)
})

test("a server that has crashed stays down until the user starts it, and nothing waits for it", async () => {
    await open("b.py", "b")
    await answer()
    publish("b.py", 0, "wrong")
    assert.deepEqual(errorsOf("b.py"), ["wrong"])
    const waiting = server.client.request("textDocument/hover", {})
    await settle()
    latest().end({ type: "crashed", text: "out of memory" })
    await assert.rejects(waiting)
    assert.equal(errorsOf("b.py"), undefined)
    assert.equal(await server.client.request("textDocument/hover", {}), null)

    await open("c.py", "c")
    await pass(10_000)
    assert.deepEqual([connections.length, server.state().type], [1, "crashed"])
    server.connect()
    await answer()
    assert.deepEqual([connections.length, server.state().type], [2, "ready"])
    // The old request does not reach the new one.
    assert.deepEqual(latest().got("textDocument/hover"), [])
    assert.equal(latest().got("textDocument/didOpen").length, 2)
})

test("a request that a busy server gives up is sent again, but not for another text", async () => {
    const document = await open("busy.py", "busy")
    await answer()
    const params = { textDocument: { uri: uriOf("busy.py") }, position: { line: 0, character: 0 } }
    const asked = () => latest().sent.filter((message) => message.method === "textDocument/references")
    const refuse = async (code: number) => {
        latest().say({ jsonrpc: "2.0", id: asked().at(-1)?.id, error: { code, message: "content modified" } })
        await settle()
        await pass(300)
    }
    const found = server.client.request("textDocument/references", params)
    await settle()
    await refuse(-32801)
    await refuse(-32802)
    assert.equal(asked().length, 3)
    latest().say({ jsonrpc: "2.0", id: asked()[2].id, result: ["here"] })
    assert.deepEqual(await found, ["here"])

    const outdated = server.client.request("textDocument/references", params)
    await settle()
    document.edit(Text.of(["busier"]))
    await pass(300)
    await refuse(-32801)
    assert.deepEqual([await outdated, asked().length], [null, 4])

    const wrong = server.client.request("textDocument/references", params)
    await settle()
    latest().say({ jsonrpc: "2.0", id: asked()[4].id, error: { code: -32603, message: "broken" } })
    await assert.rejects(wrong)
})

test("a tab whose server was taken gets it back when the user turns to it", async () => {
    await open("d.py", "d")
    await answer()
    latest().end({ type: "taken" })
    await pass(10_000)
    assert.equal(connections.length, 1)
    listeners.get("focus")?.()
    assert.equal(connections.length, 2)
    await answer()

    // After a change of the packages, the next one starts by itself.
    latest().end({ type: "outdated" })
    await settle()
    assert.equal(connections.length, 3)
})

test("only the focus says that the user has just come back", async () => {
    const isReturning = () => new URL(latest().address, "http://a").searchParams.get("isReturning")
    await open("h.py", "h")
    await answer()
    assert.equal(isReturning(), "false")
    latest().end({ type: "taken" })
    listeners.get("focus")?.()
    assert.equal(isReturning(), "true")
    await answer()
    latest().end({ type: "stopped" })
    listeners.get("focus")?.()
    assert.equal(connections.length, 2)
    server.connect()
    assert.equal(isReturning(), "false")
})

test("a server can take any time for its start", async () => {
    await open("i.py", "i")
    latest().say({ type: "alive" })
    for (let time = 0; time < 70_000; time += 10_000) await pass(10_000)
    await answer()
    assert.deepEqual([connections.length, server.state().type], [1, "ready"])
})

test("a start counts for each part with an open file, also when nothing has shown it yet", async () => {
    await programs.start("parted")
    for (const path of ["one/a.part", "one/b.part", "two/c.part"]) openTab({ kind: "file", path })
    await programs.start("parted")
    const folders = ["", "one", "two"]
    assert.deepEqual(
        posted,
        folders.map((folder) => `start ${JSON.stringify({ server: "parted", folder })}`),
    )
})

test("errors come from both ways in which a server gives them, and only for the text that it knows", async () => {
    const document = await open("e.py", "e")
    await open("f.py", "f")
    await answer()
    const asked = () => latest().sent.filter((message) => message.method === "textDocument/diagnostic")
    const range = { start: { line: 0, character: 0 }, end: { line: 0, character: 1 } }
    const report = async (message: string) => {
        latest().say({ jsonrpc: "2.0", id: asked().at(-1)?.id, result: { kind: "full", items: [{ range, message }] } })
        await settle()
    }
    await report("in e")
    await report("in f")
    assert.deepEqual([errorsOf("e.py"), errorsOf("f.py"), asked().length], [["in e"], ["in f"], 2])
    publish("e.py", 0, "by cargo")
    assert.deepEqual(errorsOf("e.py"), ["in e", "by cargo"])

    // After a change, the errors of the other file can be different too. An answer for an older text does not count.
    document.edit(Text.of(["ef"]))
    await pass(300)
    publish("e.py", 0, "old")
    assert.deepEqual(errorsOf("e.py"), ["in e", "by cargo"])
    assert.equal(asked().length, 3)
    document.edit(Text.of(["efg"]))
    await pass(300)
    await report("too late")
    await report("new in f")
    assert.deepEqual([errorsOf("e.py"), errorsOf("f.py")], [["in e", "by cargo"], ["new in f"]])
    await report("new in e")
    assert.deepEqual(errorsOf("e.py"), ["new in e", "by cargo"])

    publish("closed.py", undefined, "in a closed file")
    publish("/usr/lib/python/a.py", undefined, "in a library")
    assert.deepEqual([...server.errors().keys()], ["e.py", "f.py", "closed.py"])
})
