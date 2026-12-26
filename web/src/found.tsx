import { FileIcon } from "./file-icon.tsx"
import { folderOf, nameIn } from "./paths.ts"
import type { Match } from "./types/Match.ts"

/** The icon and the name of a file in a list, and its folder behind it. */
export function FileName(props: { path: string }) {
    return (
        <>
            <FileIcon path={props.path} />
            {nameIn(props.path)} <span class="folder">{folderOf(props.path)}</span>
        </>
    )
}

/** A match in its line. */
export function MatchText(props: { match: Pick<Match, "before" | "text" | "after"> }) {
    return (
        <>
            {props.match.before}
            <mark>{props.match.text}</mark>
            {props.match.after}
        </>
    )
}
