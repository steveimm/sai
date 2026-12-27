import assert from "node:assert/strict"
import { mock, test } from "node:test"
import type { Listed } from "../src/types/Listed.ts"

const ty: Listed = {
    name: "ty",
    languages: "Python",
    version: null,
    path: null,
    update: null,
    canInstall: true,
    loading: null,
    problem: null,
    parts: [],
}
/** What the server says next, and the last of these again and again. A promise makes it slow. */
let answers: (Partial<Listed> | Promise<Partial<Listed>>)[] = []
let questions = 0

const storage = { getItem: () => null, setItem: () => {}, removeItem: () => {} }
Object.assign(globalThis, {
    addEventListener: () => {},
    document: { visibilityState: "visible", addEventListener: () => {}, removeEventListener: () => {} },
    localStorage: storage,
    sessionStorage: storage,
    location: { hash: "", protocol: "http:", host: "a" },
    fetch: async (_: string, { method }: RequestInit) => {
        if (method === "POST") return Response.json(null)
        questions++
        const next = answers.length > 1 ? answers.shift() : answers[0]
        return Response.json({ servers: [{ ...ty, ...(await next) }], warning: null })
    },
})
mock.timers.enable({ apis: ["setTimeout"] })

const { follow, install, problems, programNamed, wantedServer } = await import("../src/language/programs.ts")

/** Lets the page ask once more. */
async function pass() {
    mock.timers.tick(5000)
    for (let index = 0; index < 20; index++) await new Promise((done) => setImmediate(done))
}

test("an installation is followed until its end, and only then the server starts", async () => {
    answers = [{ loading: { done: 0, size: null } }, { loading: { done: 1, size: 2 } }, { version: "1" }]
    await install("ty")
    await pass()
    assert.deepEqual([programNamed("ty")?.loading?.done, wantedServer()], [1, undefined])
    await pass()
    assert.deepEqual([programNamed("ty")?.version, wantedServer()], ["1", { name: "ty" }])

    const before = questions
    await pass()
    assert.equal(questions, before)
})

test("the end counts too when the page has never seen the beginning", async () => {
    const before = wantedServer()
    answers = [{ version: "2" }]
    await install("ty")
    assert.notEqual(wantedServer(), before)

    answers = [{ problem: "No room" }]
    const last = wantedServer()
    await install("ty")
    assert.deepEqual([problems().ty, wantedServer()], ["No room", last])
})

test("an answer from before the click does not end the question for the installation", async () => {
    let arrive = (_: Partial<Listed>) => {}
    answers = [new Promise((done) => (arrive = done)), { loading: { done: 1, size: 2 } }]
    follow(true)
    await install("ty")
    arrive({})
    await pass()
    follow(false)
    assert.equal(programNamed("ty")?.loading?.done, 1)
})
