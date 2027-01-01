import assert from "node:assert/strict"
import { test } from "node:test"
import "./browser.ts"

const { dropIn, sidesAt } = await import("../src/page/drop.ts")
const { closeIn, empty, groupsOf, isGrid, withTab } = await import("../src/page/grid.ts")
type Grid = typeof empty
type Side = ReturnType<typeof sidesAt>[number]

const file = (path: string) => ({ kind: "file" as const, path })
const SIDES: Side[] = ["left", "right", "top", "bottom"]

/** Such as `a | b/c`: groups next to each other, and the last one above another. Rows have their own brackets, such as `[a|b] / c`. */
function shapeOf({ isSideBySide, parts }: Grid): string {
    const inner = isSideBySide ? "/" : "|"
    const names = parts.map(({ groups }) => {
        const found = groups.map(({ tabs }) => tabs.map(({ path }) => path).join(",")).join(inner)
        return !isSideBySide && groups.length > 1 ? `[${found}]` : found
    })
    return names.join(isSideBySide ? " | " : " / ")
}

const idOf = (grid: Grid, path: string) => groupsOf(grid).find(({ tabs }) => tabs.some((tab) => tab.path === path))?.id ?? -1
let lastId = 1
/** Opens a file next to the group of another one. */
const add = (grid: Grid, path: string, side: Side | undefined, at: string) =>
    dropIn(grid, { tab: file(path) }, { group: idOf(grid, at), side }, ++lastId)
/** Moves the tab of a file. */
const move = (grid: Grid, path: string, side: Side | undefined, at: string) =>
    dropIn(grid, { tab: file(path), from: idOf(grid, path) }, { group: idOf(grid, at), side }, ++lastId)
const close = (grid: Grid, path: string) => closeIn(grid, idOf(grid, path), file(path))

const one = { ...empty, parts: [{ groups: [withTab(groupsOf(empty)[0], file("a"))], share: 50 }] }
/** Each step is a file, a side and the file at which it goes there. */
function build(...steps: [string, Side, string][]): Grid {
    let grid = one
    for (const [path, side, at] of steps) {
        const next = add(grid, path, side, at)
        assert(next, `${path} ${side} ${at}`)
        grid = next
    }
    return grid
}

test("each layout up to 2x2 can be made, and nothing beyond it", () => {
    const layouts: [Grid, string, allowed: string[]][] = [
        [build(), "a", ["a left", "a right", "a top", "a bottom"]],
        [build(["b", "right", "a"]), "a | b", ["a top", "a bottom", "b top", "b bottom"]],
        [build(["b", "left", "a"]), "b | a", ["b top", "b bottom", "a top", "a bottom"]],
        [build(["b", "bottom", "a"]), "a / b", ["a left", "a right", "b left", "b right"]],
        [build(["b", "bottom", "a"], ["c", "right", "a"]), "[a|c] / b", ["b left", "b right"]],
        [build(["b", "bottom", "a"], ["c", "left", "b"]), "a / [c|b]", ["a left", "a right"]],
        [build(["b", "right", "a"], ["c", "bottom", "a"]), "a/c | b", ["b top", "b bottom"]],
        [build(["b", "right", "a"], ["c", "top", "b"]), "a | c/b", ["a top", "a bottom"]],
        [build(["b", "right", "a"], ["c", "bottom", "a"], ["d", "top", "b"]), "a/c | d/b", []],
        [build(["b", "bottom", "a"], ["c", "right", "a"], ["d", "left", "b"]), "[a|c] / [d|b]", []],
    ]
    for (const [grid, shape, allowed] of layouts) {
        assert.equal(shapeOf(grid), shape)
        assert(isGrid(JSON.parse(JSON.stringify(grid))), shape)
        const places = groupsOf(grid).flatMap(({ tabs: [{ path }] }) => SIDES.map((side) => [path, side] as const))
        const found = places.filter(([path, side]) => add(grid, "new", side, path)).map((place) => place.join(" "))
        assert.deepEqual(found, allowed, shape)
        for (const { tabs } of groupsOf(grid)) assert(add(grid, "new", undefined, tabs[0].path))
    }
})

test("the others take the space of a closed group, and the one next to it gets the focus", () => {
    const four = build(["b", "right", "a"], ["c", "bottom", "a"], ["d", "top", "b"])
    const three = { ...close(four, "d"), share: 30 }
    assert.deepEqual([shapeOf(three), three.focused], ["a/c | b", idOf(four, "b")])
    // Two rows are left, and the border between them stays where it was.
    three.parts[0].share = 70
    const two = close(three, "b")
    assert.deepEqual([shapeOf(two), two.share, two.focused], ["a / c", 70, idOf(four, "a")])
    const last = close(two, "a")
    assert.deepEqual([shapeOf(last), last.focused], ["c", idOf(four, "c")])
    assert.deepEqual([shapeOf(close(last, "c")), groupsOf(close(last, "c")).length], ["", 1])
    // A group that did not have the focus takes none away.
    assert.equal(close({ ...four, focused: idOf(four, "a") }, "b").focused, idOf(four, "a"))
})

test("a moved tab leaves its group, which makes room for it", () => {
    const grid = build(["b", "right", "a"])
    // With three columns in between, this would not fit.
    for (const [side, shape] of [
        ["left", "b | a"],
        ["top", "b / a"],
        ["bottom", "a / b"],
        [undefined, "a,b"],
    ] as const) {
        const next = move(grid, "b", side, "a")
        assert.equal(next && shapeOf(next), shape)
        assert.equal(next?.focused, next && idOf(next, "b"))
    }
    const both = add(grid, "c", undefined, "a") as Grid
    assert.equal(shapeOf(both), "a,c | b")
    assert.equal(shapeOf(move(both, "c", "bottom", "a") as Grid), "a/c | b")
    assert.equal(move(both, "c", "left", "a"), undefined)

    // It stays the same object, because the place of the user in its text belongs to that.
    const [{ id, tabs }, { id: other }] = groupsOf(both)
    const next = dropIn(both, { tab: tabs[1], from: id }, { group: other }, 99) as Grid
    assert(groupsOf(next)[1].tabs.includes(tabs[1]))
})

test("a drop that changes nothing is none", () => {
    const grid = build(["b", "right", "a"])
    assert.equal(move(grid, "a", undefined, "a"), undefined)
    for (const side of SIDES) assert.equal(move(grid, "a", side, "a"), undefined)
    // The tab was closed or its group is gone since it was pressed.
    const a = idOf(grid, "a")
    assert.equal(dropIn(close(grid, "b"), { tab: file("b"), from: idOf(grid, "b") }, { group: a }, 99), undefined)
    assert.equal(dropIn(grid, { tab: file("b"), from: a }, { group: idOf(grid, "b") }, 99), undefined)
    assert.equal(dropIn(grid, { tab: file("c") }, { group: 99 }, 100), undefined)
    // An empty group has no sides, or it would be left empty next to the new one.
    for (const side of SIDES) assert.equal(dropIn(empty, { tab: file("a") }, { group: 1, side }, 2), undefined)
    assert.equal(shapeOf(dropIn(empty, { tab: file("a") }, { group: 1 }, 2) as Grid), "a")
})

test("a tab that is in both groups becomes one", () => {
    const grid = add(build(["b", "right", "a"]), "a", undefined, "b") as Grid
    assert.equal(shapeOf(grid), "a | b,a")
    const [first, second] = groupsOf(grid)
    const next = dropIn(grid, { tab: file("a"), from: first.id }, { group: second.id }, 99) as Grid
    assert.equal(shapeOf(next), "b,a")
})

test("the nearest edge comes first, and the middle has none", () => {
    assert.deepEqual(sidesAt(0.5, 0.5), [])
    assert.deepEqual(sidesAt(0.1, 0.5), ["left"])
    assert.deepEqual(sidesAt(0.9, 0.95), ["bottom", "right"])
    assert.deepEqual(sidesAt(0.2, 0.1), ["top", "left"])
})

test("only a whole grid is restored", () => {
    const stored = () => JSON.parse(JSON.stringify(build(["b", "right", "a"], ["c", "bottom", "a"])))
    assert(isGrid(stored()))
    assert(isGrid(JSON.parse(JSON.stringify(empty))))
    // biome-ignore lint/suspicious/noExplicitAny: it can be anything
    const broken: [string, (grid: any) => void][] = [
        ["no group is focused", (grid) => (grid.focused = 99)],
        ["two groups have one number", (grid) => (grid.parts[1].groups[0].id = grid.parts[0].groups[0].id)],
        ["an empty group next to others", (grid) => (grid.parts[1].groups[0].tabs = [])],
        ["three groups in a part", (grid) => grid.parts[1].groups.push(...grid.parts[0].groups)],
        ["a part without groups", (grid) => (grid.parts[1].groups = [])],
        ["three parts", (grid) => grid.parts.push(grid.parts[1])],
        ["one part with two groups", (grid) => grid.parts.pop()],
        ["no parts", (grid) => (grid.parts = [])],
        ["a share outside of it", (grid) => (grid.share = 101)],
        ["no share", (grid) => delete grid.parts[0].share],
        ["no direction", (grid) => delete grid.isSideBySide],
        ["an unknown tab", (grid) => (grid.parts[0].groups[0].tabs[0].kind = "image")],
    ]
    for (const [name, damage] of broken) {
        const grid = stored()
        damage(grid)
        assert(!isGrid(grid), name)
    }
    // That of a page without groups.
    assert(!isGrid({ tabs: [file("a")], selected: 0 } as never))
})
