import { gzipSync } from "node:zlib"
import { defineConfig, type Plugin, type Rolldown } from "vite"
import solid from "vite-plugin-solid"

/** What the browser may load, in bytes after compression: at the start, and with each view that comes later. */
const MAX_START = 110_000
const MAX_VIEW = 140_000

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
        const styles = Object.keys(bundle).filter((name) => name.endsWith(".css"))
        check("the start", [...start, ...styles], bundle, MAX_START)
        for (const chunk of chunks.filter((chunk) => chunk.facadeModuleId?.startsWith(`${import.meta.dirname}/src/`))) {
            check(chunk.name, loadedWith(chunk.fileName, bundle).difference(start), bundle, MAX_VIEW)
        }
    }
    return { name: "limit-size", generateBundle: { order: "post", handler: checkAll } }
}

export default defineConfig({
    plugins: [solid(), limitSize()],
    build: { modulePreload: { polyfill: false }, target: "es2025" },
})
