import assert from "node:assert/strict"
import { beforeEach, test } from "node:test"
import { Text } from "@codemirror/state"
import type * as lsp from "vscode-languageserver-protocol"
import { answer, files, latest, locked, open, pass, reset, server, settle, text } from "./fake-server.ts"

const { applyEdit, changesOf, editsOf } = await import("../src/language/edits.ts")
const { uriOf } = await import("../src/language/language.ts")
const { isName } = await import("../src/language/rename.ts")
const { openTab } = await import("../src/page/tabs.ts")

beforeEach(reset)

const edit = (line: number, from: number, to: number, newText: string): lsp.TextEdit => {
    return { range: { start: { line, character: from }, end: { line, character: to } }, newText }
}

test("the edits of a file are all about its old text, and what cannot be about it is refused", () => {
    const edits = [edit(0, 0, 0, "a\n"), edit(0, 0, 0, "b\n"), edit(1, 0, 3, "2"), edit(1, 4, 7, "3")]
    assert.equal(
        changesOf(Text.of(["one", "two two"]), edits)
            .apply(Text.of(["one", "two two"]))
            .toString(),
        "a\nb\none\n2 3",
    )
    const text = Text.of(["one two"])
    for (const wrong of [
        [edit(0, 0, 3, "1"), edit(0, 0, 3, "1")],
        [edit(0, 0, 5, "1"), edit(0, 4, 7, "2")],
        [edit(0, 0, 3, "1"), edit(0, 2, 2, "2")],
    ])
        assert.throws(() => changesOf(text, wrong), /the same place twice/)
    for (const wrong of [edit(0, 0, 8, "1"), edit(1, 0, 0, "1")]) assert.throws(() => changesOf(text, [wrong]), /does not exist/)
})

test("an edit of the project is read in both forms, and one that needs more than texts is refused", () => {
    const first = edit(0, 0, 1, "a")
    const textDocument = { uri: "file:///a%20b", version: null }
    assert.deepEqual([...editsOf({ changes: { "file:///a%20b": [first] } })], [["/a b", [first]]])
    assert.deepEqual(
        [
            ...editsOf({
                documentChanges: [
                    { textDocument, edits: [first] },
                    { textDocument, edits: [first] },
                ],
            }),
        ],
        [["/a b", [first, first]]],
    )
    assert.throws(
        () => editsOf({ documentChanges: [{ kind: "rename", oldUri: "file:///a", newUri: "file:///b" }] }),
        /creates, renames or deletes/,
    )
})

test("a new name has to be a name", () => {
    for (const name of ["size_of", "größe", "$a", "r#type", "_"]) assert.ok(isName(name, "area_of"), name)
    for (const name of ["", "not a name", "1a", "a-b", "a.b"]) assert.ok(!isName(name, "area_of"), name)
    // Such as a lifetime or an operator.
    assert.ok(isName("'b", "'a"))
})

/** Asks for the edit as a rename does. */
const rename = () => {
    const params = { textDocument: { uri: uriOf("a.py") }, position: { line: 0, character: 0 }, newName: "new" }
    return applyEdit(server, () => server.client.request<typeof params, lsp.WorkspaceEdit>("textDocument/rename", params), "Not possible.")
}

/** What the server has of the files that the page has opened in it. */
function texts() {
    const known = new Map<string, string>()
    for (const { method, params } of latest().sent) {
        const { uri, text } = params?.textDocument ?? {}
        if (method === "textDocument/didOpen") known.set(uri, text)
        if (method === "textDocument/didClose") known.delete(uri)
        // Each change in these tests is one of the whole text or at its start.
        if (method === "textDocument/didChange") {
            for (const { range, text: added } of params.contentChanges) {
                const lines = (known.get(uri) ?? "").split("\n")
                const offset = ({ line, character }: lsp.Position) =>
                    lines.slice(0, line).join("\n").length + (line > 0 ? 1 : 0) + character
                const old = known.get(uri) ?? ""
                known.set(uri, range ? old.slice(0, offset(range.start)) + added + old.slice(offset(range.end)) : added)
            }
        }
    }
    return known
}

/** Gives each `old` in these texts another name, as a server does. */
function editFor(all: Iterable<[string, string]>): lsp.WorkspaceEdit {
    const changes: Record<string, lsp.TextEdit[]> = {}
    for (const [uri, text] of all) {
        const edits = text.split("\n").flatMap((content, line) => {
            return [...content.matchAll(/\bold\b/g)].map(({ index }) => edit(line, index, index + 3, "new"))
        })
        if (edits.length > 0) changes[uri] = edits
    }
    return { changes }
}

async function reply(result: lsp.WorkspaceEdit | null) {
    await settle()
    const { id } = latest().sent.findLast(({ method }) => method === "textDocument/rename") ?? {}
    latest().say({ jsonrpc: "2.0", id, result })
    await settle()
}

/** Answers with the texts that the server had read from the disk at the start, except where the page has given it others. */
const replyWith = async (read: Map<string, string>) => {
    await settle()
    return reply(editFor(new Map([...[...read].map(([path, text]) => [uriOf(path), text] as const), ...texts()])))
}

const state = async (work: Promise<void>) => {
    const result = await work.then(
        () => "done",
        (error: Error) => error.message,
    )
    await settle()
    return result
}

/** Opens `a.py`, with two other files on disk that the server has read. */
async function begin() {
    files.set("b.py", "from a import old\n").set("c.py", "old()\nold()\n")
    const document = await open("a.py", "old = 1\n")
    await answer()
    return { document, read: new Map(files) }
}

test("a rename changes the text of open files and the others on disk, and those that were saved are saved again", async () => {
    const { document, read } = await begin()
    const work = state(rename())
    await replyWith(read)
    await replyWith(read)
    assert.equal(await work, "done")
    assert.deepEqual([...files.values()], ["from a import new\n", "new()\nnew()\n", "new = 1\n"])
    assert.equal(document.isUnsaved(), false)
    // The server reads the others from the disk again.
    assert.deepEqual([...texts().keys()], [uriOf("a.py")])
})

test("unsaved text stays unsaved, and so does the change of a single file", async () => {
    const { document, read } = await begin()
    document.edit(Text.of(["# mine", "old = 1", ""]))
    await pass(300)
    const work = state(rename())
    await replyWith(read)
    await replyWith(read)
    assert.equal(await work, "done")
    assert.deepEqual([text("a.py").toString(), files.get("a.py")], ["# mine\nnew = 1\n", "old = 1\n"])

    files.clear()
    const other = await open("d.py", "old\n")
    const alone = state(rename())
    await reply(editFor([[uriOf("d.py"), "old\n"]]))
    assert.deepEqual([await alone, text("d.py").toString(), other.isUnsaved()], ["done", "new\n", true])
})

test("a file that has changed since the server has read it is changed at the right places", async () => {
    const { read } = await begin()
    files.set("c.py", "# from sai\n# more\nx = old()\n")
    files.set("b.py", "nothing\n")
    const work = state(rename())
    await replyWith(read)
    await replyWith(read)
    assert.equal(await work, "done")
    assert.deepEqual([files.get("b.py"), files.get("c.py")], ["nothing\n", "# from sai\n# more\nx = new()\n"])
})

test("a mark at the start and the line ends of a file stay, whatever the server counts", async () => {
    const { read } = await begin()
    // Many servers count the mark in a file that they read themselves.
    files.set("b.py", "\ufeffold\r\nx = old\r\n").set("c.py", "old\r\nold\n")
    read.set("b.py", files.get("b.py") ?? "")
    const work = state(rename())
    await replyWith(read)
    await replyWith(read)
    assert.equal(await work, "done")
    assert.deepEqual([files.get("b.py"), files.get("c.py")], ["\ufeffnew\r\nx = new\r\n", "new\r\nnew\n"])
})

/** Nothing may have changed apart from what the test itself did. */
async function isRefused(reason: RegExp, meddle: (tools: Awaited<ReturnType<typeof begin>>) => unknown, late = async () => {}) {
    const tools = await begin()
    await open("open.py", "old\n")
    await meddle(tools)
    const work = state(rename())
    await replyWith(tools.read)
    await settle()
    const edit = editFor([...[...tools.read].map(([path, text]) => [uriOf(path), text] as [string, string]), ...texts()])
    await late()
    const before = [new Map(files), text("a.py"), text("open.py")]
    await reply(edit)
    assert.match(await work, reason)
    assert.deepEqual([files, text("a.py"), text("open.py")], before)
    assert.ok(![...texts().keys()].includes(uriOf("c.py")))
}

test("nothing changes when the text of a file is no longer the one that the server has", async () => {
    const type = async () => {
        const { documentAt } = await import("../src/editor/documents.ts")
        documentAt("a.py").edit(Text.of(["import os", "old = 1", ""]))
        // The server knows the new text by now, but the answer is about the old one.
        await pass(300)
    }
    await isRefused(/^a.py has changed in the meantime/, () => {}, type)
    await reset()
    const { documentAt } = await import("../src/editor/documents.ts")
    const change = async () => {
        files.set("open.py", "# from sai\nold\n")
        await documentAt("open.py").refresh()
        await pass(300)
    }
    await isRefused(/^open.py has changed in the meantime/, () => {}, change)
    await reset()
    await isRefused(
        /^c.py has changed on disk/,
        () => {},
        async () => void files.set("c.py", "# from sai\nold\n"),
    )
    await reset()
    // Its tab is opened while the answer is on its way.
    await isRefused(
        /^b.py has changed in the meantime/,
        () => {},
        async () => {
            openTab({ kind: "file", path: "b.py" })
            documentAt("b.py")
            await settle()
            server.open(documentAt("b.py"))
        },
    )
})

test("nothing changes when one of the files cannot be changed", async () => {
    await isRefused(/^Cannot write c.py/, () => locked.add("c.py"))
    await reset()
    await isRefused(/^\/usr\/lib\/a.py is outside/, ({ read }) => read.set("/usr/lib/a.py", "old\n"))
    await reset()
    // For the server, this is a file of three lines.
    await isRefused(/^c.py has a carriage return/, () => files.set("c.py", "one\rold\rthree\n"))
})

test("an answer with places for another version, or with the same change twice, is refused", async () => {
    await begin()
    const change = (version: number | null, edits: lsp.TextEdit[]) => {
        return reply({ documentChanges: [{ textDocument: { uri: uriOf("a.py"), version }, edits }] })
    }
    const outdated = state(rename())
    await change(7, [edit(0, 0, 3, "new")])
    assert.match(await outdated, /^a.py has changed in the meantime/)
    const twice = state(rename())
    await change(0, [edit(0, 0, 3, "new"), edit(0, 0, 3, "new")])
    assert.match(await twice, /the same place twice/)
    const nothing = state(rename())
    await reply(null)
    assert.equal(await nothing, "Not possible.")
    assert.equal(text("a.py").toString(), "old = 1\n")
    const right = state(rename())
    await change(0, [edit(0, 0, 3, "new")])
    assert.deepEqual([await right, text("a.py").toString()], ["done", "new = 1\n"])
})

test("an open file that cannot be saved has the new name as unsaved text, and the page says so", async () => {
    const { document, read } = await begin()
    locked.add("a.py")
    const work = state(rename())
    await replyWith(read)
    await replyWith(read)
    assert.match(await work, /^a.py was changed, but could not be saved/)
    assert.deepEqual([text("a.py").toString(), document.isUnsaved(), files.get("b.py")], ["new = 1\n", true, "from a import new\n"])
})
