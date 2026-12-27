import { createSignal } from "solid-js"
import { nameIn } from "../paths.ts"

/** The icons of material-icon-theme that the build has chosen, see file-icons.ts. */
export interface Icons {
    /** The icon of a file by its whole name in small letters, and by its ending. */
    names: Record<string, string>
    endings: Record<string, string>
    /** The pictures themselves, and those that are other ones on a light background. */
    pictures: Record<string, string>
    light: Record<string, string>
}

/** The name of the icon for a file. The longest known ending counts, such as `d.ts` before `ts`. */
export function iconOf({ names, endings }: Pick<Icons, "names" | "endings">, path: string): string {
    const name = nameIn(path).toLowerCase()
    if (Object.hasOwn(names, name)) return names[name]
    for (let dot = name.indexOf("."); dot >= 0; dot = name.indexOf(".", dot + 1)) {
        const ending = name.slice(dot + 1)
        if (Object.hasOwn(endings, ending)) return endings[ending]
    }
    return "file"
}

export const [icons, setIcons] = createSignal<Icons>()
const urls = new Map<string, string>()

/** The same address each time, so the browser reads each picture only once. */
export function urlOf(picture: string): string {
    const url = urls.get(picture) ?? `url("data:image/svg+xml,${encodeURIComponent(picture)}")`
    urls.set(picture, url)
    return url
}
