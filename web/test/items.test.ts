import assert from "node:assert/strict"
import { test } from "node:test"
import { entriesIn, itemsIn, itemsOf, namesOf, quoted } from "../src/files/items.ts"

type Tree = { [name: string]: Tree | string }

/** Entries as browsers make them, which give at most 100 names of a folder at once. */
const entriesOf = (tree: Tree): FileSystemEntry[] =>
    Object.entries(tree).map(([name, content]) => {
        const isDirectory = typeof content === "object"
        const createReader = () => {
            const rest = entriesOf(content as Tree)
            return { readEntries: (done: (entries: FileSystemEntry[]) => void) => done(rest.splice(0, 100)) }
        }
        const file = (done: (file: File) => void, refuse: (error: DOMException) => void) =>
            content === "locked" ? refuse(new DOMException()) : done(new File([content as string], name))
        return { name, isDirectory, isFile: !isDirectory, createReader, file } as unknown as FileSystemEntry
    })

test("a dropped folder has all that is in it, with its paths", async () => {
    const many = Object.fromEntries(Array.from({ length: 250 }, (_, index) => [`f${index}`, String(index)]))
    const items = await itemsOf(entriesOf({ a: "text", src: { empty: {}, deep: { "b c": "b" }, many } }))
    const paths = items.map(({ path, file }) => (file ? path : `${path}/`))
    assert.deepEqual(paths.slice(0, 7), ["a", "src/", "src/empty/", "src/deep/", "src/deep/b c", "src/many/", "src/many/f0"])
    assert.equal(paths.length, 256)
    assert.equal(await items[255].file?.text(), "249")
})

test("the browser names the file that it cannot read", async () => {
    await assert.rejects(itemsOf(entriesOf({ src: { deep: { key: "locked" } } })), { message: "The browser cannot read src/deep/key." })
})

test("a text that is dropped is no file", () => {
    const [file] = entriesOf({ a: "" })
    const items = [{ webkitGetAsEntry: () => null }, { webkitGetAsEntry: () => file }]
    assert.deepEqual(entriesIn({ items } as unknown as DataTransfer), [file])
    assert.deepEqual(entriesIn(null), [])
})

test("the files of a chosen folder keep their path in it", () => {
    const files = ["album/a", "album/deep/b"].map((webkitRelativePath) => ({ name: "", webkitRelativePath }))
    const items = itemsIn([...files, { name: "c", webkitRelativePath: "" }] as unknown as FileList)
    assert.deepEqual(
        [items.map(({ path }) => path), namesOf(items)],
        [
            ["album/a", "album/deep/b", "c"],
            ["album", "c"],
        ],
    )
})

test("a long list of names is cut", () => {
    assert.deepEqual([["a"], ["a", "b"], ["a", "b", "c", "d"]].map(quoted), ['"a"', '"a" and "b"', '"a", "b", "c" and 1 more'])
})
