import type { IUnicodeVersionProvider } from "@xterm/xterm"
import { WIDTHS } from "../types/widths.ts"

const widths = new Uint8Array(0x110000)
let start = 0
for (const [count, width] of WIDTHS) {
    widths.fill(width, start, start + count)
    start += count
}

/** How many columns each character takes, as sai counts. xterm.js itself does not know most emoji, and sai would leave letters behind them. */
export const saiWidths: IUnicodeVersionProvider = {
    version: "sai",
    wcwidth: (character) => widths[character] as 0 | 1 | 2,
    // The lowest bit says whether a character belongs to the one before it, such as an accent. The width comes behind it.
    charProperties: (character, before) => {
        const [width, widthBefore] = [widths[character], (before >> 1) & 3]
        const joins = width === 0 && widthBefore > 0
        return joins ? (widthBefore << 1) | 1 : width << 1
    },
}
