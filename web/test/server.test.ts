import assert from "node:assert/strict"
import { test } from "node:test"
import { createRoot, createSignal } from "solid-js"
import type { ToPage } from "../src/types/ToPage.ts"

const stored = new Map([["token", "old"]])
const status = { now: 200, folder: "/work" }
const sockets: Socket[] = []
let isReloaded = false

class Socket {
    sent: unknown[] = []
    onopen = () => {}
    onclose = () => {}
    onmessage = (_: { data: string }) => {}

    constructor() {
        sockets.push(this)
    }

    send(text: string) {
        this.sent.push(JSON.parse(text))
    }

    say(message: ToPage) {
        this.onmessage({ data: JSON.stringify(message) })
    }
}

Object.assign(globalThis, {
    WebSocket: Socket,
    addEventListener: () => {},
    document: { visibilityState: "visible", addEventListener: () => {} },
    history: { replaceState: () => Object.assign(location, { hash: "" }) },
    localStorage: { getItem: (key: string) => stored.get(key), setItem: (key: string, value: string) => stored.set(key, value) },
    location: { hash: "#token=abc", pathname: "/", protocol: "https:", host: "a", reload: () => (isReloaded = true) },
    fetch: async (_: string, { headers }: RequestInit) => {
        assert.deepEqual(headers, { authorization: "Bearer abc" })
        if (status.now === 0) throw new TypeError()
        return Response.json(status.now === 200 ? { folder: status.folder, version: "1" } : { error: "Wrong." }, { status: status.now })
    },
})

const { connection, git, start, watch } = await import("../src/server.ts")
const settle = () => new Promise((done) => setImmediate(done))
const terminal: ToPage = { type: "terminal", size: { columns: 80, rows: 24 }, isDark: true, progress: "running" }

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
    assert.equal(location.hash, "")
    await settle()
    sockets[0].onopen()
    assert.deepEqual([connection(), sockets[0].sent], ["starting", [{ type: "login", token: "abc" }]])
    sockets[0].say(terminal)
    assert.equal(connection(), "open")
    assert.deepEqual(sockets[0].sent[1], { type: "show", paths: ["a", "b", "src"], isVisible: true })
    setPaths(["c"])
    assert.deepEqual(sockets[0].sent[2], { type: "show", paths: ["c", "b", "src"], isVisible: true })

    sockets[0].say({ type: "changed", paths: ["b", "c"] })
    assert.deepEqual(changed, [["c"], ["b"]])
    sockets[0].say({ type: "git", state: { files: 2 } })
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
    sockets[1].say(terminal)
    assert.equal(connection(), "open")
    assert.deepEqual(sockets[1].sent, [{ type: "show", paths: ["c", "b", "src"], isVisible: true }])
    stop()

    // The page of another project has to start from nothing.
    status.folder = "/other"
    sockets[1].onclose()
    context.mock.timers.tick(2000)
    await settle()
    assert.deepEqual([isReloaded, sockets.length], [true, 2])

    status.now = 401
    sockets[1].onclose()
    context.mock.timers.tick(2000)
    await settle()
    assert.equal(connection(), "refused")
})
