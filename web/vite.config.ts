import { gzipSync } from "node:zlib"
import { defineConfig, type Plugin, type Rolldown } from "vite"
import solid from "vite-plugin-solid"
import { fileIcons } from "./file-icons.ts"

/** What the browser may load, in bytes after compression: at the start, and with each view that comes later. */
const MAX_START = 123_200
const MAX_VIEW = 143_100
/** What comes after the editor, in addition to it: with the first file, and with the first one that has a language server. */
const MAX_LATER: Record<string, number> = { syntaxes: 20_000, features: 72_700, "media-view": 6000, "text-switch": 2000, upload: 4000 }

type Bundle = Rolldown.OutputBundle

/** The file of a chunk and those that it cannot start without. */
function loadedWith(name: string, bundle: Bundle, found = new Set<string>()): Set<string> {
    const chunk = bundle[name]
    if (chunk?.type !== "chunk" || found.has(name)) return found
    found.add(name)
    for (const next of chunk.imports) loadedWith(next, bundle, found)
    return found
}

function check(name: string, files: Iterable<string>, bundle: Bundle, max: number) {
    let size = 0
    for (const file of files) {
        const output = bundle[file]
        size += gzipSync(output.type === "chunk" ? output.code : output.source).length
    }
    if (size > max) throw new Error(`The browser loads ${size} bytes for ${name}, and the limit is ${max}. See vite.config.ts.`)
}

/** Ends the build when the page gets too large. Languages have no limit, because each one is only loaded for its files. */
function limitSize(): Plugin {
    const checkAll = (_: unknown, bundle: Bundle) => {
        const chunks = Object.values(bundle).filter((file) => file.type === "chunk")
        const start = new Set(chunks.filter((chunk) => chunk.isEntry).flatMap((chunk) => [...loadedWith(chunk.fileName, bundle)]))
        const views = chunks.filter((chunk) => chunk.facadeModuleId?.startsWith(`${import.meta.dirname}/src/`))
        const editor = views.filter((chunk) => chunk.name === "editor").flatMap((chunk) => [...loadedWith(chunk.fileName, bundle)])
        const later = views.filter((chunk) => chunk.name in MAX_LATER)
        const ownStyles = new Set(later.flatMap((chunk) => [...(chunk.viteMetadata?.importedCss ?? [])]))
        const styles = Object.keys(bundle).filter((name) => name.endsWith(".css") && !ownStyles.has(name))
        check("the start", [...start, ...styles], bundle, MAX_START)
        for (const chunk of views) {
            const files = loadedWith(chunk.fileName, bundle).difference(start)
            if (!later.includes(chunk)) check(chunk.name, files, bundle, MAX_VIEW)
            else
                check(
                    chunk.name,
                    [...files.difference(new Set(editor)), ...(chunk.viteMetadata?.importedCss ?? [])],
                    bundle,
                    MAX_LATER[chunk.name],
                )
        }
    }
    return { name: "limit-size", generateBundle: { order: "post", handler: checkAll } }
}

export default defineConfig({
    plugins: [solid(), fileIcons(), limitSize()],
    build: { modulePreload: { polyfill: false }, target: "es2025" },
})
