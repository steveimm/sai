import assert from "node:assert/strict"
import { test } from "node:test"
import { createRoot, createSignal } from "solid-js"
import type { ToPage } from "../src/types/ToPage.ts"

const stored = new Map([["token", "right"]])
/** The user has gone on with the agent from another folder. */
const ofTab = new Map([["agent", '"7"']])
/** The server at the address: whether it answers, its token, the ID of each open folder, and those that were closed. */
const status = { now: 200, refusal: 0, token: "right", open: new Map([["/work", "1"]]), closed: new Set<string>() }
const asked: string[] = []
const sockets: Socket[] = []
let isReloaded = false
let lastToken: string | undefined
let hashchange = () => {}

class Socket {
    sent: unknown[] = []
    onopen = () => {}
    onclose = () => {}
    onmessage: ((_: { data: string }) => void) | null = null

    address: string

    constructor(address: string) {
        this.address = address
        sockets.push(this)
    }

    close() {}

    send(text: string) {
        this.sent.push(JSON.parse(text))
    }

    say(message: ToPage) {
        this.onmessage?.({ data: JSON.stringify(message) })
    }
}

Object.assign(globalThis, {
    WebSocket: Socket,
    addEventListener: (name: string, listener: () => void) => {
        if (name === "hashchange") hashchange = listener
    },
    document: { visibilityState: "visible", addEventListener: () => {} },
    history: { replaceState: (_: unknown, __: string, address: string) => Object.assign(location, { hash: "", search: address.slice(1) }) },
    localStorage: { getItem: (key: string) => stored.get(key), setItem: (key: string, value: string) => stored.set(key, value) },
    sessionStorage: { getItem: (key: string) => ofTab.get(key), setItem: (key: string, value: string) => ofTab.set(key, value) },
    location: {
        hash: "#token=wrong",
        pathname: "/",
        search: "?folder=/work",
        protocol: "https:",
        host: "a",
        reload: () => (isReloaded = true),
    },
    fetch: async (address: string, { headers, body }: RequestInit) => {
        if (status.now === 0) throw new TypeError()
        lastToken = (headers as Record<string, string>).authorization.replace("Bearer ", "")
        asked.push(address)
        const refuse = (status: number) => Response.json({ error: "Refused." }, { status })
        if (lastToken !== status.token) return refuse(401)
        const id = /^\/project\/(\w+)\//.exec(address)?.[1]
        if (id && status.closed.has(id)) return refuse(410)
        if (id && ![...status.open.values()].includes(id)) return refuse(421)
        const { folder = "/work", isWanted } = JSON.parse(String(body ?? "{}"))
        if (!id && !status.open.has(folder)) {
            if (status.refusal || !isWanted) return refuse(status.refusal || 428)
            status.open.set(folder, String(10 + status.closed.size))
        }
        return Response.json({ id: id ?? status.open.get(folder), folder, version: "1" })
    },
})

const { checkBeforeReload, connection, git, logIn, openAgain, reason, RequestError, request, latestOnly, requestLines, start, watch } =
    await import("../src/server.ts")
const settle = () => new Promise((done) => setImmediate(done))
const terminal: ToPage = { type: "terminal", size: { columns: 80, rows: 24 }, isDark: true, progress: "running", input: null }

test("the page connects again and says anew what it shows", async (context) => {
    context.mock.timers.enable({ apis: ["setTimeout"] })
    const changed: string[][] = []
    const [paths, setPaths] = createSignal(["a", "b"])
    const stop = createRoot((dispose) => {
        watch(paths, (paths) => changed.push(paths))
        watch(
            () => ["b", "src"],
            (paths) => changed.push(paths),
        )
        return dispose
    })

    start()
    // The address had a token that is wrong, so the stored one still counts. The folder stays in it.
    assert.deepEqual([location.hash, location.search], ["", "?folder=/work"])
    await settle()
    sockets[0].onopen()
    assert.deepEqual([connection(), sockets[0].sent], ["starting", [{ type: "login", token: "right" }]])
    sockets[0].say(terminal)
    assert.equal(connection(), "open")
    assert.deepEqual(sockets[0].sent[1], { type: "show", paths: ["a", "b", "src"], isVisible: true })
    assert.equal(sockets[0].address, "wss://a/project/1/socket?sai=7")
    sockets[0].say({ type: "sai", id: "7", folder: "/before" })
    setPaths(["c"])
    assert.deepEqual(sockets[0].sent[2], { type: "show", paths: ["c", "b", "src"], isVisible: true })

    sockets[0].say({ type: "changed", paths: ["b", "c"] })
    assert.deepEqual(changed, [["c"], ["b"]])
    sockets[0].say({
        type: "git",
        state: { files: 2, branch: "main", commit: "1234567", unfinished: null, ahead: 0, behind: 0, hasRemote: true, isHidden: false },
    })
    assert.equal(git()?.files, 2)

    // The server is gone for a while, and then another one with the same token has started.
    status.now = 0
    sockets[0].onclose()
    context.mock.timers.tick(2000)
    await settle()
    assert.deepEqual([connection(), sockets.length], ["lost", 1])
    status.now = 200
    context.mock.timers.tick(2000)
    await settle()
    sockets[1].say({ ...terminal, progress: "ended" })
    assert.equal(connection(), "open")
    // After a lost connection, the page asks for the same sai, and forgets it when the server does not have it any more.
    assert.equal(sockets[1].address, "wss://a/project/1/socket?sai=7")
    sockets[1].say({ type: "sai", id: "", folder: "" })
    assert.equal(ofTab.get("agent"), '""')
    assert.deepEqual(sockets[1].sent, [{ type: "show", paths: ["c", "b", "src"], isVisible: true }])
    stop()

    // The server says nothing any more, although the connection is not closed. After that, it has a new token.
    context.mock.timers.tick(15_000)
    sockets[1].say({ type: "alive" })
    context.mock.timers.tick(15_000)
    assert.equal(connection(), "open")
    context.mock.timers.tick(5000)
    assert.equal(connection(), "lost")
    const fresh = "0a".repeat(32)
    status.token = fresh
    context.mock.timers.tick(2000)
    await settle()
    assert.deepEqual([connection(), stored.get("token")], ["refused", "right"])

    // The user enters a wrong one, then opens the address of the new server, and also enters it, all before the first answer.
    assert.equal(await logIn("wrong"), false)
    const first = logIn("1".repeat(64))
    location.hash = `#token=${fresh}`
    hashchange()
    const second = logIn(`Token\nhttps://a/#token=${fresh.slice(0, 40)}\n  ${fresh.slice(40)}.\n`)
    assert.deepEqual([await first, await second, await logIn(fresh)], [true, true, true])
    assert.deepEqual([stored.get("token"), sockets.length, sockets[2].address], [fresh, 3, "wss://a/project/1/socket?sai="])

    // Another server gets the address, and another tab has stored its token already.
    Object.assign(status, { token: "other", open: new Map([["/other", "2"]]) })
    sockets[2].onclose()
    stored.set("token", "other")
    const save = async () => {
        await assert.rejects(request("PUT", "/api/file"), (error) => error instanceof RequestError && error.status === 0)
        assert.equal(asked.at(-1), "/project/1/api/file")
    }
    await save()
    assert.equal(lastToken, fresh)
    // The page opens its own folder there, and never acts on the other one.
    checkBeforeReload(() => false)
    context.mock.timers.tick(2000)
    await settle()
    assert.deepEqual([sockets.length, sockets[3].address, status.open.get("/work")], [4, "wss://a/project/10/socket?sai=", "10"])
    await request("PUT", "/api/file")
    assert.equal(asked.at(-1), "/project/10/api/file")

    // The user closes the folder in another tab, and opens it again only here.
    status.open.delete("/work")
    status.closed.add("10")
    sockets[3].say(terminal)
    sockets[3].say({ type: "closed" })
    assert.equal(connection(), "closed")
    context.mock.timers.tick(20_000)
    await settle()
    assert.deepEqual([connection(), sockets.length, isReloaded], ["closed", 4, false])
    await openAgain()
    sockets[4].say({ ...terminal, progress: "ended" })
    assert.deepEqual([connection(), sockets[4].address], ["open", "wss://a/project/11/socket?sai="])

    // A new agent starts only after the page has its ID, so a reload will find it again.
    const { attach, attached, project, sai } = await import("../src/server.ts")
    assert.ok(attach())
    const firstAgent = sockets[5]
    assert.equal(firstAgent.address, "wss://a/project/11/socket")
    firstAgent.say({ ...terminal, progress: "waiting" })
    assert.equal(firstAgent.sent.length, 1)
    firstAgent.say({ type: "sai", id: "8", folder: "/work" })
    assert.deepEqual(firstAgent.sent[1], { type: "start" })
    assert.equal(ofTab.get("agent"), '"8"')
    firstAgent.say(terminal)
    firstAgent.say({ type: "sai", id: "8", folder: "/other" })
    assert.equal(firstAgent.sent.length, 2)
    const agent = { id: "8", folder: "/other", name: "Changed" }
    firstAgent.say({ type: "agents", agents: [agent] })
    assert.deepEqual(attached(), agent)
    assert.equal(sai()?.folder, "/other")
    assert.equal(project()?.folder, "/work")
    assert.equal(attach("8"), false)

    // A late message cannot reset a new attachment. Both agents use the same project socket path.
    assert.ok(attach("9"))
    firstAgent.say({ ...terminal, progress: "ended" })
    assert.equal(ofTab.get("agent"), '"9"')
    const secondAgent = sockets[6]
    assert.equal(secondAgent.address, "wss://a/project/11/socket?sai=9")
    secondAgent.say(terminal)
    secondAgent.say({ type: "sai", id: "9", folder: "/work" })
    assert.equal(secondAgent.sent.length, 1)
    await request("POST", "/api/agents/close", { id: "8" })
    assert.equal(asked.at(-1), "/api/agents/close")
    secondAgent.say({ ...terminal, progress: "ended" })
    assert.equal(ofTab.get("agent"), '""')
    assert.equal(attached(), undefined)

    // A proxy that changes the address leads to an error, and only a folder that sai does not know to a question.
    secondAgent.say({ type: "closed" })
    status.open.delete("/work")
    for (const [refusal, state] of [
        [403, "missing"],
        [428, "asking"],
    ] as const) {
        status.refusal = refusal
        await openAgain()
        assert.deepEqual([connection(), reason()], [state, "Refused."])
    }
})

test("values that arrive in parts are read as a whole", async (context) => {
    const bytes = new TextEncoder().encode('{"a":"é"}\n{"a":2}\n{"a":3}\n')
    const body = new ReadableStream({
        start(controller) {
            for (const part of [bytes.slice(0, 7), bytes.slice(7, 16), bytes.slice(16)]) controller.enqueue(part)
            controller.close()
        },
    })
    context.mock.method(globalThis, "fetch", async () => new Response(body))
    const found: unknown[] = []
    for await (const values of requestLines("/api/search", {}, new AbortController().signal)) found.push(values)
    assert.deepEqual(found, [[{ a: "é" }], [{ a: 2 }, { a: 3 }]])
})

test("a drive that hangs keeps no connection of the browser", async (context) => {
    context.mock.timers.enable({ apis: ["setTimeout"] })
    /** What the browser still waits for. */
    const waiting = new Set<string>()
    context.mock.method(globalThis, "fetch", (address: string, { signal }: RequestInit) => {
        waiting.add(address)
        return new Promise((_, fail) => {
            signal?.addEventListener("abort", () => {
                waiting.delete(address)
                fail(new TypeError())
            })
        })
    })
    const result = (asked: Promise<unknown>) => asked.catch((error) => error.status)

    // Each key and each row below the pointer asks again.
    const ask = latestOnly("POST", "/api/links")
    const asked = [1, 2, 3].map(() => result(ask({}, true)))
    await Promise.resolve()
    assert.equal(waiting.size, 1)
    assert.deepEqual(await Promise.all(asked.slice(0, 2)), [0, 0])

    const folder = result(request("GET", "/api/files", { path: "/mnt/a" }, { isAnywhere: true }))
    // Reading a file can take longer on a slow drive.
    result(request("GET", "/api/file", { path: "/mnt/a/b" }))
    context.mock.timers.tick(5000)
    assert.deepEqual(await Promise.all([asked[2], folder]), [504, 504])
    assert.deepEqual(
        [...waiting].map((address) => address.split("?")[1]),
        ["path=%2Fmnt%2Fa%2Fb"],
    )
})
