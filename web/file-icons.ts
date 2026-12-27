import { readFileSync } from "node:fs"
import { createRequire } from "node:module"
import type { Plugin } from "vite"
import type { Icons } from "./src/parts/icons.ts"

/** The icons of material-icon-theme that the page has. A file of any other kind gets the one for a file. */
const CHOSEN = `
    agent audio biome c changelog cmake console cpp csharp css cuda dart database diff dll docker document editorconfig elixir eslint font
    git go go-mod graphql h haskell hpp html image java javascript json julia jupyter just key kotlin less license lock log lua makefile
    markdown nix nodejs pdf perl php powershell prettier proto python python-misc pytorch r react react_ts readme ruby rust sass scala
    settings shader svelte svg swift table terraform tex toml tsconfig tune typescript uv video vim vite vue webassembly xml yaml zig zip
`
    .trim()
    .split(/\s+/)
/** What its table has no icon for. */
const OTHERS = { ".env": "tune" }

const ID = "virtual:file-icons"

interface Table extends Record<"file" | "folder" | "folderExpanded", string> {
    fileExtensions: Record<string, string>
    fileNames: Record<string, string>
    light: Pick<Table, "fileExtensions" | "fileNames">
}

/** Reads the icons from the package while the page is built, and which names and endings have them. */
export function fileIcons(): Plugin {
    const load = (): Icons => {
        const require = createRequire(import.meta.url)
        const table: Table = require("material-icon-theme/dist/material-icons.json")
        const picture = (name: string) => readFileSync(require.resolve(`material-icon-theme/icons/${name}.svg`), "utf8")
        const all = new Set([...CHOSEN, table.file, table.folder, table.folderExpanded])
        const kinds = (from: Record<string, string>) => Object.fromEntries(Object.entries(from).filter(([, icon]) => all.has(icon)))
        const light = [...Object.values(table.light.fileExtensions), ...Object.values(table.light.fileNames)]
        return {
            names: { ...kinds(table.fileNames), ...OTHERS },
            endings: kinds(table.fileExtensions),
            pictures: Object.fromEntries([...all].map((name) => [name, picture(name)])),
            light: Object.fromEntries(
                [...all].filter((name) => light.includes(`${name}_light`)).map((name) => [name, picture(`${name}_light`)]),
            ),
        }
    }
    return {
        name: "file-icons",
        resolveId: (id) => (id === ID ? `\0${ID}` : undefined),
        load: (id) => (id === `\0${ID}` ? `export default ${JSON.stringify(load())}` : undefined),
    }
}
