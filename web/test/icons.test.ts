import assert from "node:assert/strict"
import { test } from "node:test"
import { iconOf } from "../src/parts/icons.ts"

test("the whole name of a file counts more than its ending, and a long ending more than a short one", () => {
    const table = {
        names: { "package.json": "nodejs", makefile: "makefile" },
        endings: { json: "json", "d.ts": "definition", ts: "typescript" },
    }
    const found = (path: string) => iconOf(table, path)
    assert.deepEqual(["web/package.json", "a/b.json", "Makefile"].map(found), ["nodejs", "json", "makefile"])
    assert.deepEqual(["x.d.ts", "x.test.ts", ".ts"].map(found), ["definition", "typescript", "typescript"])
    // Names that every object has.
    assert.deepEqual(["constructor", "a.toString", "a.", "src/none"].map(found), ["file", "file", "file", "file"])
})
