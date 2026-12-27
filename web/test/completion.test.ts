import assert from "node:assert/strict"
import { test } from "node:test"
import { javascript } from "@codemirror/lang-javascript"
import { python } from "@codemirror/lang-python"
import { rust } from "@codemirror/lang-rust"
import { EditorState, type Extension } from "@codemirror/state"
import type * as lsp from "vscode-languageserver-protocol"

const storage = { getItem: () => null, setItem: () => {}, removeItem: () => {} }
Object.assign(globalThis, {
    addEventListener: () => {},
    document: { visibilityState: "visible", addEventListener: () => {}, documentElement: { style: {} } },
    localStorage: storage,
    sessionStorage: storage,
    location: { protocol: "http:", host: "a" },
})
const { fitting, isBegun, isMatch, isNewName, sourceOf } = await import("../src/language/completion.ts")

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
        "global |coun",
        "    nonlocal a, |coun",
    ]) {
        assert.ok(isNew(python(), text), text)
    }
    for (const text of ["x = |Pat", "print(|jso", "f(a=|jso", "@|datac", "return |mat", "def f(a: |Pat", "for a in |cou"]) {
        assert.ok(!isNew(python(), text), text)
    }
    for (const text of ["let |shap", "fn |ne", "let mut |ma", "struct |Orde", "use |std", "fn f(|siz", "if let Some(|val", "let (a, |va"])
        assert.ok(isNew(rust(), text), text)
    for (const text of ["let a = |BTre", "let a: |BTre", "a as |Shap", "let a = f(|siz"]) assert.ok(!isNew(rust(), text), text)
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
    // Also one that was typed in full needs an import that nobody has asked for.
    assert.deepEqual(shown("sin"), ["isinstance others", "since", "sin", "single"])
    // For a new name, only what the user could mean.
    assert.deepEqual(shown("si", false), ["since"])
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

test("enter ends the line when the list has opened by itself and nothing of the entry is there", () => {
    for (const [before, label] of [
        ["/**", "@abstract"],
        ["const a = <", "globalThis"],
        ["x: ", "int"],
        ["", "int"],
    ])
        assert.ok(!isBegun(before, label), before)
    for (const [before, label] of [
        ["    /**", "/** */"],
        ["order.", "total"],
        ["y = arof", "area_of"],
        ["x1", "x12"],
    ])
        assert.ok(isBegun(before, label), before)
})
