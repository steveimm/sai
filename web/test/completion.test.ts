import assert from "node:assert/strict"
import { test } from "node:test"
import { javascript } from "@codemirror/lang-javascript"
import { python } from "@codemirror/lang-python"
import { rust } from "@codemirror/lang-rust"
import { EditorState, type Extension, Text } from "@codemirror/state"
import type * as lsp from "vscode-languageserver-protocol"

const storage = { getItem: () => null, setItem: () => {}, removeItem: () => {} }
Object.assign(globalThis, {
    addEventListener: () => {},
    document: { visibilityState: "visible", addEventListener: () => {}, documentElement: { style: {} } },
    localStorage: storage,
    sessionStorage: storage,
    location: { protocol: "http:", host: "a" },
})
const { fitting, isMatch, isNewName, sourceOf } = await import("../src/completion.ts")
const { changeFile, changesOf, editsOf } = await import("../src/edits.ts")
const { isName } = await import("../src/rename.ts")

test("no name of another file is offered where the user gives a new name", () => {
    // The word starts at the `|`.
    const isNew = (language: Extension, text: string) => {
        const from = text.indexOf("|")
        return isNewName(EditorState.create({ doc: text.replace("|", ""), extensions: language }), from)
    }
    for (const text of [
        "|resul",
        "def |ru",
        "class |Orde",
        "for |ind",
        "with open(a) as |fil",
        "def f(a, |lim",
        "from a import |na",
        "lambda |it",
    ]) {
        assert.ok(isNew(python(), text), text)
    }
    for (const text of ["x = |Pat", "print(|jso", "f(a=|jso", "@|datac", "return |mat", "def f(a: |Pat", "for a in |cou"]) {
        assert.ok(!isNew(python(), text), text)
    }
    for (const text of ["let |shap", "fn |ne", "let mut |ma", "struct |Orde", "use |std", "fn f(|siz"]) assert.ok(isNew(rust(), text), text)
    for (const text of ["let a = |BTre", "let a: |BTre", "a as |Shap"]) assert.ok(!isNew(rust(), text), text)
    for (const text of ["const |repor", "function f(|ite", "class |Car"]) assert.ok(isNew(javascript({ typescript: true }), text), text)
    for (const text of ["const a = |repor", "a as |Shap", "class A extends |Bas"])
        assert.ok(!isNew(javascript({ typescript: true }), text), text)
})

test("names that need an import come after those that fit, and before those that only have the letters", () => {
    const option = (label: string, source?: string) => ({ label, of: { source } })
    const options = [option("isinstance"), option("since"), option("sin", "math"), option("single", "a"), option("raisin", "b")]
    const shown = (word: string, canImport = true) => {
        return fitting(options, word, canImport).map(
            ({ label, ...option }) => `${label}${"section" in option ? ` ${(option.section as { name?: string })?.name ?? "first"}` : ""}`,
        )
    }
    assert.deepEqual(shown("si"), ["isinstance others", "since", "sin", "single"])
    // This name was typed in full.
    assert.deepEqual(shown("sin"), ["isinstance others", "since", "sin first", "single"])
    assert.deepEqual(shown("si", false), ["isinstance", "since"])
    assert.deepEqual(shown(""), ["isinstance", "since"])

    for (const [name, typed] of [
        ["area_of", "ar"],
        ["area_of", "of"],
        ["area_of", "ao"],
        ["readFileSync", "file"],
        ["readFileSync", "rfs"],
        ["HTTPServer", "ser"],
        ["__init__", "in"],
        ["area_of", "area_o"],
    ]) {
        assert.ok(isMatch(name, typed), `${name} ${typed}`)
    }
    for (const [name, typed] of [
        ["isinstance", "sin"],
        ["StopIteration", "sin"],
        ["area_of", "ea"],
    ])
        assert.ok(!isMatch(name, typed), `${name} ${typed}`)
})

test("each server says in its own way where a name comes from", () => {
    const edit: lsp.TextEdit = {
        range: { start: { line: 0, character: 0 }, end: { line: 0, character: 0 } },
        newText: "#include <vector>\n",
    }
    assert.equal(sourceOf({ label: "Path", labelDetails: { detail: " (import pathlib)" } }), "pathlib")
    assert.equal(
        sourceOf({ label: "BTreeMap", detail: "BTreeMap<K, V>", labelDetails: { detail: "(use std::a)", description: "BTreeMap<K, V>" } }),
        "std::a",
    )
    assert.equal(sourceOf({ label: "report", labelDetails: { description: "./main" } }), "./main")
    assert.equal(sourceOf({ label: " vector", detail: "class", additionalTextEdits: [edit] }), "#include <vector>")
    assert.equal(sourceOf({ label: "f64", detail: "f64", labelDetails: { description: "f64" } }), undefined)
})

const edit = (line: number, from: number, to: number, newText: string): lsp.TextEdit => {
    return { range: { start: { line, character: from }, end: { line, character: to } }, newText }
}

test("the edits of a file are all about its old text and keep its line ends", () => {
    const edits = [edit(0, 0, 0, "a\n"), edit(0, 0, 0, "b\n"), edit(1, 0, 3, "2"), edit(1, 4, 7, "3")]
    assert.equal(
        changesOf(Text.of(["one", "two two"]), edits)
            .apply(Text.of(["one", "two two"]))
            .toString(),
        "a\nb\none\n2 3",
    )
    assert.equal(changeFile("\ufeffone\r\ntwo two\r\n", edits), "\ufeffa\r\nb\r\none\r\n2 3\r\n")
    assert.equal(changeFile("one\ntwo two", [edit(1, 7, 7, "\r\nend\r\n")]), "one\ntwo two\nend\n")
})

test("an edit of the project is read in both forms, and one that needs more than texts is refused", () => {
    const first = edit(0, 0, 1, "a")
    const textDocument = { uri: "file:///a%20b", version: null }
    assert.deepEqual([...editsOf({ changes: { "file:///a%20b": [first] } })], [["/a b", [first]]])
    assert.deepEqual(
        [
            ...editsOf({
                documentChanges: [
                    { textDocument, edits: [first] },
                    { textDocument, edits: [first] },
                ],
            }),
        ],
        [["/a b", [first, first]]],
    )
    assert.throws(
        () => editsOf({ documentChanges: [{ kind: "rename", oldUri: "file:///a", newUri: "file:///b" }] }),
        /creates, renames or deletes/,
    )
})

test("a new name has to be a name", () => {
    for (const name of ["size_of", "größe", "$a", "r#type", "_"]) assert.ok(isName(name, "area_of"), name)
    for (const name of ["", "not a name", "1a", "a-b", "a.b"]) assert.ok(!isName(name, "area_of"), name)
    // Such as a lifetime or an operator.
    assert.ok(isName("'b", "'a"))
})
