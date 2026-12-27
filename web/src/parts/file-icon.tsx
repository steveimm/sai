import { isDark } from "../page/theme.ts"
import { iconOf, icons, setIcons, urlOf } from "./icons.ts"

let isAsked = false

/** The icon of a file or a folder. It has its room before the icons are loaded, so that nothing moves. */
export function FileIcon(props: { path: string; isFolder?: boolean; isOpen?: boolean }) {
    if (!isAsked) {
        isAsked = true
        import("virtual:file-icons").then((module) => setIcons(module.default))
    }
    const image = () => {
        const known = icons()
        if (!known) return undefined
        const name = props.isFolder ? (props.isOpen ? "folder-open" : "folder") : iconOf(known, props.path)
        return urlOf((!isDark() && known.light[name]) || known.pictures[name])
    }
    return <span class="file-icon" style={{ "background-image": image() }} />
}
