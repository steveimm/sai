import assert from "node:assert/strict"
import { test } from "node:test"
import { countsOf, exchangeOf, nextOf } from "../src/git/next.ts"
import type { Change } from "../src/types/Change.ts"
import type { Commit } from "../src/types/Commit.ts"

const change = (letter: string): Change => ({ path: "a", oldPath: null, letter, id: letter })
const commit: Commit = { id: "1", subject: "One", author: "Ann", time: 0, isPushed: true }
const base = { branch: "main", hasRemote: true, ahead: 0 as number | null, behind: 0, isMerging: false, commits: [commit] }
const says = (state: Partial<typeof base>, staged = "", changed = "") => {
    const { name } = nextOf({ ...base, ...state, staged: [...staged].map(change), changed: [...changed].map(change) })
    return name
}

test("the button says what comes next", () => {
    assert.equal(says({}), "Commit")
    assert.equal(says({ ahead: 2, behind: 1 }, "M", "M"), "Commit")
    assert.equal(says({ ahead: 2 }, "", "MU"), "Commit all")
    assert.equal(says({ isMerging: true }), "Commit")
    assert.equal(says({ ahead: 2 }), "Push ↑2")
    assert.equal(says({ behind: 1 }), "Pull ↓1")
    assert.equal(says({ ahead: 2, behind: 1 }), "Sync ↓1 ↑2")
    assert.equal(says({ ahead: null }), "Publish branch")
    assert.equal(says({ ahead: null, hasRemote: false }), "Commit")
    assert.equal(says({ ahead: null, commits: [] }), "Commit")
    // Staging a conflict would say that it is solved.
    assert.equal(says({}, "", "M!"), "Commit")
})

test("a branch without anything new can still ask the remote repository", () => {
    assert.deepEqual(exchangeOf(base, true), { step: "sync", name: "Sync" })
    assert.equal(countsOf(base), "")
    assert.deepEqual(exchangeOf({ ...base, ahead: null }, true), { step: "publish", name: "Publish branch" })
    assert.equal(exchangeOf({ ...base, branch: "" }, true), undefined)
    assert.equal(exchangeOf({ ...base, ahead: null }, false), undefined)
})
