import assert from "node:assert/strict"
import { beforeEach, mock, test } from "node:test"
import "./browser.ts"
import { Chunk } from "@codemirror/merge"
import { ChangeSet, Text } from "@codemirror/state"
import { compare, takeBack } from "../src/editor/compare.ts"
import type { ToPage } from "../src/types/ToPage.ts"

/** The disk of the server. */
const files = new Map<string, string>()
/** What the server gets, in order. A request waits for `gate`. */
const requests: string[] = []
let gate = Promise.resolve()
let isConnected = true
let version = "1"
let isReloaded = false
const listeners = new Map<string, (event: { preventDefault: () => void }) => void>()
let socket!: Socket

class Socket {
    onopen = () => {}
    onclose = () => {}
    onmessage: ((_: { data: string }) => void) | null = null

    constructor() {
        socket = this
    }

    close() {}
    send() {}
    say(message: ToPage) {
        this.onmessage?.({ data: JSON.stringify(message) })
    }
}

/** As in a browser, its keys are those that were stored. */
const storage = Object.create({
    getItem(this: Record<string, string>, key: string) {
        return this[key] ?? null
    },
    setItem(this: Record<string, string>, key: string, value: string) {
        if (value.length > 5000) throw new Error("There is no room.")
        this[key] = value
    },
    removeItem(this: Record<string, string>, key: string) {
        delete this[key]
    },
})

const hashOf = (text: string) => `hash of ${text}`

/** What the server says to a move, which changes the files as `rename` does. */
let asks: string[] = []

/** Gives all files in `from` another path, as on disk. */
function rename(from: string, to: string) {
    for (const [path, text] of [...files]) {
        if (path !== from && !path.startsWith(`${from}/`)) continue
        files.delete(path)
        files.set(to + path.slice(from.length), text)
    }
}

async function answer(address: string, { method, body, signal }: RequestInit) {
    const { pathname, searchParams } = new URL(address, "http://a")
    if (/rename|move/.test(pathname)) {
        const input = JSON.parse(String(body))
        requests.push(pathname.replace(/.*\//, ""))
        if (pathname.endsWith("rename")) {
            rename(input.from, input.to)
            return Response.json(null)
        }
        if (asks.some((path) => !input.replaced.includes(path))) return Response.json({ asks, moved: [], problem: null })
        const moved = input.from.map((from: string) => ({ from, to: `${input.to}/${from.split("/").at(-1)}` }))
        for (const { from, to } of moved) rename(from, to)
        return Response.json({ asks: [], moved, problem: null })
    }
    if (!pathname.endsWith("/api/file")) return Response.json({ id: "1", folder: "/work", version })
    const input = method === "PUT" ? JSON.parse(String(body)) : { path: searchParams.get("path") }
    requests.push(`${method} ${input.path}`)
    const before = files.get(input.path)
    await Promise.race([gate, new Promise((_, fail) => signal?.addEventListener("abort", fail))])
    if (!isConnected) throw new TypeError()
    if (method === "GET") {
        if (before === undefined) return Response.json({ error: `${input.path} does not exist.` }, { status: 404 })
        const hash = hashOf(before)
        if (searchParams.get("known") === hash) return Response.json({ text: null, hash })
        const isLarge = before.startsWith("large") && searchParams.get("isWanted") !== "true"
        if (isLarge) return Response.json({ error: `${input.path} has 38 MB.` }, { status: 428 })
        return Response.json({ text: before, hash })
    }
    const now = files.get(input.path)
    if (now === "read-only") return Response.json({ error: "Permission denied" }, { status: 500 })
    if (now !== undefined && hashOf(now) !== input.hash) return Response.json({ error: "It has changed." }, { status: 409 })
    files.set(input.path, input.text)
    return Response.json({ hash: hashOf(input.text) })
}

Object.assign(globalThis, {
    WebSocket: Socket,
    addEventListener: (name: string, listener: () => void) => listeners.set(name, listener),
    document: { visibilityState: "visible", addEventListener: () => {} },
    sessionStorage: storage,
    // It is that of all tabs of the browser, so no text may be in it.
    localStorage: {
        getItem: () => null,
        setItem: (key: string) => assert(!key.startsWith("unsaved"), key),
    },
    history: { replaceState: () => {} },
    location: { hash: "", search: "", protocol: "http:", host: "a", reload: () => (isReloaded = true) },
    fetch: answer,
})

const { closeTab, closeTabs, focusedGroup, groups, isPreview, openTab, previewTab, restoreTabs, selectedTab, tabs } = await import(
    "../src/page/tabs.ts"
)
const { dropTab } = await import("../src/page/drop.ts")
const { keepPlace, placeOf } = await import("../src/editor/places.ts")
const { close, closing, restoreUnsaved, setClosing, unsaved } = await import("../src/editor/unsaved.ts")
const { connection, start } = await import("../src/server.ts")
restoreTabs("/work")
const { documentAt, saveSelected } = await import("../src/editor/documents.ts")
const { moveDocuments, moveFiles, renameFile } = await import("../src/editor/moves.ts")
const { allow, isAllowed } = await import("../src/editor/large.ts")
const { setText, showsMedia } = await import("../src/media/media.ts")

const settle = () => new Promise((done) => setImmediate(done))
const file = (path: string) => ({ kind: "file", path }) as const

/** Another program has written the file, and the server says so. */
async function change(path: string, text: string | undefined) {
    if (text === undefined) files.delete(path)
    else files.set(path, text)
    socket.say({ type: "changed", paths: [path] })
    await settle()
}

async function open(path: string, text: string) {
    files.set(path, text)
    openTab(file(path))
    const document = documentAt(path)
    await settle()
    return document
}

/** The document after a reload of the page. */
async function reload(path: string) {
    listeners.get("pagehide")?.({ preventDefault: () => {} })
    const stored = { ...storage }
    closeTab(file(path))
    Object.assign(storage, stored)
    restoreUnsaved("/work")
    openTab(file(path))
    const document = documentAt(path)
    await settle()
    return document
}

// The page connects again for as long as it is open, so with real timers this file would never end.
mock.timers.enable({ apis: ["setTimeout"] })
start()
await settle()
socket.say({ type: "terminal", size: { columns: 80, rows: 24 }, isDark: true, progress: "running", input: [] })

beforeEach(() => {
    closeTabs(() => true)
    for (const key of Object.keys(storage)) delete storage[key]
    restoreUnsaved("/work")
    files.clear()
    requests.length = 0
    gate = Promise.resolve()
    isConnected = true
})

test("a saved file keeps its line ends and all other characters", async () => {
    const texts = ["", "a", "a\n", "a\r\nb\r\n", "a\r\nb\nc\r\n", "a\rb\n", "a\r\n\r", "\r\n", "\u2028\n\u0085"]
    for (const [number, text] of texts.entries()) {
        const document = await open(`file ${number}`, text)
        const lines = document.text()
        assert(lines)
        assert.equal(document.isUnsaved(), false)
        document.edit(Text.of(["new", ...lines.toJSON()]))
        assert.equal(await document.save(), true)
        const end = number === 3 || number === 7 ? "\r\n" : "\n"
        assert.equal(files.get(document.path()), `new${end}${text}`)
        document.edit(lines)
        await document.save()
        assert.equal(files.get(document.path()), text)
    }
})

test("a text is unsaved until it is that of the file again", async () => {
    const document = await open("a", "one")
    document.edit(Text.of(["two"]))
    assert.deepEqual([document.isUnsaved(), [...unsaved()]], [true, ["a"]])
    document.edit(Text.of(["one"]))
    assert.deepEqual([document.isUnsaved(), [...unsaved()], Object.keys(storage).filter((key) => key !== "tabs /work")], [false, [], []])

    requests.length = 0
    assert.equal(await document.save(), true)
    assert.deepEqual(requests, [])
})

test("a file without unsaved text follows the disk", async () => {
    const document = await open("a", "one")
    await change("a", "of sai")
    assert.deepEqual([document.text()?.toString(), document.isUnsaved(), document.hasChanged()], ["of sai", false, false])
})

test("unsaved text is neither replaced nor does it replace what is new on disk", async () => {
    const document = await open("a", "one")
    document.edit(Text.of(["mine"]))
    // The page has not heard of the change yet.
    files.set("a", "of sai")
    assert.equal(await document.save(), false)
    assert.deepEqual([document.text()?.toString(), document.hasChanged(), files.get("a")], ["mine", true, "of sai"])
    assert.equal(await document.save(), false)
    assert.equal(files.get("a"), "of sai")

    // The user has compared one version, and then there is another one.
    document.compare()
    assert.deepEqual([document.hasChanged(), document.compared()?.toString()], [false, "of sai"])
    await change("a", "of sai again")
    assert.deepEqual([document.hasChanged(), document.compared()], [true, undefined])
    document.compare()
    assert.equal(await document.save(), true)
    assert.deepEqual([files.get("a"), document.compared(), document.isUnsaved()], ["mine", undefined, false])
})

test("the version on disk can be loaded, before and after the user has compared it", async () => {
    const document = await open("a", "one")
    for (const isCompared of [false, true]) {
        document.edit(Text.of(["mine"]))
        await change("a", `of sai, ${isCompared}`)
        if (isCompared) document.compare()
        document.load()
        const state = [document.text()?.toString(), document.isUnsaved(), document.hasChanged(), document.compared()]
        assert.deepEqual(state, [`of sai, ${isCompared}`, false, false, undefined])
    }
})

test("a change on disk that is taken back or has the same text is no conflict", async () => {
    const document = await open("a", "one")
    document.edit(Text.of(["mine"]))
    await change("a", "of sai")
    await change("a", "one")
    assert.deepEqual([document.hasChanged(), document.isUnsaved()], [false, true])
    await change("a", "mine")
    assert.deepEqual([document.hasChanged(), document.isUnsaved()], [false, false])
})

test("a deleted file keeps its text, and saving creates it again", async () => {
    const document = await open("a", "one")
    await change("a", undefined)
    assert.deepEqual([document.isGone(), document.isUnsaved(), document.text()?.toString()], [true, false, "one"])
    assert.equal(await document.save(), true)
    assert.deepEqual([document.isGone(), files.get("a")], [false, "one"])

    await change("a", undefined)
    await change("a", "back")
    assert.deepEqual([document.isGone(), document.text()?.toString()], [false, "back"])
})

test("what was read before a save does not count after it", async () => {
    const document = await open("a", "one")
    document.edit(Text.of(["two"]))
    let go = () => {}
    gate = new Promise((done) => {
        go = done
    })
    socket.say({ type: "changed", paths: ["a"] })
    const saved = document.save()
    // The user goes on while the text is saved.
    await settle()
    document.edit(Text.of(["three"]))
    go()
    assert.equal(await saved, true)
    assert.deepEqual([files.get("a"), document.isUnsaved(), document.hasChanged()], ["three", false, false])
    assert.equal(document.text()?.toString(), "three")
})

test("an edit during a save stays unsaved", async () => {
    const document = await open("a", "one")
    document.edit(Text.of(["two"]))
    let go = () => {}
    gate = new Promise((done) => {
        go = done
    })
    const saved = document.save()
    await settle()
    document.edit(Text.of(["three"]))
    go()
    // Whoever waits for the save would close the tab.
    assert.equal(await saved, false)
    assert.deepEqual([files.get("a"), document.isUnsaved(), document.text()?.toString()], ["two", true, "three"])
})

test("a save that fails keeps the text and says why", async () => {
    const document = await open("a", "read-only")
    document.edit(Text.of(["two"]))
    assert.equal(await document.save(), false)
    assert.deepEqual([document.error(), document.isUnsaved()], ["Permission denied", true])
    await document.refresh()
    assert.equal(document.error(), undefined)

    isConnected = false
    assert.equal(await document.save(), false)
    const error = "The file was not saved, because there was no connection."
    assert.deepEqual([document.error(), document.isUnsaved()], [error, true])

    // It stays when the file can be read again, because the text is still not saved.
    isConnected = true
    await document.refresh()
    assert.equal(document.error(), error)
    files.set("a", "read-only again")
    await document.refresh()
    document.load()
    assert.equal(document.error(), undefined)
})

test("a save over a dead connection fails, and the next one works", async () => {
    const document = await open("a", "one")
    document.edit(Text.of(["two"]))
    gate = new Promise(() => {})
    const saved = document.save()
    await settle()
    // The one that waits stands for all that follow.
    assert.equal(document.save(), document.save())
    gate = Promise.resolve()
    isConnected = false
    // The server has said nothing for this time.
    mock.timers.tick(20_000)
    assert.equal(await saved, false)
    await settle()
    assert.deepEqual([document.isUnsaved(), typeof document.error()], [true, "string"])

    isConnected = true
    mock.timers.tick(2000)
    await settle()
    socket.say({ type: "terminal", size: { columns: 80, rows: 24 }, isDark: true, progress: "running", input: [] })
    assert.equal(await document.save(), true)
    assert.deepEqual([files.get("a"), document.error()], ["two", undefined])
})

test("a byte order mark stays at the start of the file", async () => {
    const before = await open("a", "\ufeffone\r\ntwo")
    assert.deepEqual(before.text()?.toJSON(), ["one", "two"])
    before.edit(Text.of(["new", "one", "two"]))
    const document = await reload("a")
    assert.deepEqual([document.text()?.toJSON(), document.isUnsaved()], [["new", "one", "two"], true])
    assert.equal(await document.save(), true)
    assert.equal(files.get("a"), "\ufeffnew\r\none\r\ntwo")
})

test("unsaved text survives a reload, also when the file has changed or is gone", async () => {
    // Its line ends are all those of Windows only after the change.
    const text = "a\r\nb\nc"
    for (const [now, state] of [
        [text, [false, false]],
        ["of sai", [true, false]],
        [undefined, [false, true]],
    ] as const) {
        const before = await open("a", text)
        before.edit(Text.of(["a\r", "bc"]))
        if (now === undefined) files.delete("a")
        else files.set("a", now)

        const document = await reload("a")
        assert.deepEqual([document.isUnsaved(), document.text()?.toJSON()], [true, ["a\r", "bc"]])
        assert.deepEqual([document.hasChanged(), document.isGone()], state)
        document.compare()
        assert.equal(await document.save(), true)
        assert.equal(files.get("a"), "a\r\nbc")
        closeTab(file("a"))
    }
})

test("the browser says when it has no room for the unsaved text", async () => {
    const document = await open("a", "one")
    document.edit(Text.of(["a".repeat(6000)]))
    mock.timers.tick(500)
    assert.equal(document.isKept(), false)
    document.edit(Text.of(["short"]))
    mock.timers.tick(500)
    assert.equal(document.isKept(), true)
})

test("a text that is too long for the browser says so, and is stored again when it is short", async () => {
    const document = await open("a", "one")
    document.edit(Text.of(["a".repeat(5_000_001)]))
    mock.timers.tick(500)
    assert.deepEqual([document.isKept(), document.isUnsaved()], [false, true])
    assert.equal(await document.save(), true)
    assert.deepEqual([document.isKept(), files.get("a")?.length], [true, 5_000_001])
})

test("an older draft is gone when the text becomes too long for the browser", async () => {
    const document = await open("a", "one")
    document.edit(Text.of(["mine"]))
    mock.timers.tick(500)
    assert.equal(JSON.parse(storage["unsaved /work\na"]).text, "mine")

    document.edit(Text.of(["a".repeat(5_000_001)]))
    mock.timers.tick(500)
    assert.deepEqual([document.isKept(), document.isUnsaved(), storage["unsaved /work\na"]], [false, true, undefined])

    // The older draft must not come back as the current text.
    const after = await reload("a")
    assert.deepEqual([after.text()?.toString(), after.isUnsaved()], ["one", false])
})

test("a large file is read only after the user has asked for it", async () => {
    const document = await open("a", "large one")
    assert.deepEqual([document.text(), document.question(), document.error()], [undefined, "a has 38 MB.", undefined])
    allow("a")
    await settle()
    assert.deepEqual([document.text()?.toString(), document.question()], ["large one", undefined])

    // The answer counts until the tab is closed.
    closeTab(file("a"))
    assert.equal(isAllowed("a"), false)
    assert.equal((await open("a", "large one")).question(), "a has 38 MB.")
})

test("a large file that changes on disk is read when the user wants its new version", async () => {
    const document = await open("a", "large one")
    allow("a")
    await settle()
    await change("a", "large one")
    assert.equal(document.hasChanged(), false)
    await change("a", "large two")
    assert.deepEqual([document.text()?.toString(), document.hasChanged()], ["large one", true])
    await document.load()
    assert.deepEqual([document.text()?.toString(), document.hasChanged()], ["large two", false])

    // Without the version on disk, the text stays.
    document.edit(Text.of(["large mine"]))
    await change("a", "large three")
    isConnected = false
    await document.load()
    isConnected = true
    assert.deepEqual([document.text()?.toString(), document.isUnsaved(), document.hasChanged()], ["large mine", true, true])

    // Unsaved text does not replace what nobody has seen.
    assert.deepEqual([await document.save(), files.get("a")], [false, "large three"])
    await document.compare()
    assert.equal(document.compared()?.toString(), "large three")
    assert.deepEqual([await document.save(), files.get("a")], [true, "large mine"])
})

test("a text that is too long to be compared can still be kept", async () => {
    const document = await open("a", "one")
    document.edit(Text.of(["mine"]))
    const large = "two\n".repeat(1_250_001)
    await change("a", large)
    assert.equal(document.canCompare(), false)
    await document.compare()
    assert.deepEqual([document.hasChanged(), document.compared(), files.get("a") === large], [false, undefined, true])
    assert.deepEqual([await document.save(), files.get("a")], [true, "mine"])
})

test("a drawing that is shown as a picture is saved, and its text is shown when that has failed", async () => {
    const tab = file("a.svg")
    const document = await open(tab.path, "<svg/>")
    document.edit(Text.of(["<svg></svg>"]))
    setText(tab, false)
    await saveSelected()
    assert.deepEqual([files.get(tab.path), showsMedia(tab)], ["<svg></svg>", true])

    document.edit(Text.of(["mine"]))
    await change(tab.path, "other")
    await saveSelected()
    assert.deepEqual([files.get(tab.path), showsMedia(tab)], ["other", false])
})

test("a tab with unsaved text asks before it is closed, also next to its staged version", async () => {
    const document = await open("a", "one")
    const diff = { kind: "diff", path: "a", staged: true } as const
    openTab(diff)
    document.edit(Text.of(["mine"]))
    // It does not show the unsaved text, so it cannot save it either.
    saveSelected()
    await settle()
    assert.equal(files.get("a"), "one")
    close(diff)
    assert.deepEqual([closing(), tabs()], [undefined, [file("a")]])
    openTab(diff)
    close(file("a"))
    assert.deepEqual(closing()?.tab, file("a"))

    const isAsked = () => {
        let isAsked = false
        listeners.get("beforeunload")?.({ preventDefault: () => (isAsked = true) })
        return isAsked
    }
    assert.equal(isAsked(), true)
    setClosing(undefined)
    closeTab(file("a"))
    assert.deepEqual([unsaved().size, isAsked(), storage["unsaved /work\na"]], [0, false, undefined])
})

test("unsaved text has one document in the file and in its diff, and can be saved in both", async () => {
    const changed = { kind: "diff", path: "a", staged: false } as const
    files.set("a", "one")
    openTab(changed)
    const document = documentAt("a")
    await settle()
    document.edit(Text.of(["mine"]))
    saveSelected()
    await settle()
    assert.deepEqual([files.get("a"), document.isUnsaved()], ["mine", false])

    openTab(file("a"))
    assert.equal(documentAt("a"), document)
    document.edit(Text.of(["more"]))
    close(changed)
    assert.deepEqual([tabs(), closing(), document.isUnsaved()], [[file("a")], undefined, true])
    openTab(changed)
    close(file("a"))
    assert.deepEqual([tabs(), closing(), documentAt("a").text()?.toString()], [[changed], undefined, "more"])
    close(changed)
    assert.deepEqual(closing()?.tab, changed)
    setClosing(undefined)
})

test("a file in two groups has one text, and only its last tab asks", async () => {
    const document = await open("a", "one")
    const first = focusedGroup()
    dropTab({ tab: file("a") }, { group: first, side: "right" })
    const second = focusedGroup()
    assert.equal(documentAt("a"), document)
    document.edit(Text.of(["two"]))
    close(file("a"), first)
    assert.deepEqual([closing(), groups().map(({ id }) => id), documentAt("a").text()?.toString()], [undefined, [second], "two"])
    close(file("a"), second)
    assert.deepEqual(closing(), { tab: file("a"), group: second })
    setClosing(undefined)

    // To another group and back, it is the same document with the same text.
    await open("b", "other")
    dropTab({ tab: tabs()[0], from: second }, { group: second, side: "top" })
    assert.deepEqual([groups().length, documentAt("a") === document, document.text()?.toString(), files.get("a")], [2, true, "two", "one"])
})

test("a view that follows hears how undo takes a change back", async () => {
    const document = await open("a", "one")
    assert.equal(document.step(), "full")
    document.edit(Text.of(["one two"]), "joined")
    // The view that follows gives the same text back, which is no change of its own.
    document.edit(Text.of(["one two"]), "before")
    assert.equal(document.step(), "joined")
    document.edit(Text.of(["one"]), "before")
    assert.equal(document.step(), "before")
    await change("a", "of sai")
    assert.deepEqual([document.step(), document.text()?.toString()], ["full", "of sai"])
})

test("a preview with unsaved text stays, also in a group without the focus", async () => {
    files.set("a", "one")
    previewTab(file("a"))
    const document = documentAt("a")
    await settle()
    const first = focusedGroup()
    dropTab({ tab: file("a") }, { group: first, side: "bottom" })
    assert.deepEqual([focusedGroup() === first, isPreview(file("a"), first)], [false, true])
    document.edit(Text.of(["two"]))
    assert(!isPreview(file("a"), first))
})

test("a rename reaches the tabs of all groups and keeps the place in each", async () => {
    const document = await open("src/a", "one")
    const first = focusedGroup()
    dropTab({ tab: file("src/a") }, { group: first, side: "right" })
    const places = tabs().map((tab) => {
        const place = {} as NonNullable<ReturnType<typeof placeOf>>
        keepPlace(tab, place)
        return place
    })
    moveDocuments("src", "lib")
    assert.deepEqual([groups().map(({ tabs }) => tabs), document.path()], [[[file("lib/a")], [file("lib/a")]], "lib/a"])
    assert(tabs().every((tab, index) => placeOf(tab) === places[index]))
})

test("saving in a diff does not bring a deleted file back", async () => {
    files.set("a", "one")
    openTab({ kind: "diff", path: "a", staged: false })
    const document = documentAt("a")
    await settle()
    await change("a", undefined)
    saveSelected()
    await settle()
    assert.equal(files.has("a"), false)
    document.edit(Text.of(["mine"]))
    saveSelected()
    await settle()
    assert.equal(files.get("a"), "mine")
})

/** Takes back these changes of a document, as the buttons do. */
function revert(document: ReturnType<typeof documentAt>, original: Text, choose = (_: number) => true): number {
    const now = document.text()
    assert(now)
    const chunks = Chunk.build(original, now, { override: compare })
    const changes = chunks.filter((_, index) => choose(index)).map((chunk) => takeBack(chunk, original, now))
    document.edit(ChangeSet.of(changes, now.length).apply(now))
    return chunks.length
}

test("only what has changed differs from an older version, whatever the line ends are", async () => {
    const lines = async (before: string, now: string) => {
        const document = await open(`${before} to ${now}`, now)
        return [document.linesOf(before).toJSON(), document.text()?.toJSON()]
    }
    assert.deepEqual((await lines("a\r\nb\r\n", "a\r\nc\r\n"))[0], ["a", "b", ""])
    assert.deepEqual((await lines("a\r\nb\r\n", "a\nb\n"))[0], ["a", "b", ""])
    // The document has the carriage returns in its lines, because this file has both kinds.
    assert.deepEqual(await lines("a\r\nb\r\n", "a\r\nb\n"), [
        ["a\r", "b\r", ""],
        ["a\r", "b", ""],
    ])
    assert.deepEqual((await lines("\ufeffa\n", "\ufeffb\n"))[0], ["a", ""])
})

test("a change that is taken back has the bytes of the older version", async () => {
    const pairs = [
        ["one\r\ntwo\r\nthree\r\n", "one\r\nTWO\nthree\r\n"],
        ["one\r\ntwo\nthree\r\n", "ONE\r\ntwo\nTHREE\r\n"],
        ["a\rb\nc\n", "a\rX\nc\n"],
        ["one\r\ntwo\r\n", "one\r\n"],
        ["one\r\ntwo\r\n", ""],
        ["one\r\ntwo", "one\r\ntwo\r\n\r\n"],
        ["\ufeffone\r\n\r\ntwo\r\n", "\ufeffone\r\n\r\nnew\r\n\r\ntwo\r\n"],
    ]
    for (const [number, [before, after]] of pairs.entries()) {
        const document = await open(`file ${number}`, after)
        revert(document, document.linesOf(before))
        await document.save()
        assert.equal(files.get(document.path()), before)
    }
})

test("taking back changes writes no line end that neither version had", async () => {
    const kinds = { CRLF: ["\r\n"], LF: ["\n"], both: ["\r\n", "\n"] }
    type Kind = keyof typeof kinds
    const write = (lines: string[], kind: Kind) => lines.map((line, index) => line + kinds[kind][index % kinds[kind].length]).join("")
    const endsIn = (text: string) => new Set(text.match(/\r*\n/g))
    const names = Object.keys(kinds) as Kind[]
    const [old, now] = [
        ["one", "", "two", "three", "", "four"],
        ["ONE", "", "two", "new", "", "three", "FOUR"],
    ]

    for (const [oldKind, nowKind] of names.flatMap((one) => names.map((other) => [one, other] as const))) {
        const [before, after] = [write(old, oldKind), write(now, nowKind)]
        // The older version is that of git, or the one on disk after "Compare".
        for (const isCompared of [false, true]) {
            const start = async (name: string) => {
                const document = await open(`${oldKind} ${nowKind} ${isCompared} ${name}`, after)
                if (!isCompared) return { document, original: document.linesOf(before) }
                const text = document.text()
                document.edit(Text.of(["mine", ...(text?.toJSON() ?? [])]))
                await change(document.path(), before)
                document.compare()
                const original = document.compared()
                assert(original)
                return { document, original }
            }
            const saved = async ({ document }: Awaited<ReturnType<typeof start>>) => {
                assert.equal(await document.save(), true)
                const text = files.get(document.path()) ?? ""
                assert(endsIn(text).isSubsetOf(endsIn(before + after)), JSON.stringify([before, after, text]))
                return text
            }

            const all = await start("all")
            const count = revert(all.document, all.original)
            const text = await saved(all)
            // A document has all lines with the same end, unless its file had both kinds when it was read.
            const fits = nowKind === "both" || nowKind === oldKind || (nowKind === "LF" && oldKind === "both")
            const wanted = fits ? before : write(old, nowKind)
            assert.equal(text, wanted, JSON.stringify([before, after, isCompared]))
            for (let index = 0; index < count; index++) {
                const one = await start(`${index}`)
                revert(one.document, one.original, (other) => other === index)
                await saved(one)
            }
        }
    }
})

test("a rename takes the diff along, with its unsaved text", async () => {
    const changed = { kind: "diff", path: "src/a", staged: false } as const
    const staged = { ...changed, staged: true }
    files.set("src/a", "one")
    openTab(changed)
    openTab(staged)
    const document = documentAt("src/a")
    await settle()
    document.edit(Text.of(["mine"]))
    openTab(file("src/b"))
    openTab({ ...changed, path: "src/b" })

    moveDocuments("src", "lib")
    const paths = tabs().map((tab) => `${tab.kind} ${tab.path}`)
    assert.deepEqual(paths.toSorted(), ["diff lib/a", "diff lib/b", "diff src/a", "file lib/b"])
    assert.deepEqual([documentAt("lib/a"), [...unsaved()]], [document, ["lib/a"]])
})

test("the tabs follow a renamed folder with their unsaved text", async () => {
    const document = await open("src/a", "one")
    await open("src/b", "two")
    await open("lib/b", "three")
    await open("src-old", "four")
    openTab(file("src/a"))
    document.edit(Text.of(["mine"]))
    for (const name of ["a", "b"]) {
        const text = files.get(`src/${name}`)
        files.delete(`src/${name}`)
        if (text !== undefined) files.set(`lib/${name}`, text)
    }
    moveDocuments("src", "lib")
    assert.deepEqual(new Set(tabs().map((tab) => tab.path)), new Set(["lib/a", "src/b", "lib/b", "src-old"]))
    assert.deepEqual([selectedTab()?.path, [...unsaved()], document.path()], ["lib/a", ["lib/a"], "lib/a"])
    assert.equal(documentAt("lib/a"), document)
    saveSelected()
    await settle()
    assert.equal(files.get("lib/a"), "mine")
})

test("a save that is under way while its file gets another name does not bring the old path back", async () => {
    for (const isMoved of [false, true]) {
        const document = await open("src/a", "one")
        document.edit(Text.of(["two"]))
        let go = () => {}
        gate = new Promise((done) => {
            go = done
        })
        requests.length = 0
        const saved = document.save()
        await settle()
        const renamed = isMoved ? moveFiles({ from: ["src/a"], to: "lib", replaced: [] }) : renameFile("src/a", "lib/a")
        await settle()
        // What the user types meanwhile is saved under the new path.
        document.edit(Text.of(["three"]))
        const savedAgain = document.save()
        await settle()
        assert.deepEqual(requests, ["PUT src/a"])
        gate = Promise.resolve()
        go()
        await Promise.all([saved, renamed, savedAgain])
        await settle()
        assert.deepEqual(requests.slice(0, 3), ["PUT src/a", isMoved ? "move" : "rename", "PUT lib/a"])
        assert.deepEqual(
            [files.has("src/a"), files.get("lib/a"), document.text()?.toString(), document.isUnsaved()],
            [false, "three", "three", false],
        )
        closeTabs(() => true)
        files.clear()
    }
})

test("a moved file takes the tab of the one that it replaces, and its unsaved text along", async () => {
    await open("lib/a", "old")
    const document = await open("src/a", "one")
    document.edit(Text.of(["mine"]))
    asks = ["lib/a"]
    const move = { from: ["src/a"], to: "lib" }
    assert.deepEqual((await moveFiles({ ...move, replaced: [] })).asks, ["lib/a"])
    assert.deepEqual([tabs().map((tab) => tab.path), files.get("lib/a")], [["lib/a", "src/a"], "old"])

    await moveFiles({ ...move, replaced: asks })
    asks = []
    await settle()
    assert.deepEqual([tabs(), documentAt("lib/a"), [...unsaved()]], [[file("lib/a")], document, ["lib/a"]])
    assert.deepEqual([files.get("lib/a"), document.text()?.toString(), document.hasChanged()], ["one", "mine", false])
})

test("a draft follows its file to another name before anybody has looked at it", async () => {
    const before = await open("src/a", "one")
    before.edit(Text.of(["mine"]))
    listeners.get("pagehide")?.({ preventDefault: () => {} })
    const stored = { ...storage }
    closeTab(file("src/a"))
    Object.assign(storage, stored)
    // The browser had no room for the list of tabs, so the draft brings its own.
    restoreUnsaved("/work")
    assert.deepEqual(tabs(), [file("src/a")])

    files.delete("src/a")
    files.set("lib/a", "one")
    moveDocuments("src", "lib")
    await settle()
    const document = documentAt("lib/a")
    assert.deepEqual([document.text()?.toString(), document.isUnsaved(), document.isGone()], ["mine", true, false])
    assert.deepEqual([tabs(), [...unsaved()]], [[file("lib/a")], ["lib/a"]])
    assert.deepEqual(
        Object.keys(storage).filter((key) => key.startsWith("unsaved")),
        ["unsaved /work\nlib/a"],
    )
})

test("a file that is opened again keeps its unsaved text when the last read of the closed one arrives", async () => {
    await open("a", "one")
    let go = () => {}
    gate = new Promise((done) => {
        go = done
    })
    socket.say({ type: "changed", paths: ["a"] })
    await settle()
    closeTab(file("a"))
    gate = Promise.resolve()
    const document = await open("a", "one")
    document.edit(Text.of(["mine"]))
    go()
    await settle()
    assert.deepEqual([...unsaved()], ["a"])
})

test("a file that cannot be shown says why", async () => {
    openTab(file("gone"))
    const document = documentAt("gone")
    await settle()
    assert.deepEqual([document.text(), document.error()], [undefined, "gone does not exist."])
    await change("gone", "here")
    assert.deepEqual([document.text()?.toString(), document.error()], ["here", undefined])
})

test("the page does not load a new version of itself while it has unsaved text", async () => {
    const document = await open("a", "one")
    document.edit(Text.of(["mine"]))
    listeners.get("pagehide")?.({ preventDefault: () => {} })
    version = "2"
    socket.onclose()
    mock.timers.tick(2000)
    await settle()
    assert.deepEqual([connection(), isReloaded, document.text()?.toString()], ["outdated", false, "mine"])

    document.edit(Text.of(["one"]))
    mock.timers.tick(2000)
    await settle()
    assert.equal(isReloaded, true)
})
