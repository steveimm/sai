import assert from "node:assert/strict"
import { test } from "node:test"
import type { LanguageSupport } from "@codemirror/language"
import { highlightTree, tagHighlighter, tags } from "@lezer/highlight"

const { descriptionOf } = await import("../src/editor/syntaxes.ts")

test("each file has the language that its name stands for", () => {
    const names = {
        makefile: ["Makefile", "GNUmakefile", "Makefile.am", "rules/common.mk", "justfile"],
        ignore: [".gitignore", ".dockerignore"],
        Dockerfile: ["Dockerfile", "Dockerfile.dev", "api.dockerfile", "Containerfile"],
        TOML: ["Cargo.lock", "uv.lock", "poetry.lock", "pyproject.toml"],
        Shell: [".env", ".env.local", ".bashrc", ".zshrc", ".profile", "run.sh"],
        "Properties files": ["setup.cfg", "a.cfg", ".editorconfig", "app.conf", "a.ini"],
        jsonWithComments: ["a.jsonc", "tsconfig.json", "tsconfig.build.json"],
        JSON: ["a.ipynb", "package.json"],
        "C++": ["a.cu", "a.cuh", "a.glsl", "a.cpp"],
        Nginx: ["nginx.conf"],
    }
    for (const [name, paths] of Object.entries(names)) for (const path of paths) assert.equal(descriptionOf(path)?.name, name, path)
    for (const path of ["notes", "a.txt", "environment", "yarn.lock"]) assert.equal(descriptionOf(path), null, path)
})

test("the small syntaxes of our own color what counts", async () => {
    const colored = async (path: string, text: string) => {
        const support = (await descriptionOf(path)?.load()) as LanguageSupport
        const marks = tagHighlighter([
            { tag: tags.comment, class: "comment" },
            { tag: tags.keyword, class: "keyword" },
            { tag: tags.string, class: "string" },
            { tag: tags.variableName, class: "variable" },
            { tag: tags.propertyName, class: "property" },
            { tag: tags.function(tags.variableName), class: "target" },
        ])
        const found: string[] = []
        highlightTree(support.language.parser.parse(text), marks, (from, to, name) => found.push(`${text.slice(from, to)}:${name}`))
        return found.join(" ")
    }
    const rules = "A := $(shell ls) b # c\nall test: $(A)\n\techo: '$@' $@\nendif\nx/%.o:: y"
    const wanted = "A:variable $(shell:keyword # c:comment all test:target $(A):variable '$@':string $@:variable endif:keyword x/%.o:target"
    assert.equal(await colored("Makefile", rules), wanted)
    assert.equal(
        await colored("a.jsonc", '{ "a": "b", /* c\n */ "d" : 1 } // "e"'),
        '"a":property "b":string /* c:comment  */:comment "d":property // "e":comment',
    )
    assert.equal(await colored(".gitignore", "# a\n!b#c"), "# a:comment")
})
