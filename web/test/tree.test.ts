import assert from "node:assert/strict"
import { test } from "node:test"
import { isIn, keyOf, type Naming, partsOf, type Row, rowsOf, rowsOfPaths } from "../src/files/tree.ts"
import { folderOf, parentsOf } from "../src/paths.ts"

/** The lists of the folders. A name with a slash at its end is a folder. */
const lists = (folders: Record<string, string[]>) =>
    new Map(
        Object.entries(folders).map(([folder, names]) => [
            folder,
            names.map((name) => ({ name: name.replace(/\/$/, ""), isFolder: name.endsWith("/"), isIgnored: false })),
        ]),
    )
const shown = (rows: Row[]) => rows.map(({ depth, path, isNamed }) => "  ".repeat(depth) + (isNamed ? `[${path}]` : path))
/** Before and after another program has written `mysite/manage.py`. */
const joined = lists({ "": ["mysite/mysite/", "main.txt"] })
const split = lists({ "": ["mysite/", "main.txt"], mysite: ["mysite/", "manage.py"] })

test("folders share a row only when each one has only the next one", () => {
    const row = rowsOf(joined, [])[0]
    assert.deepEqual([partsOf(row), isIn(row, "mysite"), isIn(row, "mysite/mysite")], [["mysite", "mysite/mysite"], true, true])
    assert.deepEqual([isIn(row, "mysite/mysite/urls.py"), isIn(row, "main.txt"), isIn(row, "")], [false, false, false])
    assert.deepEqual(shown(rowsOf(split, ["mysite"])), ["mysite", "  mysite/mysite", "  mysite/manage.py", "main.txt"])
    assert.deepEqual(shown(rowsOf(split, [])), ["mysite", "main.txt"])
})

test("a tree can start at any folder of the disk, also at the top", () => {
    assert.deepEqual([parentsOf("/etc/ssh/config"), parentsOf("src/a"), folderOf("/")], [["/", "/etc", "/etc/ssh"], ["src"], ""])
    const disk = lists({ "/": ["etc/", "swap"], "/etc": ["hosts"] })
    const rows = rowsOf(disk, ["/etc"], undefined, "/")
    assert.deepEqual(shown(rows), ["/etc", "  /etc/hosts", "/swap"])
    assert.deepEqual([partsOf(rows[0]), isIn(rows[0], "/etc"), rows[1].parent], [["/etc"], true, 0])
    assert.deepEqual(shown(rowsOf(disk, [], undefined, "/etc")), ["/etc/hosts"])
})

test("a row that splits or joins another one is not the same row, so it does not keep the focus for another folder", () => {
    const keys = (entries: typeof joined, open: string[] = []) => rowsOf(entries, open).map(keyOf)
    assert.deepEqual(
        [keys(joined), keys(split)],
        [
            ["mysite/mysite", "main.txt"],
            ["mysite", "main.txt"],
        ],
    )
    assert(keys(split, ["mysite"]).includes("mysite/mysite"))
})

test("the field for a name stays the same row while the folders around it change, and is gone with its file", () => {
    const naming: Naming = { folder: "", isFolder: true, path: "mysite" }
    for (const [entries, open] of [
        [joined, []],
        [split, []],
        [split, ["mysite"]],
    ] as const) {
        const named = rowsOf(entries, [...open], naming).filter((row) => row.isNamed)
        assert.deepEqual(named.map(keyOf), [""])
    }
    const inner = { folder: "mysite", isFolder: true, path: "mysite/mysite" }
    assert.equal(rowsOf(split, [], inner).filter((row) => row.isNamed).length, 0)
    assert.equal(rowsOf(lists({ "": ["main.txt"] }), [], naming).filter((row) => row.isNamed).length, 0)
})

test("a new name has its field in its folder, also when that shares its row", () => {
    const naming = (folder: string): Naming => ({ folder, isFolder: false })
    assert.deepEqual(shown(rowsOf(joined, [], naming(""))), ["[]", "mysite/mysite", "main.txt"])
    assert.deepEqual(shown(rowsOf(joined, [], naming("mysite"))), ["mysite/mysite", "  []", "main.txt"])
    assert.deepEqual(shown(rowsOf(split, ["mysite"], naming("mysite"))).slice(0, 3), ["mysite", "  []", "  mysite/mysite"])
    // In a closed folder or one that is gone, there is no place for it.
    assert.deepEqual(shown(rowsOf(split, [], naming("mysite"))), ["mysite", "main.txt"])
})

test("the tree of some files has their folders first, and those with only the next one share a row", () => {
    const paths = [
        "z.txt",
        "apps/rag/src/rag/b.py",
        "apps/rag/src/rag/A.py",
        "apps/rag/pyproject.toml",
        "libs/deep/only/one.txt",
        "Apps.md",
    ]
    const tree = (closed: string[], files = paths) =>
        rowsOfPaths(files, closed).map(
            ({ depth, name, isFolder, isOpen }) => `${"  ".repeat(depth)}${name}${isFolder ? (isOpen ? "/" : "/ …") : ""}`,
        )
    const libs = ["libs/deep/only/", "  one.txt"]
    const rag = ["  src/rag/", "    A.py", "    b.py", "  pyproject.toml"]
    assert.deepEqual(tree([]), ["apps/rag/", ...rag, ...libs, "Apps.md", "z.txt"])
    // A closed folder stays closed when it comes to share a row with others, or no longer does.
    assert.deepEqual(tree(["apps/rag", "libs/deep"]), ["apps/rag/ …", "libs/deep/only/ …", "Apps.md", "z.txt"])
    assert.deepEqual(tree(["apps/rag/src"]).slice(0, 3), ["apps/rag/", "  src/rag/ …", "  pyproject.toml"])
    assert.deepEqual(tree(["apps/rag"], [...paths, "apps/x"]).slice(0, 3), ["apps/", "  rag/ …", "  x"])
    assert.deepEqual(rowsOfPaths([], []), [])

    const [row] = rowsOfPaths(paths, [])
    assert.deepEqual([row.path, row.folder, partsOf(row)], ["apps/rag", "", ["apps", "apps/rag"]])
    // The file was deleted, and a folder has its name now.
    assert.deepEqual(tree([], ["a", "a/b"]), ["a/", "  b", "a"])
})
