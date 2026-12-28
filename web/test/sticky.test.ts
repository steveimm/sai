import assert from "node:assert/strict"
import { test } from "node:test"
import { chainOf, stickyAt } from "../src/parts/sticky.ts"

/** Of a tree with 0 a/, 1 a/b/, 2 to 4 in a/b, 5 in a, 6 closed/, 7 file. */
const parents = [-1, 0, 1, 1, 1, 0, -1, -1]
const parentOf = (index: number) => parents[index]
const at = (top: number, max = 7) => stickyAt(top, max, parentOf).map(({ index, y }) => [index, y])

test("a folder stays at the top from the moment on at which its own row leaves", () => {
    assert.deepEqual(at(0), [])
    assert.deepEqual(at(0.25), [
        [0, 0],
        [1, 1],
    ])
    assert.deepEqual(at(2), [
        [0, 0],
        [1, 1],
    ])
    assert.deepEqual(at(2, 1), [[0, 0]])
    assert.deepEqual(at(2, 0), [])
})

test("the end of a folder pushes it away, and a closed folder or a file never stays", () => {
    assert.deepEqual(at(3.5), [
        [0, 0],
        [1, 0.5],
    ])
    assert.deepEqual(at(4), [[0, 0]])
    assert.deepEqual(at(5.5), [[0, -0.5]])
    assert.deepEqual([at(6), at(6.5), at(7.5), at(20)], [[], [], [], []])
})

test("the folders around a row come from the outermost one", () => {
    assert.deepEqual([chainOf(3, parentOf), chainOf(6, parentOf)], [[0, 1, 3], [6]])
})
