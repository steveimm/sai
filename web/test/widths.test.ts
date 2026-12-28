import assert from "node:assert/strict"
import { test } from "node:test"
import { saiWidths } from "../src/terminal/widths.ts"

test("a text takes as many columns as in sai", () => {
    const columns = (text: string) => {
        let [sum, before] = [0, 0]
        for (const character of text) {
            const now = saiWidths.charProperties(character.codePointAt(0) ?? 0, before)
            sum += (now >> 1) - (now & 1 ? before >> 1 : 0)
            before = now
        }
        return sum
    }
    assert.deepEqual(["Proposal", "⭐🧩🥲", "한국", "e\u0301x", "한\u0301", "\u0301", "│…☰"].map(columns), [8, 6, 4, 2, 2, 0, 4])
})
