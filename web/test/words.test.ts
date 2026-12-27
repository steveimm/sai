import assert from "node:assert/strict"
import { test } from "node:test"
import { hasWords } from "../src/page/words.ts"

test("a shortcut is found by the words of its action in any order", () => {
    const action = "Next, previous match"
    for (const typed of ["match next", " PREV ", ""]) assert.ok(hasWords(action, typed), typed)
    assert.equal(hasWords(action, "next change"), false)
})
