import { closeBrackets, closeBracketsKeymap } from "@codemirror/autocomplete"
import { LanguageDescription } from "@codemirror/language"
import { languages } from "@codemirror/language-data"
import { type Extension, Prec } from "@codemirror/state"
import { keymap } from "@codemirror/view"
import { languageIn, serverOf } from "../language/languages.ts"
import { nameIn } from "../paths.ts"
import { nameColors, names } from "./name-colors.ts"

const own = (name: "makefile" | "ignore" | "jsonWithComments") =>
    LanguageDescription.of({ name, load: async () => (await import("./own-syntaxes.ts"))[name] })

/** The files that CodeMirror does not know or takes for something else, and whose language they have. */
const FILES: [RegExp, string | LanguageDescription][] = [
    [/^(GNU)?makefile(\..+)?$|\.(mk|mak)$|^\.?justfile$/i, own("makefile")],
    [/^\.\w*ignore$|^CODEOWNERS$/, own("ignore")],
    [/^(Dockerfile|Containerfile)(\..+)?$|\.(dockerfile|containerfile)$/i, "Dockerfile"],
    [/^(Cargo|uv|poetry|pdm)\.lock$|^Pipfile$/, "TOML"],
    [/^\.env(\..+)?$|^\.(bash|zsh|k?sh)\w*$|^\.(profile|zprofile|envrc|xinitrc|xprofile)$/, "Shell"],
    [
        /^\.(editorconfig|gitconfig|gitmodules|npmrc|pylintrc|flake8|coveragerc|pypirc)$|\.cfg$|^(?!nginx|extensions).*\.conf$/i,
        "Properties files",
    ],
    [/\.(jsonc|json5)$|^(tsconfig|jsconfig)\b.*\.json$|^\.(babel|eslint|prettier|swc)rc$/, own("jsonWithComments")],
    [/\.(ipynb|jsonl|geojson)$/, "JSON"],
    [/\.(cu|cuh|glsl|vert|frag|comp|geom|hlsl|metal)$/i, "C++"],
]

export function descriptionOf(path: string): LanguageDescription | null {
    const name = nameIn(path)
    const known = FILES.find(([files]) => files.test(name))?.[1]
    if (known instanceof LanguageDescription) return known
    const server = serverOf(path)
    const wanted = known ?? (server && !LanguageDescription.matchFilename(languages, name) && languageIn(server, path))
    if (wanted) return LanguageDescription.matchLanguageName(languages, wanted)
    return LanguageDescription.matchFilename(languages, name)
}

const common: Extension = [closeBrackets(), Prec.high(keymap.of(closeBracketsKeymap)), names, nameColors]

/** What was loaded for each language, and for files without one. */
const loaded = new Map<LanguageDescription | null, Promise<Extension>>()

/** What a file needs because of its name. Each language is loaded when it is needed first, and is the same for all its files. */
export function syntaxOf(path: string): Promise<Extension> {
    const language = descriptionOf(path)
    let extension = loaded.get(language)
    if (!extension) {
        extension = Promise.all([language?.load() ?? [], common])
        loaded.set(language, extension)
        // The next file tries it again, such as after the connection was lost.
        extension.catch(() => loaded.delete(language))
    }
    return extension
}
