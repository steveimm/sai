import assert from "node:assert/strict"
import { beforeEach, test } from "node:test"
import { Text } from "@codemirror/state"
import { createEffect, createRoot } from "solid-js"
import { answer, connections, latest, listeners, open, pass, posted, reset, server, settle, text } from "./fake-server.ts"

const { featuresOf, none } = await import("../src/editor/codemirror.ts")
const { leadTo, serverOf, unserved } = await import("../src/language/languages.ts")
const { pathOf, uriOf } = await import("../src/language/language.ts")
const { moveDocuments } = await import("../src/editor/documents.ts")
const programs = await import("../src/language/programs.ts")
const { closeTab, openTab } = await import("../src/page/tabs.ts")

const publish = (path: string, version: number | undefined, message: string) => {
    const range = { start: { line: 0, character: 0 }, end: { line: 0, character: 1 } }
    latest().say({ method: "textDocument/publishDiagnostics", params: { uri: uriOf(path), version, diagnostics: [{ range, message }] } })
}
const errorsOf = (path: string) =>
    server
        .errors()
        .get(path)
        ?.map(({ message }) => message)

beforeEach(reset)

test("an address is a path of the project, also with characters that each server writes in its own way", () => {
    for (const path of ["src/a b.py", "src/ä+#%.py", "/usr/include/c++/15/vector"]) assert.equal(pathOf(uriOf(path)), path)
    assert.equal(pathOf("file:///usr/include/c%2B%2B/15/vector"), "/usr/include/c++/15/vector")
    assert.equal(pathOf("file:///usr/include/c++/15/vector"), "/usr/include/c++/15/vector")
    assert.equal(pathOf("file:///work-old/a.py"), "/work-old/a.py")
    assert.equal(pathOf("untitled:a"), undefined)
})

test("a key does not connect a file with its server again, and one that gets too large has none", async () => {
    const document = await open("a.py", "one\n")
    /** Whether each run has found nothing to connect. Node cannot load what it finds. */
    const found: Promise<boolean>[] = []
    const stop = createRoot((dispose) => {
        createEffect(() => {
            const run = featuresOf(document)
            found.push(
                run.then(
                    (extension) => extension === none,
                    () => false,
                ),
            )
        })
        return dispose
    })
    for (const text of ["one two\n", "one two three\n"]) document.edit(Text.of([text]))
    assert.deepEqual(await Promise.all(found), [false])

    const large = Text.of(["#".repeat(500_001)])
    document.edit(large)
    document.edit(large.replace(0, 0, Text.of(["#"])))
    assert.deepEqual([await Promise.all(found), [...unserved()]], [[false, true], ["a.py"]])
    document.edit(Text.of(["one"]))
    assert.deepEqual([found.length, [...unserved()]], [3, []])
    stop()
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

test("a file outside has only the server that has led to it, which hears of each change", async () => {
    await open("a.py", "")
    await answer()
    assert.equal(serverOf("/lib/b.py"), undefined)
    leadTo("/lib/b.py", server)
    assert.equal(serverOf("/lib/b.py")?.name, "ty")
    const document = await open("/lib/b.py", "one")
    document.edit(Text.of(["one two"]))
    await pass(300)
    const [{ textDocument, contentChanges }] = latest().got("textDocument/didChange")
    assert.deepEqual([textDocument.uri, contentChanges.length], ["file:///lib/b.py", 1])
})

test("a file that is closed or gets another name takes its errors with it", async () => {
    const document = await open("old.py", "wrong")
    await open("other.py", "")
    await answer()
    const asked = () => latest().sent.filter((message) => message.method === "textDocument/diagnostic")
    const range = { start: { line: 0, character: 0 }, end: { line: 0, character: 1 } }
    const report = async (messages: string[]) => {
        const items = messages.map((message) => ({ range, message }))
        latest().say({ jsonrpc: "2.0", id: asked().at(-1)?.id, result: { kind: "full", items } })
        await settle()
    }
    await report(["wrong"])
    await report([])
    assert.deepEqual([...server.errors().keys()], ["old.py"])

    moveDocuments("old.py", "new.py")
    await settle()
    assert.deepEqual(latest().got("textDocument/didClose"), [{ textDocument: { uri: uriOf("old.py") } }])
    assert.deepEqual([...server.errors().keys()], [])
    server.open(document)
    await pass(300)
    await report([])
    await report(["wrong"])
    assert.deepEqual([...server.errors().keys()], ["new.py"])
    closeTab({ kind: "file", path: "new.py" })
    await settle()
    assert.deepEqual([...server.errors().keys()], [])
})
