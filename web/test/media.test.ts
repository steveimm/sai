import assert from "node:assert/strict"
import { test } from "node:test"

Object.assign(globalThis, {
    addEventListener: () => {},
    document: { visibilityState: "visible", addEventListener: () => {} },
    localStorage: { getItem: () => null, setItem: () => {} },
    sessionStorage: { getItem: () => null, setItem: () => {}, removeItem: () => {} },
    history: { replaceState: () => {} },
    location: { hash: "", search: "", protocol: "http:", host: "a" },
})

const { setText, showsMedia, typeOf } = await import("../src/media/media.ts")
const { sizeOf } = await import("../src/media/size.ts")

const file = (path: string) => ({ kind: "file", path }) as const

test("the ending of a name decides how a file is shown", () => {
    const types = ["a/b.png", "PHOTO.JPG", "a.tar.gif", "clip.mov", "a.opus", "png", "a.png/b", "a.jsonl", ".svg", "a.constructor"].map(
        typeOf,
    )
    const text = undefined
    assert.deepEqual(types, ["image/png", "image/jpeg", "image/gif", "video/mp4", "audio/ogg", text, text, text, "image/svg+xml", text])
})

test("only a drawing can be shown as text", () => {
    assert.equal(showsMedia(file("a.svg")), true)
    setText(file("a.svg"), true)
    assert.equal(showsMedia(file("a.svg")), false)
    assert.equal(showsMedia({ kind: "diff", path: "a.svg", staged: true }), false)
    assert.equal(showsMedia(file("b.svg")), true)
    setText(file("a.svg"), false)
    assert.equal(showsMedia(file("a.svg")), true)
    assert.equal(showsMedia(file("a.txt")), false)
})

test("a size has two digits or more", () => {
    assert.deepEqual([0, 999, 1000, 9_960, 65_432, 9_400_000, 38_200_000].map(sizeOf), [
        "0 bytes",
        "999 bytes",
        "1.0 KB",
        "10.0 KB",
        "65 KB",
        "9.4 MB",
        "38 MB",
    ])
})
