import type { ILink, Terminal } from "@xterm/xterm"
import { holdsMod } from "../page/keys.ts"
import { goTo, type Place } from "../page/tabs.ts"
import { latestOnly } from "../server.ts"
import type { Links } from "../types/Links.ts"

/** The text of a row, and the column of each of its characters. */
export interface Row {
    text: string
    columns: number[]
}

/** A part of the terminal that can name a file. Rows and columns count from 1, and the end is a part of it. */
interface Word {
    path: string
    place?: Place
    start: { x: number; y: number }
    end: { x: number; y: number }
}

/** How close to the right edge a word ends that sai has broken. */
const EDGE = 3

/** What in a row can name a file, such as `src/main.rs:12:5`. A word can also go on in the next row, or come from the one before it. */
export function wordsIn(rowAt: (y: number) => Row | undefined, y: number, width: number): Word[] {
    const parts = (y: number) => {
        const row = rowAt(y)
        const found = row?.text.matchAll(/[^\s"'`()[\]{}<>|│]+/g) ?? []
        return [...found].map(({ 0: text, index }) => ({ text, y, columns: (row as Row).columns.slice(index, index + text.length) }))
    }
    // The row under the pointer is a part of both joins and stands for itself, so it is read once.
    const middle = parts(y)
    const joined = (first: (typeof middle)[number] | undefined, second: (typeof middle)[number] | undefined) => {
        return first && second && (first.columns.at(-1) ?? 0) > width - EDGE ? [[first, second]] : []
    }
    // The first one at a place counts.
    const candidates = [
        ...joined(parts(y - 1).at(-1), middle[0]),
        ...joined(middle.at(-1), parts(y + 1)[0]),
        ...middle.map((part) => [part]),
    ]
    return candidates.flatMap((parts) => {
        const whole = parts.map((part) => part.text).join("")
        const [name, path, line, column] = /^([^:]*[^:.,;!?])(?::(\d+)(?::(\d+))?)?/.exec(whole) ?? []
        if (!name) return []
        const cells = parts.flatMap(({ y, columns }) => columns.map((x) => ({ x, y })))
        const place = line ? { line: Number(line), column: Number(column ?? 1) } : undefined
        return [{ path, place, start: cells[0], end: cells[name.length - 1] }]
    })
}

function rowOf(xterm: Terminal, y: number): Row | undefined {
    const line = xterm.buffer.active.getLine(y - 1)
    if (!line) return undefined
    const row: Row = { text: "", columns: [] }
    for (let x = 0; x < line.length; x++) {
        const cell = line.getCell(x)
        // The second half of a wide character.
        if (!cell?.getWidth()) continue
        const text = cell.getChars() || " "
        row.text += text
        row.columns.push(...Array(text.length).fill(x + 1))
    }
    return row
}

/** Opens the files that a program in a folder names, with ctrl and a click. The program can use all other clicks itself. */
export function followLinks(xterm: Terminal, container: HTMLElement, signal: AbortSignal, folderNow: () => string | undefined) {
    let hovered: (ILink & { open: () => void }) | undefined
    let isHeld = false
    const mark = () => {
        if (hovered?.decorations) Object.assign(hovered.decorations, { underline: isHeld, pointerCursor: isHeld })
    }
    const look = (event: KeyboardEvent | MouseEvent) => {
        isHeld = holdsMod(event)
        mark()
    }
    for (const name of ["keydown", "keyup", "mousemove"] as const) addEventListener(name, look, { capture: true, signal })

    const linkOf = (path: string, { place, start, end }: Word) => {
        const link: typeof hovered = {
            text: path,
            range: { start, end },
            decorations: { underline: false, pointerCursor: false },
            open: () => goTo({ kind: "file", path }, place),
            activate: () => {},
            hover: () => {
                hovered = link
                // xterm.js follows the decorations only after this call.
                queueMicrotask(mark)
            },
            leave: () => {
                hovered = undefined
            },
        }
        return link
    }
    const ask = latestOnly<(string | null)[]>("POST", "/api/links")
    xterm.registerLinkProvider({
        provideLinks: async (y, callback) => {
            const [words, folder] = [wordsIn((y) => rowOf(xterm, y), y, xterm.cols), folderNow()]
            if (words.length === 0 || !folder) return callback(undefined)
            const texts = words.map((word) => word.path)
            const paths = await ask({ texts, folder } satisfies Links, true).catch(() => [])
            callback(paths.flatMap((path, index) => (path ? [linkOf(path, words[index])] : [])))
        },
    })
    const press = (event: MouseEvent) => {
        // The key can have been let go in another program.
        if (!hovered || !holdsMod(event) || event.button !== 0) return
        event.preventDefault()
        event.stopImmediatePropagation()
        hovered.open()
    }
    container.addEventListener("mousedown", press, { capture: true })
}
